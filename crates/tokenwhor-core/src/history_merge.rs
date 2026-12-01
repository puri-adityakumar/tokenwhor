//! Ported 1:1 from the TS repo's `packages/core/src/history-merge.ts`.
//!
//! Higher-observation-wins retention: a partial re-read must never shrink a
//! total, and a duplicate must never inflate one. The TS `HistoryStore`
//! interface (async I/O) is not ported to core; the store crate builds on
//! [`merge_harness`] + [`apply_changes`].

use crate::normalize::{attribution_coverage, now_ms};
use crate::quota::latest_quotas;
use crate::types::{
    AccountRef, CostSource, CoverageStatus, DayBasis, HarnessCoverage, HarnessResult, ModelBasis,
    ModelUsage, QuotaSnapshot, SessionUsage, TokenBreakdown, add_tokens, empty_tokens,
    total_tokens,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub fn session_key(s: &SessionUsage) -> String {
    serde_json::to_string(&(s.id.as_str(), s.account.as_ref().map(|a| a.id.as_str())))
        .unwrap_or_default()
}

pub fn quota_key(q: &QuotaSnapshot) -> String {
    serde_json::to_string(&(
        q.harness.as_str(),
        q.provider.as_deref(),
        q.account.as_ref().map(|a| a.id.as_str()),
        q.scope.as_str(),
        q.unit,
    ))
    .unwrap_or_default()
}

/// Two readings of one session — the same harness, session id and account —
/// count once: the LARGER reading wins. Readings can collide because a harness
/// reported one session id twice, or because two devices scanned the same
/// shared log; either way a duplicate must never inflate a total, and a
/// partial re-read must never shrink one. First-seen order is kept so views
/// stay stable.
pub fn dedupe_sessions(sessions: Vec<SessionUsage>) -> Vec<SessionUsage> {
    let mut chosen: IndexMap<String, SessionUsage> = IndexMap::new();
    for s in sessions {
        let key = session_key(&s);
        let replace = match chosen.get(&key) {
            None => true,
            Some(kept) => total_tokens(&s.tokens) > total_tokens(&kept.tokens),
        };
        if replace {
            chosen.insert(key, s);
        }
    }
    chosen.into_values().collect()
}

fn copy_account(a: &Option<AccountRef>) -> Option<AccountRef> {
    a.as_ref().map(|a| AccountRef {
        id: a.id.clone(),
        source: a.source,
    })
}

fn copy_tokens(t: &TokenBreakdown) -> TokenBreakdown {
    *t
}

/// Identity of a model part for snapshot-attribution comparison (TS's
/// `JSON.stringify([m.model, m.provider ?? null])`, compared structurally).
type ModelIdentity = (String, Option<String>);

fn model_identity(m: &ModelUsage) -> ModelIdentity {
    (m.model.clone(), m.provider.clone())
}

fn sum_priced(models: &[ModelUsage]) -> Option<f64> {
    let mut sum = 0.0;
    let mut any = false;
    for m in models {
        if let Some(c) = m.cost_usd {
            sum += c;
            any = true;
        }
    }
    if any { Some(sum) } else { None }
}

/// Observing a changed SNAPSHOT model setting must not rewrite previously
/// observed attribution; the between-scan delta lands on an "unknown" part
/// (TS `retainSnapshotAttribution`, history-merge.ts:30).
fn retain_snapshot_attribution(old: &SessionUsage, current: SessionUsage) -> SessionUsage {
    if current.model_basis == Some(ModelBasis::Request) || old.models.is_empty() {
        return current;
    }
    let mut old_ids: Vec<ModelIdentity> = old.models.iter().map(model_identity).collect();
    let mut cur_ids: Vec<ModelIdentity> = current.models.iter().map(model_identity).collect();
    old_ids.sort();
    cur_ids.sort();
    if old_ids == cur_ids {
        return current;
    }
    let increase = total_tokens(&current.tokens) - total_tokens(&old.tokens);
    let mut models: Vec<ModelUsage> = old
        .models
        .iter()
        .map(|m| {
            let mut m = m.clone();
            m.tokens = copy_tokens(&m.tokens);
            m
        })
        .collect();
    if increase > 0 {
        // Observing a changed current setting does not date the actual switch.
        // Preserve previously observed attribution; the between-scan delta is
        // unknown.
        let mut tokens = copy_tokens(&current.tokens);
        tokens.input -= old.tokens.input;
        tokens.output -= old.tokens.output;
        tokens.cache_read -= old.tokens.cache_read;
        tokens.cache_write -= old.tokens.cache_write;
        tokens.reasoning -= old.tokens.reasoning;
        models.push(ModelUsage {
            model: "unknown".to_string(),
            provider: None,
            account: current.account.clone(),
            tokens,
            cost_usd: None,
            cost_source: CostSource::Unknown,
            api_calls: None,
        });
    }
    let model = models
        .first()
        .map(|m| m.model.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let cost_usd = sum_priced(&models);
    let cost_source = if increase > 0 {
        CostSource::Unknown
    } else {
        old.cost_source
    };
    SessionUsage {
        models,
        model,
        model_basis: Some(ModelBasis::Unknown),
        cost_usd,
        cost_source,
        ..current
    }
}

/// A session that grew from one account to several: keep the other accounts'
/// observed parts, take the latest reading for the current account
/// (TS `retainOtherAccounts`, history-merge.ts:54).
fn retain_other_accounts(old: &SessionUsage, current: SessionUsage) -> SessionUsage {
    let account_id = current
        .account
        .as_ref()
        .expect("caller checked account")
        .id
        .clone();
    let belongs = |m: &ModelUsage, owner: &Option<AccountRef>| -> bool {
        m.account
            .as_ref()
            .or(owner.as_ref())
            .map(|a| a.id == account_id)
            .unwrap_or(false)
    };
    let prior: Vec<ModelUsage> = old
        .models
        .iter()
        .filter(|m| belongs(m, &old.account))
        .cloned()
        .collect();
    let current_total: i64 = current.models.iter().map(|m| total_tokens(&m.tokens)).sum();
    let prior_total: i64 = prior.iter().map(|m| total_tokens(&m.tokens)).sum();
    let latest: Vec<ModelUsage> = if current_total >= prior_total {
        current
            .models
            .iter()
            .map(|m| {
                let mut m = m.clone();
                if m.account.is_none() {
                    m.account = current.account.clone();
                }
                m
            })
            .collect()
    } else {
        prior
    };
    let mut models: Vec<ModelUsage> = old
        .models
        .iter()
        .filter(|m| !belongs(m, &old.account))
        .cloned()
        .collect();
    models.extend(latest);
    let model = models
        .first()
        .map(|m| m.model.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let cost_usd = sum_priced(&models);
    let cost_source = if models.iter().all(|m| m.cost_source == CostSource::Reported) {
        CostSource::Reported
    } else if models.iter().any(|m| m.cost_source == CostSource::Unknown) {
        CostSource::Unknown
    } else if models.iter().any(|m| m.cost_source == CostSource::Assumed) {
        CostSource::Assumed
    } else {
        CostSource::Estimated
    };
    let mut tokens = empty_tokens();
    for m in &models {
        tokens = add_tokens(&tokens, &m.tokens);
    }
    SessionUsage {
        account: None,
        models,
        model,
        tokens,
        cost_usd,
        cost_source,
        daily: None,
        day_basis: Some(DayBasis::Session),
        started_at: old.started_at,
        last_active_at: old.last_active_at.max(current.last_active_at),
        ..current
    }
}

/// Per-account reconciliation inside one growing request log: when an
/// account's counter went backwards, restore that account's last observed
/// parts instead of trusting the regression (TS `retainAccountParts`,
/// history-merge.ts:73).
fn retain_account_parts(old: &SessionUsage, current: SessionUsage) -> (SessionUsage, bool) {
    let mut models = current.models.clone();
    let mut changed = false;
    let mut regressed = false;
    // Identities in first-seen order (TS Set iteration order).
    let mut identities: Vec<String> = Vec::new();
    for m in &old.models {
        if let Some(id) = m.account.as_ref().or(old.account.as_ref())
            && !identities.contains(&id.id)
        {
            identities.push(id.id.clone());
        }
    }
    for identity in identities {
        let matches = |m: &ModelUsage, owner: &Option<AccountRef>| -> bool {
            m.account
                .as_ref()
                .or(owner.as_ref())
                .map(|a| a.id == identity)
                .unwrap_or(false)
        };
        let prior: Vec<ModelUsage> = old
            .models
            .iter()
            .filter(|m| matches(m, &old.account))
            .map(|m| {
                let mut m = m.clone();
                if m.account.is_none() {
                    m.account = old.account.clone();
                }
                m
            })
            .collect();
        let latest: Vec<ModelUsage> = models
            .iter()
            .filter(|m| matches(m, &current.account))
            .cloned()
            .collect();
        let was = sum_tokens_of(&prior);
        let now = sum_tokens_of(&latest);
        if latest.is_empty()
            || now.input < was.input
            || now.output < was.output
            || now.cache_read < was.cache_read
            || now.cache_write < was.cache_write
            || now.reasoning < was.reasoning
        {
            models.retain(|m| !matches(m, &current.account));
            models.extend(prior);
            changed = true;
            if !latest.is_empty() {
                regressed = true;
            }
        }
    }
    if !changed {
        return (current, regressed);
    }
    let cost_usd = sum_priced(&models);
    let cost_source = if models.iter().any(|m| m.cost_source == CostSource::Unknown) {
        CostSource::Unknown
    } else {
        CostSource::Estimated
    };
    let mut tokens = empty_tokens();
    for m in &models {
        tokens = add_tokens(&tokens, &m.tokens);
    }
    (
        SessionUsage {
            models,
            tokens,
            cost_usd,
            cost_source,
            daily: None,
            day_basis: Some(DayBasis::Session),
            ..current
        },
        regressed,
    )
}

fn sum_tokens_of(models: &[ModelUsage]) -> TokenBreakdown {
    let mut t = empty_tokens();
    for m in models {
        t = add_tokens(&t, &m.tokens);
    }
    t
}

/// Persist a whitelist, never original JSON, prompts, titles, or credentials
/// (TS `storedSession`, history-merge.ts:104).
pub fn stored_session(s: &SessionUsage) -> SessionUsage {
    SessionUsage {
        id: s.id.clone(),
        harness: s.harness.clone(),
        account: copy_account(&s.account),
        name: "Retained session".to_string(),
        project: String::new(),
        model: s.model.clone(),
        model_basis: s.model_basis,
        started_at: s.started_at,
        last_active_at: s.last_active_at,
        tokens: copy_tokens(&s.tokens),
        cost_usd: s.cost_usd,
        cost_source: s.cost_source,
        models: s
            .models
            .iter()
            .map(|m| ModelUsage {
                model: m.model.clone(),
                provider: m.provider.clone(),
                account: copy_account(&m.account),
                tokens: copy_tokens(&m.tokens),
                cost_usd: m.cost_usd,
                cost_source: m.cost_source,
                api_calls: m.api_calls,
            })
            .collect(),
        daily: s.daily.as_ref().map(|daily| {
            daily
                .iter()
                .map(|d| crate::types::DaySlice {
                    day: d.day.clone(),
                    tokens: copy_tokens(&d.tokens),
                    cost_usd: d.cost_usd,
                    exact: d.exact,
                })
                .collect()
        }),
        day_basis: s.day_basis,
        reported: s.reported.as_ref().map(|r| crate::types::ReportedUsage {
            total_tokens: r.total_tokens,
            cost_usd: r.cost_usd,
            detail: None,
            as_of: r.as_of,
        }),
    }
}

pub fn stored_quota(q: &QuotaSnapshot) -> QuotaSnapshot {
    QuotaSnapshot {
        harness: q.harness.clone(),
        provider: q.provider.clone(),
        account: copy_account(&q.account),
        scope: q.scope.clone(),
        unit: q.unit,
        used: q.used,
        limit: q.limit,
        remaining: q.remaining,
        resets_at: q.resets_at,
        observed_at: q.observed_at,
        source: q.source,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSessionRow {
    pub session: SessionUsage,
    pub observed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredQuotaRow {
    pub quota: QuotaSnapshot,
    pub observed_at: i64,
}

/// What one harness already has in a store. Keys are [`session_key`] /
/// [`quota_key`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoredState {
    pub sessions: IndexMap<String, StoredSessionRow>,
    pub quotas: IndexMap<String, StoredQuotaRow>,
}

/// Net writes for one merge. A `None` session row means delete. When a key is
/// written and then deleted (or the reverse) inside one merge, only the last
/// operation is kept, which is exactly what applying them in order would leave.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistoryChanges {
    pub sessions: IndexMap<String, Option<StoredSessionRow>>,
    pub quotas: IndexMap<String, StoredQuotaRow>,
}

pub fn empty_state() -> StoredState {
    StoredState::default()
}

/// JSON round-trip, mimicking the TS `JSON.parse(JSON.stringify(x))` used so a
/// fresh row looks exactly like one read back from a store.
fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(v: &T) -> T {
    serde_json::from_value(serde_json::to_value(v).unwrap_or_default()).unwrap_or_else(|_| {
        // Deserialization of our own serialization cannot fail for these
        // types; if it ever does, fail loudly rather than store a wrong row.
        panic!("stored row failed to round-trip through JSON")
    })
}

/// Merge one fresh scan into what a store already holds. Pure: it reads
/// `stored`, never mutates it, and returns the writes the caller must apply
/// (TS `mergeHarness`, history-merge.ts:155).
pub fn merge_harness(
    result: HarnessResult,
    stored: &StoredState,
) -> (HarnessResult, HistoryChanges) {
    let mut previous: IndexMap<String, (SessionUsage, i64)> = stored
        .sessions
        .iter()
        .map(|(k, r)| (k.clone(), (r.session.clone(), r.observed_at)))
        .collect();
    let mut shown: IndexMap<String, SessionUsage> = IndexMap::new();
    let now = result
        .coverage
        .as_ref()
        .map(|c| c.scanned_at)
        .unwrap_or_else(now_ms);
    let mut regressed: i64 = 0;
    let mut session_ops: IndexMap<String, Option<StoredSessionRow>> = IndexMap::new();
    let mut incoming = dedupe_sessions(result.sessions.clone());
    // Reconcile unscoped readings before their account-specific counterparts.
    incoming.sort_by_key(|s| s.account.is_some());

    for mut s in incoming {
        let mut key = session_key(&s);
        // Explicit session-level identity may fill a previously unknown identity.
        let unknown_key =
            serde_json::to_string(&(s.id.as_str(), Option::<&str>::None)).unwrap_or_default();
        let unknown: Option<SessionUsage> = shown
            .get(&unknown_key)
            .cloned()
            .or_else(|| previous.get(&unknown_key).map(|(sess, _)| sess.clone()));
        if let Some(unknown) = &unknown
            && s.account.is_some()
            && unknown.started_at == s.started_at
            && !unknown.models.iter().any(|m| m.account.is_some())
            && total_tokens(&s.tokens) >= total_tokens(&unknown.tokens)
        {
            session_ops.insert(unknown_key.clone(), None);
            previous.shift_remove(&unknown_key);
            shown.shift_remove(&unknown_key);
        }
        // A growing request log can transition from one account to several.
        // Do not retain the old single-account copy as another full session.
        if s.account.is_none() && s.model_basis == Some(ModelBasis::Request) {
            let mut accounts: Vec<String> = Vec::new();
            for m in &s.models {
                if let Some(a) = &m.account
                    && !accounts.contains(&a.id)
                {
                    accounts.push(a.id.clone());
                }
            }
            // TS mutates `previous` while iterating it; snapshot the keys first
            // and operate on the survivors.
            let prior_keys: Vec<String> = previous.keys().cloned().collect();
            for prior_key in prior_keys {
                if prior_key == key {
                    continue;
                }
                let Some((prior_session, _)) = previous.get(&prior_key) else {
                    continue;
                };
                let prior_account = match &prior_session.account {
                    Some(a) => a,
                    None => continue,
                };
                if prior_session.id == s.id
                    && prior_session.started_at == s.started_at
                    && accounts.contains(&prior_account.id)
                {
                    let (reconciled, did_regress) = retain_account_parts(prior_session, s);
                    s = reconciled;
                    if did_regress {
                        regressed += 1;
                    }
                    session_ops.insert(prior_key.clone(), None);
                    previous.shift_remove(&prior_key);
                }
            }
        } else if s.account.is_some()
            && s.model_basis == Some(ModelBasis::Request)
            && unknown
                .as_ref()
                .is_some_and(|u| u.started_at == s.started_at)
            && unknown.as_ref().is_some_and(|u| {
                u.models.iter().any(|m| {
                    m.account
                        .as_ref()
                        .is_some_and(|a| a.id == s.account.as_ref().unwrap().id)
                })
            })
            && unknown.as_ref().is_some_and(|u| {
                // TS: new Set(models.map(m => m.account?.id)).size > 1 —
                // undefined IS a set member.
                let mut ids: Vec<Option<&str>> = u
                    .models
                    .iter()
                    .map(|m| m.account.as_ref().map(|a| a.id.as_str()))
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                ids.len() > 1
            })
        {
            let unknown = unknown.expect("checked above");
            let account_id = s.account.as_ref().unwrap().id.clone();
            let prior_total: i64 = unknown
                .models
                .iter()
                .filter(|m| m.account.as_ref().is_some_and(|a| a.id == account_id))
                .map(|m| total_tokens(&m.tokens))
                .sum();
            if total_tokens(&s.tokens) < prior_total {
                regressed += 1;
            }
            s = retain_other_accounts(&unknown, s);
            key = unknown_key.clone();
        }
        let old = previous.get(&key).cloned();
        if let Some((old_session, _)) = &old
            && s.model_basis == Some(ModelBasis::Request)
            && old_session.model_basis == Some(ModelBasis::Request)
            && s.account.is_none()
            && old_session.models.iter().any(|m| m.account.is_some())
        {
            let (reconciled, did_regress) = retain_account_parts(old_session, s);
            s = reconciled;
            if did_regress {
                regressed += 1;
            }
        }
        if let Some((old_session, _)) = &old {
            if s.tokens.input < old_session.tokens.input
                || s.tokens.output < old_session.tokens.output
                || s.tokens.cache_read < old_session.tokens.cache_read
                || s.tokens.cache_write < old_session.tokens.cache_write
                || s.tokens.reasoning < old_session.tokens.reasoning
            {
                regressed += 1;
                continue;
            }
            s = retain_snapshot_attribution(old_session, s);
        }
        session_ops.insert(
            key.clone(),
            Some(StoredSessionRow {
                session: stored_session(&s),
                observed_at: now,
            }),
        );
        shown.insert(key, s);
    }
    let mut retained = 0i64;
    for (key, (session, _)) in previous {
        if !shown.contains_key(&key) {
            shown.insert(key, session);
            retained += 1;
        }
    }
    // TS: freshSessions: shown.size - retained
    let shown_len = shown.len() as i64;
    let mut quotas: IndexMap<String, StoredQuotaRow> = stored.quotas.clone();
    let mut quota_ops: IndexMap<String, StoredQuotaRow> = IndexMap::new();
    for q in latest_quotas(result.quotas.as_deref().unwrap_or(&[])) {
        let key = quota_key(&q);
        if let Some(prior) = quotas.get(&key)
            && q.observed_at <= prior.observed_at
        {
            continue;
        }
        // Round-trip so a fresh row looks exactly like one read back from a store.
        let row = StoredQuotaRow {
            quota: round_trip(&stored_quota(&q)),
            observed_at: q.observed_at,
        };
        quotas.insert(key.clone(), row.clone());
        quota_ops.insert(key, row);
    }
    let sessions: Vec<SessionUsage> = shown.into_values().collect();
    let stored_max = stored
        .sessions
        .values()
        .map(|r| r.observed_at)
        .max()
        .unwrap_or(0);
    let last_observed_at = stored_max.max(if result.sessions.is_empty() { 0 } else { now });

    let coverage_attrib = attribution_coverage(&sessions);
    let mut merged = result;
    let skipped_records = merged
        .coverage
        .as_ref()
        .map(|c| c.skipped_records)
        .unwrap_or(0);
    merged.sessions = sessions;
    merged.quotas = Some(quotas.into_values().map(|r| r.quota).collect());
    if regressed > 0 {
        let msg = "Session counters regressed; retained last observed usage";
        merged.error = Some(merged.error.take().unwrap_or_else(|| msg.to_string()));
    }
    merged.coverage = Some(HarnessCoverage {
        status: if regressed > 0 {
            CoverageStatus::Partial
        } else {
            merged
                .coverage
                .as_ref()
                .map(|c| c.status)
                .unwrap_or(CoverageStatus::Ok)
        },
        scanned_at: now,
        fresh_sessions: shown_len - retained,
        retained_sessions: retained,
        skipped_records,
        provider_tokens: coverage_attrib.provider_tokens,
        account_tokens: coverage_attrib.account_tokens,
        model_tokens: coverage_attrib.model_tokens,
        last_observed_at: if last_observed_at > 0 {
            Some(last_observed_at)
        } else {
            None
        },
        history_error: None,
    });
    (
        merged,
        HistoryChanges {
            sessions: session_ops,
            quotas: quota_ops,
        },
    )
}

/// Apply a merge's writes to an in-memory state. Rows are JSON round-tripped
/// like any real store (TS `applyChanges`, history-merge.ts:252).
pub fn apply_changes(state: &StoredState, changes: &HistoryChanges) -> StoredState {
    let mut sessions: IndexMap<String, StoredSessionRow> = state.sessions.clone();
    for (key, row) in &changes.sessions {
        match row {
            None => {
                sessions.shift_remove(key);
            }
            Some(row) => {
                sessions.insert(
                    key.clone(),
                    StoredSessionRow {
                        session: round_trip(&row.session),
                        observed_at: row.observed_at,
                    },
                );
            }
        }
    }
    let mut quotas: IndexMap<String, StoredQuotaRow> = state.quotas.clone();
    for (key, row) in &changes.quotas {
        quotas.insert(
            key.clone(),
            StoredQuotaRow {
                quota: round_trip(&row.quota),
                observed_at: row.observed_at,
            },
        );
    }
    // Sort by key, exactly like the TS `byKey` string comparator.
    let mut session_entries: Vec<(String, StoredSessionRow)> = sessions.into_iter().collect();
    session_entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut quota_entries: Vec<(String, StoredQuotaRow)> = quotas.into_iter().collect();
    quota_entries.sort_by(|a, b| a.0.cmp(&b.0));
    StoredState {
        sessions: session_entries.into_iter().collect(),
        quotas: quota_entries.into_iter().collect(),
    }
}

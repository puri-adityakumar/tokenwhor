//! Flex-stats, ported 1:1 from `apps/cli/src/lib/stats.ts` (the `--card`
//! numbers; `StatsSnapshot.stats`).

use chrono::TimeZone;
use serde::{Deserialize, Serialize};
use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::types::{HarnessId, SessionUsage, is_valid_day_key, local_day_key};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakDay {
    pub day: String,
    pub tokens: i64,
    pub cost_usd: Option<f64>,
}

/// `span` = wall-clock lifetime of the thread; `active` = time between its
/// first and last day of real usage. A cron thread touched weekly has a huge
/// span and a small active window, and only the second is a real session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionBasis {
    Span,
    Active,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LongestSession {
    pub id: String,
    pub name: String,
    pub harness: HarnessId,
    pub ms: i64,
    pub tokens: i64,
    /// active days, when the harness records per-request dates
    pub active_days: usize,
    pub basis: SessionBasis,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlexStats {
    pub total_tokens: i64,
    pub total_cost_usd: Option<f64>,
    pub sessions: usize,
    pub harnesses: usize,
    pub models: usize,
    pub active_days: usize,
    pub first_day: Option<String>,
    pub last_day: Option<String>,
    /// consecutive active days ending today (or yesterday, if today is empty)
    pub current_streak: i64,
    pub longest_streak: i64,
    pub peak_day: Option<PeakDay>,
    pub longest_session: Option<LongestSession>,
    /// mean tokens per active day
    pub avg_active_day: f64,
    /// single busiest calendar day as a share of all tokens, 0..1
    pub peak_share: f64,
    /// today's tokens, 0 if today has no activity
    pub today_tokens: i64,
}

const MS_DAY: f64 = 86_400_000.0;

/// Local midnight for a YYYY-MM-DD key, or 0 if the key is not a real date
/// (TS `dayMs`, stats.ts:52 — `new Date(day + 'T00:00:00')` is local time).
fn day_ms(day: &str) -> i64 {
    if !is_valid_day_key(day) {
        return 0;
    }
    let Ok(date) = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d") else {
        return 0;
    };
    let Some(midnight) = date.and_hms_opt(0, 0, 0) else {
        return 0;
    };
    chrono::Local
        .from_local_datetime(&midnight)
        .single()
        .map(|t| t.timestamp_millis())
        .unwrap_or(0)
}

/// Whole local days between two day keys, DST-safe (23h/25h days still count
/// as 1). Infinite when either key is unusable — the TS POSITIVE_INFINITY
/// that can never extend a streak.
fn days_between(later: &str, earlier: &str) -> f64 {
    let a = day_ms(later);
    let b = day_ms(earlier);
    if a == 0 || b == 0 {
        return f64::INFINITY;
    }
    ((a - b) as f64 / MS_DAY).round()
}

/// Longest run of consecutive days with any usage, anchored for the CURRENT
/// streak on today — or yesterday when today has no activity yet, because a
/// streak should not read as broken just because the terminal has not opened.
fn streaks(days: &[String], ending_on: &str) -> (i64, i64) {
    let mut usable: Vec<&str> = Vec::new();
    for day in days {
        if day_ms(day) > 0 && !usable.contains(&day.as_str()) {
            usable.push(day.as_str());
        }
    }
    usable.sort_unstable();
    if usable.is_empty() {
        return (0, 0);
    }

    let mut longest = 1i64;
    let mut run = 1i64;
    for pair in usable.windows(2) {
        if days_between(pair[1], pair[0]) == 1.0 {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 1;
        }
    }

    // Anchor in DAYS, not milliseconds: on the day after a DST fall-back
    // local midnight-to-midnight is 25h, so a raw `anchor - last <= MS_DAY`
    // test rejected a live streak and reported 0.
    if days_between(ending_on, usable[usable.len() - 1]) <= 1.0 {
        let mut current = 1i64;
        for pair in usable.windows(2).rev() {
            // walk backwards: (last, last-1), (last-1, last-2), …
            if days_between(pair[1], pair[0]) != 1.0 {
                break;
            }
            current += 1;
        }
        return (current, longest.max(current));
    }
    (0, longest)
}

pub fn compute_stats(agg: &Aggregate, sessions: &[SessionUsage], now_ms: i64) -> FlexStats {
    // one canonical day list, filtered to real dates and sorted, so firstDay
    // / lastDay / streaks / peakShare can never disagree with each other
    let mut days: Vec<&tokenwhor_core::aggregate::DayBucket> = agg
        .by_day
        .iter()
        .filter(|d| d.total > 0 && day_ms(&d.day) > 0)
        .collect();
    days.sort_by(|a, b| a.day.cmp(&b.day));

    let mut peak_day: Option<PeakDay> = None;
    for d in &days {
        let better = match &peak_day {
            None => true,
            Some(peak) => d.total > peak.tokens,
        };
        if better {
            peak_day = Some(PeakDay {
                day: d.day.clone(),
                tokens: d.total,
                cost_usd: d.cost_usd,
            });
        }
    }

    // Longest GENUINE working session: prefer the span between a session's
    // first and last day of real per-request usage; fall back to raw lifetime
    // only when the harness cannot date its requests (and label the basis).
    let mut longest_session: Option<LongestSession> = None;
    let mut consider = |candidate: LongestSession| {
        if candidate.ms <= 0 {
            return;
        }
        let better = match &longest_session {
            None => true,
            Some(best) => candidate.ms > best.ms,
        };
        if better {
            longest_session = Some(candidate);
        }
    };
    for s in sessions {
        // TS: `(s.lastActiveAt || 0) - (s.startedAt || 0)` — plain subtraction;
        // a missing start yields a negative that `consider` then rejects.
        let lifetime = s.last_active_at - s.started_at;
        let tokens = tokenwhor_core::types::total_tokens(&s.tokens);
        let day_keys: Vec<&str> = s
            .daily
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|d| d.day.as_str())
            .filter(|d| day_ms(d) > 0)
            .collect();
        if day_keys.len() >= 2 {
            let first = day_keys[0];
            let last = day_keys[day_keys.len() - 1];
            consider(LongestSession {
                id: s.id.clone(),
                name: s.name.clone(),
                harness: s.harness.clone(),
                ms: day_ms(last) - day_ms(first),
                tokens,
                active_days: day_keys.len(),
                basis: SessionBasis::Active,
            });
        } else if lifetime > 0 && s.started_at > 0 {
            // startedAt <= 0 means "no start time" (a droid rollout without a
            // header recorded one as epoch): lastActiveAt - 0 is a 57-year
            // "thread". Only a real start date can be a span.
            consider(LongestSession {
                id: s.id.clone(),
                name: s.name.clone(),
                harness: s.harness.clone(),
                ms: lifetime,
                tokens,
                active_days: day_keys.len(),
                basis: SessionBasis::Span,
            });
        }
    }

    let today = local_day_key(now_ms);
    let day_list: Vec<String> = days.iter().map(|d| d.day.clone()).collect();
    let (current, longest) = streaks(&day_list, &today);

    let total = agg.grand_total;
    let peak_share = match (&peak_day, total > 0) {
        (Some(peak), true) => peak.tokens as f64 / total as f64,
        _ => 0.0,
    };
    FlexStats {
        total_tokens: total,
        total_cost_usd: agg.total_cost_usd,
        sessions: agg.session_count,
        harnesses: agg.by_harness.len(),
        models: agg.by_model.len(),
        active_days: days.len(),
        first_day: days.first().map(|d| d.day.clone()),
        last_day: days.last().map(|d| d.day.clone()),
        current_streak: current,
        longest_streak: longest,
        peak_day,
        longest_session,
        avg_active_day: if days.is_empty() {
            0.0
        } else {
            total as f64 / days.len() as f64
        },
        peak_share,
        today_tokens: agg
            .by_day
            .iter()
            .find(|d| d.day == today)
            .map(|d| d.total)
            .unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::aggregate::aggregate;
    use tokenwhor_core::types::{
        CostSource, ModelUsage, SessionUsage, TokenBreakdown, empty_tokens,
    };

    /// A session collapsed onto one local day (no per-request slices), the
    /// shape `longestSession` handles with the raw-lifetime fallback.
    fn session(day: &str, tokens: i64) -> SessionUsage {
        let at = day_ms(day);
        SessionUsage {
            id: format!("s-{day}"),
            harness: HarnessId::new("claude"),
            account: None,
            model_basis: None,
            name: "Private prompt title".to_string(),
            project: "/private/project".to_string(),
            model: "gpt-5".to_string(),
            started_at: at,
            last_active_at: at + 3_600_000,
            tokens: TokenBreakdown {
                input: tokens,
                ..empty_tokens()
            },
            cost_usd: None,
            cost_source: CostSource::Unknown,
            models: vec![ModelUsage {
                model: "gpt-5".to_string(),
                provider: Some("gmi".to_string()),
                account: None,
                tokens: TokenBreakdown {
                    input: tokens,
                    ..empty_tokens()
                },
                cost_usd: None,
                cost_source: CostSource::Unknown,
                api_calls: None,
            }],
            daily: None,
            day_basis: None,
            reported: None,
        }
    }

    #[test]
    fn streaks_span_gaps_and_anchor_on_yesterday() {
        let days: Vec<String> = [
            "2026-10-20",
            "2026-10-21",
            "2026-10-23",
            "2026-10-24",
            "2026-10-25",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        // anchored on the last active day: the trailing run is 3 long
        assert_eq!(streaks(&days, "2026-10-25"), (3, 3));
        // anchored the NEXT day (today empty): the streak survives unchanged
        assert_eq!(streaks(&days, "2026-10-26"), (3, 3));
        // two silent days after the last activity break it
        assert_eq!(streaks(&days, "2026-10-27"), (0, 3));
        // a one-day gap in the middle never extends: longest stays 3
        let gapped: Vec<String> = ["2026-10-20", "2026-10-21", "2026-10-24", "2026-10-25"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(streaks(&gapped, "2026-10-25"), (2, 2));
        // unusable keys never join a run
        let bogus: Vec<String> = vec!["0000-00-00".into(), "2026-10-25".into()];
        assert_eq!(streaks(&bogus, "2026-10-25"), (1, 1));
    }

    #[test]
    fn stats_agree_with_the_day_list() {
        let sessions = vec![
            session("2026-10-24", 1_000),
            session("2026-10-25", 3_000),
            session("2026-10-26", 2_000),
        ];
        let now = day_ms("2026-10-26") + 12 * 3_600_000;
        let agg = aggregate(&sessions);
        let stats = compute_stats(&agg, &sessions, now);
        assert_eq!(stats.active_days, 3);
        assert_eq!(stats.first_day.as_deref(), Some("2026-10-24"));
        assert_eq!(stats.last_day.as_deref(), Some("2026-10-26"));
        assert_eq!(stats.current_streak, 3);
        assert_eq!(stats.longest_streak, 3);
        assert_eq!(stats.peak_day.as_ref().unwrap().tokens, 3_000);
        assert!((stats.peak_share - 0.5).abs() < 1e-12);
        assert_eq!(stats.today_tokens, 2_000);
        assert!((stats.avg_active_day - 2_000.0).abs() < 1e-9);
        assert_eq!(stats.sessions, 3);
    }

    #[test]
    fn empty_history_is_all_zeroes_not_errors() {
        let sessions: Vec<SessionUsage> = vec![];
        let agg = aggregate(&sessions);
        let stats = compute_stats(&agg, &sessions, day_ms("2026-10-26"));
        assert_eq!(stats.total_tokens, 0);
        assert_eq!(stats.current_streak, 0);
        assert!(stats.peak_day.is_none());
        assert!(stats.longest_session.is_none());
        assert_eq!(stats.peak_share, 0.0);
        assert_eq!(stats.total_cost_usd, Some(0.0));
    }
}

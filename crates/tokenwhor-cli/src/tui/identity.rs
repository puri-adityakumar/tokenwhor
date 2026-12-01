//! Visual identity: mono-safe glyphs, plus a single-hue rank ramp for colour —
//! ported from `apps/cli/src/lib/identity.ts`.
//!
//! COLOUR IS NOT IDENTITY HERE. 17 harness hues + 16 provider hues once put
//! 77-84 distinct colours on one screen, 56% of it from two decorative
//! gradients, and three harness hues failed WCAG AA as text. Identity is the
//! glyph plus the label — both already present in every legend — and colour
//! encodes RANK on a single monotone ramp.
//!
//! Unicode is written as `\u{…}` escapes on purpose: raw block/glyph
//! characters have been mangled by tooling before, escapes cannot be.

use std::collections::HashMap;

use tokenwhor_core::format::{display_width, fit, js_round};
use tokenwhor_core::harnesses::harness_meta;
use tokenwhor_core::types::HarnessId;

use super::theme::{Role, SHARE_RAMP_STEPS};

/// harness glyph; an unknown id gets a plain filled square (TS `harnessGlyph`)
pub fn harness_glyph(id: &HarnessId) -> String {
    harness_meta(id.as_str())
        .map(|m| m.glyph.to_string())
        .unwrap_or_else(|| "\u{25aa}".to_string())
}

/// short badge; an unknown id falls back to its first three letters uppercased
/// (TS `harnessAbbr`)
pub fn harness_abbr(id: &HarnessId) -> String {
    match harness_meta(id.as_str()) {
        Some(m) => m.abbr.to_string(),
        None => {
            let head: String = id.as_str().chars().take(3).collect();
            head.to_uppercase()
        }
    }
}

/// MARKS. Real provider logos need an icon font, which a terminal may not
/// have. Every mark here is from the Geometric Shapes / Miscellaneous Symbols
/// blocks, which ship in virtually every monospace font, and each is
/// additionally carried by the label, so a missing glyph degrades to a tofu box
/// rather than losing the information. (identity.ts:101-110)
const PROVIDER_MARKS: &[(&str, &str, &str)] = &[
    ("openai", "\u{25c8}", "OpenAI"),
    ("anthropic", "\u{25b2}", "Anthropic"),
    ("google", "\u{2726}", "Google"),
    ("gemini", "\u{2726}", "Gemini"),
    ("z.ai", "\u{25c6}", "Z.ai"),
    ("zai", "\u{25c6}", "Z.ai"),
    ("zai-coding-plan", "\u{25c6}", "Z.ai"),
    ("builtin:zai-start-plan", "\u{25c6}", "Z.ai (builtin)"),
    ("account:zai-start-plan", "\u{25c6}", "Z.ai (account)"),
    ("fireworks-ai", "\u{2733}", "Fireworks"),
    ("fireworks", "\u{2733}", "Fireworks"),
    ("openrouter", "\u{25c7}", "OpenRouter"),
    ("nebius", "\u{25c3}", "Nebius"),
    ("new-provider", "\u{25c3}", "Nebius"),
    ("xai", "\u{2716}", "xAI"),
    ("xai-oauth", "\u{2716}", "xAI"),
    ("azure", "\u{25e6}", "Azure"),
    ("mistral", "\u{2b22}", "Mistral"),
    ("meta", "\u{25ef}", "Meta"),
    ("opencode", "\u{25ce}", "OpenCode"),
    ("cline", "\u{25e2}", "Cline"),
    ("commandcode", "\u{2318}", "Command Code"),
    ("command-code", "\u{2318}", "Command Code"),
    ("zed.dev", "\u{25a3}", "Zed"),
    ("vllm-local", "\u{25d0}", "vLLM"),
    ("ollama", "\u{25d0}", "Ollama"),
    ("gmi", "\u{25d1}", "GMI"),
    ("unidentified", "?", "unidentified"),
    ("unknown", "?", "unknown"),
];

/// Marks handed out to providers that have no entry above (TS `FALLBACK_MARKS`).
///
/// Every unknown used to get '\u{25cb}', so two unrecognised upstreams were
/// indistinguishable in every column. The mark is the identity channel that
/// survives any colour depth, so it has to be unique.
const FALLBACK_MARKS: [&str; 17] = [
    "\u{25cb}", "\u{25cc}", "\u{25c7}", "\u{25ba}", "\u{25bc}", "\u{25c4}", "\u{25ca}", "\u{25b8}",
    "\u{2b1f}", "\u{2b1b}", "\u{25ef}", "\u{25a3}", "\u{25d0}", "\u{25b3}", "\u{25bd}", "\u{2b22}",
    "\u{25ab}",
];

fn known_provider(name: &str) -> Option<(&'static str, &'static str)> {
    let lower = name.to_lowercase();
    PROVIDER_MARKS
        .iter()
        .find(|(key, _, _)| *key == lower)
        .map(|(_, mark, label)| (*mark, *label))
}

/// 1-column mark for an upstream; falls back to a deterministic mark no known
/// provider claims (TS `providerMark`)
pub fn provider_mark(name: &str) -> String {
    if let Some((mark, _)) = known_provider(name) {
        return mark.to_string();
    }
    // deterministic, so a given upstream keeps the same mark across runs, and
    // it skips any mark a known provider already claims
    let key = name.to_lowercase();
    let mut h: u32 = 0;
    for ch in key.chars() {
        h = h.wrapping_mul(31).wrapping_add(ch as u32);
    }
    let taken: Vec<&str> = PROVIDER_MARKS.iter().map(|(_, mark, _)| *mark).collect();
    for i in 0..FALLBACK_MARKS.len() {
        let m = FALLBACK_MARKS[(h as usize + i) % FALLBACK_MARKS.len()];
        if !taken.contains(&m) {
            return m.to_string();
        }
    }
    "\u{25cb}".to_string()
}

/// human label for an upstream, for legends and tooltips-by-legend
/// (TS `providerLabel`)
pub fn provider_label(name: &str) -> String {
    known_provider(name)
        .map(|(_, label)| label.to_string())
        .unwrap_or_else(|| name.to_string())
}

/// Upstream identity is mark + label; colour only encodes RANK
/// (TS `providerHex`: the 16 per-provider hexes are gone).
pub fn provider_role(rank: usize, of: usize) -> Role {
    // `rankRamp(rank, of)` resolves through the theme; `of == 1` is the accent
    Role::Rank(rank, of)
}

/// `shortModel`: drop the org prefix, fit 22 (TS `shortModel`)
pub fn short_model(model: &str) -> String {
    let tail = model.rsplit('/').next().unwrap_or(model);
    fit(tail, 22)
}

/// Short labels for a list of models, made unique (TS `uniqueModelLabels`).
///
/// `short_model` drops the org prefix, so `GLM-5.3-Flash` and
/// `zai-org/GLM-5.3-Flash` both became `GLM-5.3-Flash` — the top-5 list
/// rendered the SAME NAME on two rows with different bars. Where a short label
/// collides, fall back to the full name; if that still collides, append the
/// upstream. `items` are `(model, provider)` pairs in display order.
pub fn unique_model_labels(items: &[(String, Option<String>)], width: usize) -> Vec<String> {
    let short: Vec<String> = items
        .iter()
        .map(|(model, _)| fit(model.rsplit('/').next().unwrap_or(model), width))
        .collect();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for label in &short {
        *seen.entry(label.as_str()).or_insert(0) += 1;
    }
    items
        .iter()
        .enumerate()
        .map(|(i, (model, provider))| {
            if seen.get(short[i].as_str()).copied().unwrap_or(0) < 2 {
                return short[i].clone();
            }
            let full = fit(model, width);
            let full_unique = !items
                .iter()
                .enumerate()
                .any(|(j, (other, _))| j != i && fit(other, width) == full);
            if full_unique {
                return full;
            }
            fit(
                &format!(
                    "{} {}",
                    model.rsplit('/').next().unwrap_or(model),
                    provider.clone().unwrap_or_default()
                ),
                width + 8,
            )
        })
        .collect()
}

/// change indicator (TS `deltaInfo`). C.cost resolves to the foreground role.
pub fn delta_info(current: i64, previous: i64) -> (String, Role, i8) {
    if previous <= 0 {
        return ("\u{2013}".to_string(), Role::Dim, 0);
    }
    let pct = (current - previous) as f64 / previous as f64 * 100.0;
    if pct.abs() < 1.0 {
        return ("\u{b1}0%".to_string(), Role::Muted, 0);
    }
    if pct > 0.0 {
        return (format!("\u{25b2}{}%", pct as i64), Role::Danger, 1);
    }
    (format!("\u{25bc}{}%", pct.abs() as i64), Role::Fg, -1)
}

/// 8 spark levels + 8 fractional bar levels, as escapes (identity.ts:274)
pub const SPARK_LEVELS: [&str; 8] = [
    "\u{2581}", "\u{2582}", "\u{2583}", "\u{2584}", "\u{2585}", "\u{2586}", "\u{2587}", "\u{2588}",
];
pub const BAR_LEVELS: [&str; 8] = [
    "\u{258f}", "\u{258e}", "\u{258d}", "\u{258c}", "\u{258b}", "\u{258a}", "\u{2589}", "\u{2588}",
];
pub const FULL_BLOCK: &str = "\u{2588}";

/// values -> sparkline string (no color), robust to empty/zero series
/// (TS `sparkString`)
pub fn spark_string(values: &[i64]) -> String {
    if values.is_empty() {
        return String::new();
    }
    let max = values.iter().copied().max().unwrap_or(0).max(1);
    values
        .iter()
        .map(|v| {
            let idx = js_round(*v as f64 / max as f64 * (SPARK_LEVELS.len() - 1) as f64);
            SPARK_LEVELS[idx.clamp(0, 7) as usize]
        })
        .collect()
}

/// fraction 0..1 -> `width` full blocks plus a fractional edge block
/// (TS `fractionalBar`)
pub fn fractional_bar(fraction: f64, width: usize) -> String {
    let f = fraction.clamp(0.0, 1.0);
    let exact = f * width as f64;
    let full = exact.floor() as usize;
    let rest = exact - full as f64;
    let mut out = FULL_BLOCK.repeat(full);
    if full < width && rest > 0.06 {
        let idx = js_round(rest * BAR_LEVELS.len() as f64) as i64 - 1;
        let idx = idx.clamp(0, BAR_LEVELS.len() as i64 - 1) as usize;
        out.push_str(BAR_LEVELS[idx]);
        return out;
    }
    out
}

/// A colour function for a list of harnesses ALREADY IN DISPLAY ORDER
/// (TS `harnessColorFor`).
///
/// Ranking by registry position has nothing to do with the order anything is
/// drawn in. Every chart must ramp over what it actually shows, biggest first:
/// when the distribution is skewed — usually one harness has most of the
/// tokens — bucket by CUMULATIVE SHARE instead, so the steps land at
/// 50/80/95/99% and the top three always separate.
///
/// Returns id -> share-ramp step; `None` for an id not in the displayed set
/// (it sits below all of it, the dim role).
pub fn harness_steps(ordered: &[HarnessId], weights: &[i64]) -> HashMap<String, usize> {
    let n = ordered.len().max(1);
    let total: i64 = weights.iter().copied().map(|w| w.max(0)).sum();
    let top_share = if total > 0 {
        weights.first().copied().unwrap_or(0).max(0) as f64 / total as f64
    } else {
        0.0
    };
    let skewed = top_share > 0.4;
    // bands by cumulative share FROM THE TOP: the first item always owns step 0
    // (it is the largest by construction), and each later item steps down when
    // the running total crosses 50/80/95/99%.
    const CUTS: [f64; 4] = [0.5, 0.8, 0.95, 0.99];
    let band = |frac: f64| -> i64 {
        CUTS.iter()
            .position(|c| frac <= *c)
            .map(|i| i as i64)
            .unwrap_or(-1)
    };
    let mut step: HashMap<String, usize> = HashMap::new();
    if skewed {
        let mut cum: i64 = 0;
        let mut prev: i64 = 0;
        for (i, id) in ordered.iter().enumerate() {
            cum += weights.get(i).copied().unwrap_or(0).max(0);
            let frac = if total > 0 {
                cum as f64 / total as f64
            } else {
                i as f64 / n as f64
            };
            let b = if i == 0 {
                0
            } else {
                let raw = band(frac);
                prev.max(if raw == -1 { CUTS.len() as i64 } else { raw })
            };
            prev = b;
            step.insert(id.as_str().to_string(), b.max(0) as usize);
        }
    } else {
        for (i, id) in ordered.iter().enumerate() {
            let v =
                js_round(i as f64 / (n.max(1) - 1).max(1) as f64 * (SHARE_RAMP_STEPS - 1) as f64);
            step.insert(
                id.as_str().to_string(),
                (v as usize).min(SHARE_RAMP_STEPS - 1),
            );
        }
    }
    step
}

/// the role for a harness step: the share-ramp step, or dim when absent
/// (TS closure tail of `harnessColorFor`)
pub fn harness_role(step: Option<usize>) -> Role {
    match step {
        Some(k) => Role::Share(k.min(SHARE_RAMP_STEPS - 1)),
        None => Role::Dim,
    }
}

/// display width of a string in terminal columns — re-exported here because
/// every identity consumer (cards, rails, badges) measures with it
pub fn width_of(s: &str) -> usize {
    display_width(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::types::HarnessId;

    #[test]
    fn provider_marks_are_one_column_and_labels_are_human() {
        assert_eq!(provider_mark("openai"), "\u{25c8}");
        assert_eq!(provider_label("openai"), "OpenAI");
        assert_eq!(provider_mark("z.ai"), "\u{25c6}");
        assert_eq!(provider_label("zed.dev"), "Zed");
        assert_eq!(provider_label("unidentified"), "unidentified");
        // unknown upstreams get a deterministic mark no known provider claims
        let a = provider_mark("some-new-upstream");
        let b = provider_mark("some-new-upstream");
        assert_eq!(a, b, "deterministic");
        let taken: Vec<&str> = PROVIDER_MARKS.iter().map(|(_, m, _)| *m).collect();
        assert!(!taken.contains(&a.as_str()), "fallback skips known marks");
        // and the label is the raw name
        assert_eq!(provider_label("some-new-upstream"), "some-new-upstream");
    }

    #[test]
    fn harness_glyph_and_abbr_come_from_the_registry() {
        let zcode = HarnessId::new("zcode");
        assert_eq!(harness_glyph(&zcode), "\u{2b22}");
        assert_eq!(harness_abbr(&zcode), "ZCD");
        let unknown = HarnessId::new("mystery");
        assert_eq!(harness_glyph(&unknown), "\u{25aa}");
        assert_eq!(harness_abbr(&unknown), "MYS");
    }

    #[test]
    fn short_model_drops_the_org_prefix_and_fits() {
        assert_eq!(short_model("zai-org/GLM-5.3-Flash"), "GLM-5.3-Flash");
        assert_eq!(short_model("claude-opus-4-6"), "claude-opus-4-6");
        let long = short_model("a-very-long-model-name-that-goes-on-and-on");
        assert!(display_width(&long) <= 22);
        assert!(long.ends_with('\u{2026}'), "fit ends in an ellipsis");
    }

    #[test]
    fn unique_model_labels_disambiguate_colliding_short_names() {
        let items = vec![
            (
                "zai-org/GLM-5.3-Flash".to_string(),
                Some("z.ai".to_string()),
            ),
            (
                "other/GLM-5.3-Flash".to_string(),
                Some("fireworks-ai".to_string()),
            ),
            ("openai/gpt-5".to_string(), Some("openai".to_string())),
        ];
        let labels = unique_model_labels(&items, 22);
        // the short names collide, the FULL names do not, so the full names win
        assert_eq!(labels[0], "zai-org/GLM-5.3-Flash");
        assert_eq!(labels[1], "other/GLM-5.3-Flash");
        assert_eq!(labels[2], "gpt-5", "a unique short label stays short");
        // when even the (truncated) full names collide — both models are 23
        // columns sharing their first 22, so fit(22) produces one string — the
        // upstream is appended
        let items = vec![
            (("a".repeat(22) + "1"), Some("z.ai".to_string())),
            (("a".repeat(22) + "2"), Some("fireworks-ai".to_string())),
        ];
        let labels = unique_model_labels(&items, 22);
        assert_eq!(
            labels[0],
            fit(&format!("{} z.ai", "a".repeat(22) + "1"), 30)
        );
        assert_eq!(
            labels[1],
            fit(&format!("{} fireworks-ai", "a".repeat(22) + "2"), 30)
        );
        assert_ne!(labels[0], labels[1], "the appended upstream disambiguates");
    }

    #[test]
    fn delta_reads_direction_with_the_right_tone() {
        assert_eq!(delta_info(100, 0), ("\u{2013}".to_string(), Role::Dim, 0));
        assert_eq!(
            delta_info(105, 100),
            ("\u{25b2}5%".to_string(), Role::Danger, 1)
        );
        assert_eq!(
            delta_info(100, 100),
            ("\u{b1}0%".to_string(), Role::Muted, 0)
        );
        assert_eq!(
            delta_info(150, 100),
            ("\u{25b2}50%".to_string(), Role::Danger, 1)
        );
        assert_eq!(
            delta_info(50, 100),
            ("\u{25bc}50%".to_string(), Role::Fg, -1)
        );
    }

    #[test]
    fn spark_string_maps_values_to_block_levels() {
        assert_eq!(spark_string(&[]), "");
        assert_eq!(spark_string(&[0, 0, 0]), "\u{2581}\u{2581}\u{2581}");
        assert_eq!(
            spark_string(&[1, 2, 3, 4]),
            "\u{2583}\u{2585}\u{2586}\u{2588}"
        );
        // zero series still renders (max clamps to 1)
        assert_eq!(spark_string(&[0]).len(), 3);
    }

    #[test]
    fn fractional_bar_never_exceeds_its_width() {
        assert_eq!(fractional_bar(0.0, 10), "");
        assert_eq!(fractional_bar(1.0, 4), "\u{2588}\u{2588}\u{2588}\u{2588}");
        // 45% of 10 columns: 4 full blocks + 1 fractional edge block
        assert_eq!(display_width(&fractional_bar(0.45, 10)), 5);
        assert_eq!(display_width(&fractional_bar(0.0, 0)), 0);
    }

    #[test]
    fn harness_steps_band_by_cumulative_share_when_skewed() {
        // one harness owns most of the volume: bands land at 50/80/95/99%
        let ordered = ["a", "b", "c", "d"].map(HarnessId::new).to_vec();
        let weights = [900i64, 40, 5, 1];
        let steps = harness_steps(&ordered, &weights);
        assert_eq!(steps["a"], 0, "the biggest always owns step 0");
        assert!(steps["b"] > steps["a"], "share falls with rank");
    }

    #[test]
    fn harness_steps_spread_evenly_when_not_skewed() {
        let ordered = ["a", "b", "c"].map(HarnessId::new).to_vec();
        let weights = [10i64, 10, 10];
        let steps = harness_steps(&ordered, &weights);
        assert_eq!(steps["a"], 0);
        assert_eq!(steps["b"], 2);
        assert_eq!(steps["c"], 4);
        assert_eq!(harness_role(Some(0)), Role::Share(0));
        assert_eq!(harness_role(None), Role::Dim);
    }
}

//! Upstream identity for the web payload: a mono-safe mark and a label per
//! provider, ported from `apps/cli/src/lib/identity.ts` (`providerMark` /
//! `providerLabel` — the parts the report needs).
//!
//! COLOUR IS NOT IDENTITY (identity.ts:1): every mark is from the Geometric
//! Shapes / Miscellaneous Symbols blocks, which ship in virtually every
//! monospace font, and the web report additionally carries each provider's
//! name. P6's TUI will promote this to a full `cli::identity` with the harness
//! glyphs and rank ramps; the web only needs marks and labels.

/// Known upstream marks and labels (TS `PROVIDER_MARKS`, identity.ts:99).
/// Unicode is written as `\u{…}` escapes on purpose — raw glyph characters
/// have been mangled by tooling before.
const PROVIDER_MARKS: &[(&str, &str, &str)] = &[
    // (name-lowercased, mark, label)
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
    ("cline", "\u{25be}", "Cline"),
    ("commandcode", "\u{2318}", "Command Code"),
    ("command-code", "\u{2318}", "Command Code"),
    ("zed.dev", "\u{25a3}", "Zed"),
    ("vllm-local", "\u{25d0}", "vLLM"),
    ("ollama", "\u{25d0}", "Ollama"),
    ("gmi", "\u{25d1}", "GMI"),
    ("unidentified", "?", "unidentified"),
    ("unknown", "?", "unknown"),
];

/// Marks for providers with no table entry (TS `FALLBACK_MARKS`,
/// identity.ts:166): two unrecognised upstreams must stay distinguishable —
/// below 256 colours the colour cannot help, so the mark is the identity.
const FALLBACK_MARKS: [&str; 17] = [
    "\u{25cb}", "\u{25cc}", "\u{25c7}", "\u{25ba}", "\u{25bc}", "\u{25c4}", "\u{25ca}", "\u{25b8}",
    "\u{2b1f}", "\u{2b1b}", "\u{25ef}", "\u{25a3}", "\u{25d0}", "\u{25b3}", "\u{25bd}", "\u{2b22}",
    "\u{25ab}",
];

fn lookup(name: &str) -> Option<(&'static str, &'static str)> {
    let lower = name.to_lowercase();
    PROVIDER_MARKS
        .iter()
        .find(|(key, _, _)| *key == lower)
        .map(|&(_, mark, label)| (mark, label))
}

/// 1-column mark for an upstream; deterministic fallback for unknowns
/// (TS `providerMark`, identity.ts:172). The fallback skips any mark a known
/// provider already claims.
pub fn provider_mark(name: &str) -> String {
    if let Some((mark, _)) = lookup(name) {
        return mark.to_string();
    }
    // `h = (h * 31 + charCodeAt(i)) >>> 0` over the lowercased name,
    // UTF-16 code units, unsigned 32-bit wraparound.
    let mut h: u32 = 0;
    for unit in name.to_lowercase().encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(u32::from(unit));
    }
    for i in 0..FALLBACK_MARKS.len() {
        let m = FALLBACK_MARKS[(h as usize + i) % FALLBACK_MARKS.len()];
        if !PROVIDER_MARKS.iter().any(|&(_, mark, _)| mark == m) {
            return m.to_string();
        }
    }
    "\u{25cb}".to_string()
}

/// Human label for an upstream, for legends and tooltips-by-legend
/// (TS `providerLabel`, identity.ts:188).
pub fn provider_label(name: &str) -> String {
    match lookup(name) {
        Some((_, label)) => label.to_string(),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_upstreams_get_their_mark_and_label() {
        assert_eq!(provider_mark("gmi"), "\u{25d1}");
        assert_eq!(provider_label("gmi"), "GMI");
        // lookup lowercases: harnesses record mixed case
        assert_eq!(provider_mark("OpenAI"), "\u{25c8}");
        assert_eq!(provider_label("ZED.DEV"), "Zed");
        assert_eq!(provider_mark("unknown"), "?");
        assert_eq!(provider_label("unknown"), "unknown");
    }

    #[test]
    fn unknown_upstreams_get_a_deterministic_unique_mark() {
        let a = provider_mark("some-mystery-upstream");
        let b = provider_mark("some-mystery-upstream");
        assert_eq!(a, b, "the same name keeps its mark across runs");
        // and it never collides with a mark a known provider claims
        let taken: Vec<&str> = PROVIDER_MARKS.iter().map(|&(_, m, _)| m).collect();
        assert!(!taken.contains(&a.as_str()));
        // two different unknowns are usually distinguishable
        assert_ne!(a, provider_mark("another-mystery-upstream"));
        // an unknown label is just the name
        assert_eq!(
            provider_label("some-mystery-upstream"),
            "some-mystery-upstream"
        );
    }
}

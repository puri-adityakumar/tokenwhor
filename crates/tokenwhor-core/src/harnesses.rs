//! Ported 1:1 from the TS repo's `packages/core/src/harnesses.ts`.
//!
//! The harness registry every surface agrees on. Unicode is written as `\u{…}`
//! escapes on purpose: raw glyph characters have been mangled by tooling
//! before (TS comment, harnesses.ts:1).

/// Fixed order -> stable hues (append only, never reorder) (TS `HARNESS_ORDER`).
pub const HARNESS_ORDER: [&str; 18] = [
    "codex",
    "opencode",
    "hermes",
    "claude",
    "gemini",
    "cline",
    "commandcode",
    "zcode",
    "zed",
    "pi",
    "amp",
    "crush",
    "goose",
    "qwen",
    "kimi",
    "droid",
    "codebuff",
    "grok",
];

/// Short badge + glyph so meaning survives without color (TS `HARNESS_META`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessMeta {
    pub abbr: &'static str,
    pub glyph: &'static str,
}

/// Registry lookup by harness id; `None` for ids not in the registry, exactly
/// like a missing key in the TS `Record`.
pub fn harness_meta(id: &str) -> Option<HarnessMeta> {
    let meta = match id {
        "codex" => HarnessMeta {
            abbr: "CDX",
            glyph: "\u{25c8}",
        },
        "opencode" => HarnessMeta {
            abbr: "OCD",
            glyph: "\u{25ce}",
        },
        "hermes" => HarnessMeta {
            abbr: "HRM",
            glyph: "\u{2726}",
        },
        "claude" => HarnessMeta {
            abbr: "CLD",
            glyph: "\u{2733}",
        },
        "gemini" => HarnessMeta {
            abbr: "GEM",
            glyph: "\u{2727}",
        },
        "cline" => HarnessMeta {
            abbr: "CLN",
            glyph: "\u{25c6}",
        },
        "commandcode" => HarnessMeta {
            abbr: "CMD",
            glyph: "\u{2318}",
        },
        "zcode" => HarnessMeta {
            abbr: "ZCD",
            glyph: "\u{2b22}",
        },
        "zed" => HarnessMeta {
            abbr: "ZED",
            glyph: "\u{25a3}",
        },
        "pi" => HarnessMeta {
            abbr: "PI",
            glyph: "\u{03c0}",
        },
        "amp" => HarnessMeta {
            abbr: "AMP",
            glyph: "\u{26a1}",
        },
        "crush" => HarnessMeta {
            abbr: "CRS",
            glyph: "\u{25b2}",
        },
        "goose" => HarnessMeta {
            abbr: "GSE",
            glyph: "\u{25c9}",
        },
        "qwen" => HarnessMeta {
            abbr: "QWN",
            glyph: "\u{25c7}",
        },
        "kimi" => HarnessMeta {
            abbr: "KMI",
            glyph: "\u{25d0}",
        },
        "droid" => HarnessMeta {
            abbr: "DRD",
            glyph: "\u{2b21}",
        },
        "codebuff" => HarnessMeta {
            abbr: "CDB",
            glyph: "\u{2b12}",
        },
        "grok" => HarnessMeta {
            abbr: "GRK",
            glyph: "\u{2715}",
        },
        _ => return None,
    };
    Some(meta)
}

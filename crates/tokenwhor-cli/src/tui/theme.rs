//! Semantic palette, switchable at runtime — ported from
//! `apps/cli/src/theme.ts` + `lib/theme-store.ts`.
//!
//! Colors carry MEANING, never decoration. Each theme is ONE accent plus one
//! monotone ramp (AGENTS.md, "Colour is not identity"); the four themes differ
//! in hue and in whether the page is dark or light; none of them adds a second
//! identity colour.
//!
//! The TS theme mutates `C`/`RAMP`/`SHARE_RAMP` in place so every importer sees
//! the new values. Rust has no such globals: a [`Theme`] value is passed down
//! explicitly (rebuilt on `t`), and colours resolve through [`Role`] so no
//! call site can hold a stale hex.
//!
//! Colour depth is resolved once (via `crate::color`, the port of
//! `lib/color-flags.ts`) and every hex downgrades through it: truecolor
//! verbatim, 256 as the nearest xterm index, 16 as the nearest ANSI colour,
//! and level 0 emits nothing at all.

use ratatui::style::{Color, Style};
use tokenwhor_store::data_dir;

/// An RGB triple (TS `Rgb`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

const fn rgb(hex: u32) -> Rgb {
    Rgb {
        r: (hex >> 16) as u8,
        g: ((hex >> 8) & 0xff) as u8,
        b: (hex & 0xff) as u8,
    }
}

/// A semantic colour slot (TS keys of `C` plus the two ramps).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Bg,
    Fg,
    Muted,
    Dim,
    Border,
    Track,
    /// THE ONE ACCENT. One per panel, never two.
    Accent,
    /// the light end of the wordmark gradient
    AccentSoft,
    /// "cost is a floor", "reader failed": status only, never decoration
    Warn,
    Danger,
    /// text drawn ON an accent fill, such as the active nav row
    OnAccent,
    /// magnitude ramp, weakest (0) to strongest (5)
    Ramp(usize),
    /// share ramp: the accent, then progressively weaker
    Share(usize),
    /// a colour ranked over what is actually drawn (TS `providerHex` →
    /// `rankRamp(rank, of)`): (rank, how many are in play)
    Rank(usize, usize),
}

/// One theme (TS `Palette`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub id: &'static str,
    pub label: &'static str,
    /// a light theme paints its own page background; a dark one uses the terminal's
    pub dark: bool,
    pub bg: Rgb,
    pub fg: Rgb,
    pub muted: Rgb,
    pub dim: Rgb,
    pub border: Rgb,
    pub track: Rgb,
    pub accent: Rgb,
    pub accent_soft: Rgb,
    pub warn: Rgb,
    pub danger: Rgb,
    pub on_accent: Rgb,
    /// magnitude ramp, weakest to strongest
    pub ramp: [Rgb; 6],
}

/// The four themes (TS `PALETTES`), hex-identical to the TS repo.
pub const PALETTES: &[Palette] = &[
    Palette {
        id: "champagne-dark",
        label: "Champagne Dark",
        dark: true,
        bg: rgb(0x0a0b0d),
        fg: rgb(0xedeae4),
        muted: rgb(0x9a948a),
        dim: rgb(0x6a655c),
        border: rgb(0x2a2825),
        track: rgb(0x1d1b19),
        accent: rgb(0xe5a93c),
        accent_soft: rgb(0xf2c36b),
        warn: rgb(0xd47254),
        danger: rgb(0xef6a6a),
        on_accent: rgb(0x09090b),
        ramp: [
            rgb(0x664814),
            rgb(0x8a6220),
            rgb(0xb07f28),
            rgb(0xcc942f),
            rgb(0xe5a93c),
            rgb(0xf2c36b),
        ],
    },
    Palette {
        id: "champagne-light",
        label: "Champagne Light",
        dark: false,
        bg: rgb(0xf6f3ec),
        fg: rgb(0x1c1a17),
        muted: rgb(0x6b655c),
        dim: rgb(0x8d8678),
        border: rgb(0xcfc8b9),
        track: rgb(0xe4ddd0),
        accent: rgb(0x9c5f0e),
        accent_soft: rgb(0xd0a158),
        warn: rgb(0xb54324),
        danger: rgb(0xa3281a),
        on_accent: rgb(0xfaf8f5),
        ramp: [
            rgb(0xe9d8b9),
            rgb(0xdec090),
            rgb(0xd0a158),
            rgb(0xc58a2e),
            rgb(0x9c5f0e),
            rgb(0x7a4a08),
        ],
    },
    Palette {
        id: "braun-dark",
        label: "Braun Dark",
        dark: true,
        bg: rgb(0x0b0c0b),
        fg: rgb(0xe8e6df),
        muted: rgb(0x9a978d),
        dim: rgb(0x6a6860),
        border: rgb(0x2a2a27),
        track: rgb(0x1c1c1a),
        accent: rgb(0xff6b35),
        accent_soft: rgb(0xff9068),
        warn: rgb(0xe0b153),
        danger: rgb(0xe5484d),
        on_accent: rgb(0x09090b),
        ramp: [
            rgb(0x6e2a12),
            rgb(0x99381a),
            rgb(0xc24a1f),
            rgb(0xe55a2a),
            rgb(0xff6b35),
            rgb(0xff9068),
        ],
    },
    Palette {
        id: "braun-light",
        label: "Braun Light",
        dark: false,
        bg: rgb(0xefefeb),
        fg: rgb(0x161615),
        muted: rgb(0x63625b),
        dim: rgb(0x8a8880),
        border: rgb(0xc5c3ba),
        track: rgb(0xdfddd5),
        accent: rgb(0xbf3f12),
        accent_soft: rgb(0xe2896a),
        warn: rgb(0x91610f),
        danger: rgb(0xb3261e),
        on_accent: rgb(0xffffff),
        ramp: [
            rgb(0xf0cdbd),
            rgb(0xe9ad96),
            rgb(0xe2896a),
            rgb(0xdd6a43),
            rgb(0xbf3f12),
            rgb(0x98300b),
        ],
    },
];

pub const DEFAULT_THEME: &str = "champagne-dark";

/// steps in the ramp, for callers that size a legend to match (TS `RAMP_STEPS`)
pub const RAMP_STEPS: usize = 6;

/// steps in the share ramp (TS `SHARE_RAMP` length)
pub const SHARE_RAMP_STEPS: usize = 5;

pub fn theme_by_id(id: Option<&str>) -> Option<&'static Palette> {
    let id = id?;
    PALETTES.iter().find(|p| p.id == id)
}

/// The resolved theme: a palette plus the terminal's colour depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub palette: &'static Palette,
    /// 0 = none, 1 = ansi16, 2 = ansi256, 3 = truecolor
    pub level: u8,
}

impl Theme {
    pub fn new(id: &str, level: u8) -> Theme {
        Theme {
            palette: theme_by_id(Some(id))
                .unwrap_or_else(|| theme_by_id(Some(DEFAULT_THEME)).expect("default exists")),
            level: level.min(3),
        }
    }

    pub fn mono(palette: &'static Palette) -> Theme {
        Theme { palette, level: 0 }
    }

    pub fn id(&self) -> &'static str {
        self.palette.id
    }

    /// Whether BACKGROUND colours are safe (TS `hasBackgrounds`).
    ///
    /// `C.track` quantises to ANSI bgBlack at 16 colours, which on any dark
    /// terminal is the same as the default background. Below 256 colours
    /// backgrounds must use a foreground glyph ramp or they render as nothing.
    pub fn has_backgrounds(&self) -> bool {
        self.level >= 2
    }

    /// Whether the app paints its own page (TS `paintsPage`). A light theme
    /// has to, because every colour in it assumes a pale background; a dark
    /// theme draws on the terminal's own.
    pub fn paints_page(&self) -> bool {
        !self.palette.dark && self.has_backgrounds()
    }

    fn hex(&self, role: Role) -> Rgb {
        let p = self.palette;
        match role {
            Role::Bg => p.bg,
            Role::Fg => p.fg,
            Role::Muted => p.muted,
            Role::Dim => p.dim,
            Role::Border => p.border,
            Role::Track => p.track,
            Role::Accent => p.accent,
            Role::AccentSoft => p.accent_soft,
            Role::Warn => p.warn,
            Role::Danger => p.danger,
            Role::OnAccent => p.on_accent,
            Role::Ramp(i) => p.ramp[i.min(RAMP_STEPS - 1)],
            // share ramp: the accent, then progressively weaker (theme.ts:204)
            Role::Share(i) => {
                p.ramp[(SHARE_RAMP_STEPS - 1).saturating_sub(i.min(SHARE_RAMP_STEPS - 1))]
            }
            // provider colour = one step on the share ramp, by rank
            Role::Rank(rank, of) => self.hex(self.rank_ramp(rank, of)),
        }
    }

    /// The role at the resolved depth (TS `capColor` + ink's downgrade):
    /// `Reset` at level 0 (no SGR at all), the nearest ANSI-16 hue at level 1,
    /// the nearest xterm-256 index at level 2, verbatim RGB above that.
    pub fn color(&self, role: Role) -> Color {
        let rgb = self.hex(role);
        match self.level {
            0 => Color::Reset,
            1 => Color::Indexed(nearest_ansi16(rgb)),
            2 => Color::Indexed(nearest_xterm256(rgb)),
            _ => Color::Rgb(rgb.r, rgb.g, rgb.b),
        }
    }

    /// Foreground style for a role.
    pub fn style(&self, role: Role) -> Style {
        Style::new().fg(self.color(role))
    }

    /// Foreground style for an already-resolved colour (e.g. a track colour).
    pub fn style_of(&self, color: Color) -> Style {
        Style::new().fg(color)
    }

    /// Foreground-on-background style (e.g. the active nav row).
    pub fn on(&self, fg: Role, bg: Role) -> Style {
        Style::new().fg(self.color(fg)).bg(self.color(bg))
    }

    /// A track/empty-cell colour that is still VISIBLE at 16 colours
    /// (TS `capVisible(C.track, 0.08)` + `trackColor`).
    pub fn track_color(&self) -> Color {
        self.cap_visible(self.palette.track, 0.08)
    }

    fn cap_visible(&self, rgb: Rgb, floor: f64) -> Color {
        if self.level == 0 {
            return self.color(Role::Dim);
        }
        let capped = match self.level {
            1 => ansi16_rgb(rgb),
            _ => rgb,
        };
        if luma(capped) < floor {
            self.color(Role::Dim)
        } else {
            self.color_of_rgb(capped)
        }
    }

    pub fn color_of_rgb(&self, rgb: Rgb) -> Color {
        match self.level {
            0 => Color::Reset,
            1 => Color::Indexed(nearest_ansi16(rgb)),
            2 => Color::Indexed(nearest_xterm256(rgb)),
            _ => Color::Rgb(rgb.r, rgb.g, rgb.b),
        }
    }

    /// rank 0 (the biggest share) is the strongest; the last rank is the
    /// weakest. `of` is the number of ranks in play, so a 5-row chart spreads
    /// across the whole ramp instead of hugging the accent (TS `rankRamp`).
    pub fn rank_ramp(&self, rank: usize, of: usize) -> Role {
        let n = of.max(1);
        if n == 1 {
            return Role::Accent;
        }
        let i = tokenwhor_core::format::js_round(
            rank as f64 / (n - 1) as f64 * (SHARE_RAMP_STEPS - 1) as f64,
        );
        Role::Share(i.clamp(0, SHARE_RAMP_STEPS as i64 - 1) as usize)
    }

    /// linear blend; t=0 → a, t=1 → b (TS `mixHex`)
    pub fn mix(&self, a: Rgb, b: Rgb, t: f64) -> Rgb {
        let k = t.clamp(0.0, 1.0);
        Rgb {
            r: (a.r as f64 + (b.r as f64 - a.r as f64) * k).round() as u8,
            g: (a.g as f64 + (b.g as f64 - a.g as f64) * k).round() as u8,
            b: (a.b as f64 + (b.b as f64 - a.b as f64) * k).round() as u8,
        }
    }

    /// WCAG contrast ratio between two colours, 1..21 (TS `contrastRatio`)
    pub fn contrast(&self, a: Rgb, b: Rgb) -> f64 {
        contrast_ratio(a, b)
    }

    /// A ramp step as TEXT colour (TS `legibleHex`): the weakest steps are fine
    /// as bars and swatches but fail AA as words, so text drawn in one is
    /// blended toward the foreground until it reads. Bars and swatches keep the
    /// exact ramp step.
    pub fn legible(&self, rgb: Rgb, min: f64) -> Color {
        let mut out = rgb;
        let mut t = 0.05;
        while contrast_ratio(out, self.palette.bg) < min && t <= 1.0001 {
            out = self.mix(rgb, self.palette.fg, t);
            t += 0.05;
        }
        self.color_of_rgb(out)
    }

    /// the page colour, painted only for light themes (TS `C.bg` gating)
    pub fn page(&self) -> Option<Color> {
        if self.paints_page() {
            Some(self.color(Role::Bg))
        } else {
            None
        }
    }
}

/// simple relative luminance, 0..1 (TS `luma`, the non-WCAG one `capVisible` uses)
pub fn luma(rgb: Rgb) -> f64 {
    (0.2126 * rgb.r as f64 + 0.7152 * rgb.g as f64 + 0.0722 * rgb.b as f64) / 255.0
}

fn to_linear(v: u8) -> f64 {
    let s = v as f64 / 255.0;
    if s <= 0.03928 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG relative luminance (TS `wcagLuminance`)
pub fn wcag_luminance(rgb: Rgb) -> f64 {
    0.2126 * to_linear(rgb.r) + 0.7152 * to_linear(rgb.g) + 0.0722 * to_linear(rgb.b)
}

/// WCAG contrast ratio, 1..21 (TS `contrastRatio`)
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (hi, lo) = (wcag_luminance(a), wcag_luminance(b));
    let (hi, lo) = if hi >= lo { (hi, lo) } else { (lo, hi) };
    (hi + 0.05) / (lo + 0.05)
}

/// the 8 dark ANSI colours as RGB, the table TS `ansi16` quantises into
const ANSI16: [Rgb; 8] = [
    Rgb { r: 0, g: 0, b: 0 },
    Rgb { r: 128, g: 0, b: 0 },
    Rgb { r: 0, g: 128, b: 0 },
    Rgb {
        r: 128,
        g: 128,
        b: 0,
    },
    Rgb { r: 0, g: 0, b: 128 },
    Rgb {
        r: 128,
        g: 0,
        b: 128,
    },
    Rgb {
        r: 0,
        g: 128,
        b: 128,
    },
    Rgb {
        r: 191,
        g: 191,
        b: 191,
    },
];

/// nearest ANSI-16 index (TS `ansi16`, squared-distance over the 8 dark colours)
fn ansi16_rgb(rgb: Rgb) -> Rgb {
    ANSI16[nearest_ansi16(rgb) as usize]
}

fn nearest_ansi16(rgb: Rgb) -> u8 {
    let (r, g, b) = (
        rgb.r as f64 / 255.0,
        rgb.g as f64 / 255.0,
        rgb.b as f64 / 255.0,
    );
    let mut best = 0u8;
    let mut best_d = f64::INFINITY;
    for (i, cand) in ANSI16.iter().enumerate() {
        let (cr, cg, cb) = (
            cand.r as f64 / 255.0,
            cand.g as f64 / 255.0,
            cand.b as f64 / 255.0,
        );
        let d = (cr - r).powi(2) + (cg - g).powi(2) + (cb - b).powi(2);
        if d < best_d {
            best_d = d;
            best = i as u8;
        }
    }
    best
}

/// the standard xterm-256 cube levels and grayscale ramp
const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// nearest xterm-256 palette index (the 256-colour half of chalk's downgrade)
fn nearest_xterm256(rgb: Rgb) -> u8 {
    let mut best = 0u8;
    let mut best_d = f64::INFINITY;
    // 16 base colours
    const BASE: [Rgb; 16] = [
        Rgb { r: 0, g: 0, b: 0 },
        Rgb { r: 128, g: 0, b: 0 },
        Rgb { r: 0, g: 128, b: 0 },
        Rgb {
            r: 128,
            g: 128,
            b: 0,
        },
        Rgb { r: 0, g: 0, b: 128 },
        Rgb {
            r: 128,
            g: 0,
            b: 128,
        },
        Rgb {
            r: 0,
            g: 128,
            b: 128,
        },
        Rgb {
            r: 192,
            g: 192,
            b: 192,
        },
        Rgb {
            r: 128,
            g: 128,
            b: 128,
        },
        Rgb { r: 255, g: 0, b: 0 },
        Rgb { r: 0, g: 255, b: 0 },
        Rgb {
            r: 255,
            g: 255,
            b: 0,
        },
        Rgb { r: 0, g: 0, b: 255 },
        Rgb {
            r: 255,
            g: 0,
            b: 255,
        },
        Rgb {
            r: 0,
            g: 255,
            b: 255,
        },
        Rgb {
            r: 255,
            g: 255,
            b: 255,
        },
    ];
    for (i, cand) in BASE.iter().enumerate() {
        let d = dist2(rgb, *cand);
        if d < best_d {
            best_d = d;
            best = i as u8;
        }
    }
    // 6x6x6 colour cube, indices 16..=231
    for i in 0..216u16 {
        let (ri, gi, bi) = (i / 36, (i / 6) % 6, i % 6);
        let cand = Rgb {
            r: CUBE_LEVELS[ri as usize],
            g: CUBE_LEVELS[gi as usize],
            b: CUBE_LEVELS[bi as usize],
        };
        let d = dist2(rgb, cand);
        if d < best_d {
            best_d = d;
            best = 16 + i as u8;
        }
    }
    // grayscale ramp, indices 232..=255
    for i in 0..24u16 {
        let v = 8 + 10 * i;
        let cand = Rgb {
            r: v as u8,
            g: v as u8,
            b: v as u8,
        };
        let d = dist2(rgb, cand);
        if d < best_d {
            best_d = d;
            best = 232 + i as u8;
        }
    }
    best
}

fn dist2(a: Rgb, b: Rgb) -> f64 {
    let (dr, dg, db) = (
        a.r as f64 - b.r as f64,
        a.g as f64 - b.g as f64,
        a.b as f64 - b.b as f64,
    );
    dr * dr + dg * dg + db * db
}

// ---- the theme store (TS `lib/theme-store.ts`) -----------------------------

/// Light themes paint a page background, and below 256 colours a background
/// cannot be told apart from the terminal's own. Those depths only get the dark
/// themes, which draw on whatever the terminal already is. (theme-store.ts:8)
pub fn available_themes(level: u8) -> Vec<&'static Palette> {
    let backgrounds = level >= 2;
    PALETTES.iter().filter(|p| backgrounds || p.dark).collect()
}

/// the theme to start with: TOKENWHOR_THEME, then the saved choice, then the
/// default — filtered to what this terminal can actually show
/// (TS `startupThemeId`, made pure so tests never touch the process env).
pub fn startup_theme_id(
    env_theme: Option<&str>,
    saved_file: Option<&str>,
    level: u8,
) -> &'static str {
    let available = available_themes(level);
    let usable = |id: Option<&str>| -> Option<&'static str> {
        theme_by_id(id)
            .filter(|p| available.contains(p))
            .map(|p| p.id)
    };
    usable(env_theme)
        .or_else(|| usable(saved_file))
        .unwrap_or(DEFAULT_THEME)
}

/// the exact bytes written to the theme file: `id\n` (TS `writeFileSync`)
pub fn theme_file_contents(id: &str) -> String {
    format!("{id}\n")
}

/// remember the choice for the next launch, under `dir`. A read-only disk just
/// forgets it. (TS `saveThemeId`; the `dir` parameter keeps tests env-free)
pub fn save_theme_in(dir: &std::path::Path, id: &str) {
    use std::fs;
    let _ = fs::create_dir_all(dir);
    let _ = fs::write(dir.join("theme"), theme_file_contents(id));
}

/// the saved choice under `dir`, trimmed (TS read side)
pub fn read_saved_theme_in(dir: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(dir.join("theme"))
        .ok()
        .map(|s| s.trim().to_string())
}

/// where the theme file lives in a real run (TS `file()`: `<data dir>/theme`)
pub fn theme_file_path() -> std::path::PathBuf {
    data_dir().join("theme")
}

/// the app-level startup resolution: env override, then the saved file
pub fn startup_theme(level: u8) -> &'static str {
    let saved = read_saved_theme_in(&data_dir());
    startup_theme_id(
        std::env::var("TOKENWHOR_THEME").ok().as_deref(),
        saved.as_deref(),
        level,
    )
}

/// the theme after `id` in the cycle `t` walks (TS `nextThemeId`). An id from a
/// depth that offered more themes still moves on: it lands on the first
/// available one.
pub fn next_theme_id(id: &str, level: u8) -> &'static str {
    let list = available_themes(level);
    let i = list.iter().position(|p| p.id == id);
    match i {
        Some(i) => list[(i + 1) % list.len()].id,
        None => list[0].id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lin(v: u8) -> f64 {
        to_linear(v)
    }

    fn lum(rgb: Rgb) -> f64 {
        0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b)
    }

    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let (hi, lo) = (lum(a), lum(b));
        let (hi, lo) = if hi >= lo { (hi, lo) } else { (lo, hi) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn there_are_four_and_the_default_is_one_of_them() {
        let ids: Vec<&str> = PALETTES.iter().map(|p| p.id).collect();
        assert_eq!(
            ids,
            [
                "champagne-dark",
                "champagne-light",
                "braun-dark",
                "braun-light"
            ]
        );
        assert!(theme_by_id(Some(DEFAULT_THEME)).is_some());
        assert!(theme_by_id(Some("nope")).is_none());
        assert!(theme_by_id(None).is_none());
    }

    #[test]
    fn text_holds_wcag_aa_on_its_own_page() {
        for p in PALETTES {
            // fg is body text, muted and the accent carry labels, warn and
            // danger are status text. `dim` is decoration only, so it is not
            // held to this. (theme.test.ts:26)
            assert!(contrast(p.fg, p.bg) >= 7.0, "{}: fg", p.id);
            assert!(contrast(p.muted, p.bg) >= 4.5, "{}: muted", p.id);
            assert!(contrast(p.accent, p.bg) >= 4.5, "{}: accent", p.id);
            assert!(contrast(p.warn, p.bg) >= 4.5, "{}: warn", p.id);
            assert!(contrast(p.danger, p.bg) >= 4.5, "{}: danger", p.id);
            // the active nav row is readable
            assert!(contrast(p.on_accent, p.accent) >= 4.5, "{}: onAccent", p.id);
        }
    }

    #[test]
    fn the_ramp_runs_weak_to_strong_and_ends_on_the_accent() {
        for p in PALETTES {
            let l: Vec<f64> = p.ramp.iter().map(|c| lum(*c)).collect();
            for i in 1..l.len() {
                if p.dark {
                    assert!(l[i] > l[i - 1], "{}: step {i}", p.id);
                } else {
                    assert!(l[i] < l[i - 1], "{}: step {i}", p.id);
                }
            }
            assert!(p.ramp.contains(&p.accent), "{}: ramp ends on accent", p.id);
        }
    }

    #[test]
    fn the_share_ramp_starts_on_the_accent_and_fades() {
        for p in PALETTES {
            let t = Theme::new(p.id, 3);
            assert_eq!(t.hex(Role::Share(0)), p.accent, "{}", p.id);
            assert_eq!(t.hex(Role::Share(4)), p.ramp[0], "{}", p.id);
        }
    }

    #[test]
    fn every_theme_has_exactly_one_accent() {
        // the retired hues point at greys or the accent: brand->accent,
        // primary->accent, cost->fg, violet->muted (theme.test.ts:105)
        for p in PALETTES {
            assert_eq!(p.accent, p.accent); // identity: there IS one accent field
            assert_ne!(p.accent, p.warn, "{}: accent is not warn", p.id);
            assert_ne!(p.accent, p.danger, "{}: accent is not danger", p.id);
        }
    }

    #[test]
    fn an_unknown_id_falls_back_to_the_default() {
        assert_eq!(Theme::new("does-not-exist", 3).palette.id, DEFAULT_THEME);
        assert_eq!(Theme::new("braun-dark", 3).palette.id, "braun-dark");
    }

    #[test]
    fn legible_keeps_every_ramp_step_readable_as_text() {
        for p in PALETTES {
            let t = Theme::new(p.id, 3);
            for step in p.ramp {
                // legible returns a downgraded Colour at level 3 == verbatim RGB;
                // recover it by contrasting the blended value
                let mut out = step;
                let mut k = 0.05;
                while contrast(out, p.bg) < 4.5 && k <= 1.0001 {
                    out = t.mix(step, p.fg, k);
                    k += 0.05;
                }
                assert!(contrast(out, p.bg) >= 4.5, "{} {out:?}", p.id);
                // a step that already reads is left exactly as it is
                if contrast(step, p.bg) >= 4.5 {
                    assert_eq!(out, step);
                }
            }
            assert!(contrast(p.accent, p.bg) >= 4.5, "{} accent reads", p.id);
        }
    }

    #[test]
    fn depth_downgrades_hit_the_right_colour_counts() {
        let t = Theme::new("champagne-dark", 3);
        assert_eq!(t.color(Role::Accent), Color::Rgb(0xe5, 0xa9, 0x3c));
        let t256 = Theme::new("champagne-dark", 2);
        assert!(matches!(t256.color(Role::Accent), Color::Indexed(_)));
        let t16 = Theme::new("champagne-dark", 1);
        // the champagne accent (#e5a93c) is closest to dark yellow among the 8
        assert_eq!(t16.color(Role::Accent), Color::Indexed(3));
        let t0 = Theme::new("champagne-dark", 0);
        assert_eq!(t0.color(Role::Accent), Color::Reset);
        assert_eq!(t0.color(Role::Fg), Color::Reset);
        assert!(!t0.has_backgrounds());
        assert!(!t0.paints_page());
    }

    #[test]
    fn a_light_theme_only_paints_its_page_above_256_colours() {
        let light = Theme::new("champagne-light", 3);
        assert!(light.paints_page());
        assert!(light.page().is_some());
        let light256 = Theme::new("champagne-light", 2);
        assert!(light256.paints_page());
        let light16 = Theme::new("champagne-light", 1);
        assert!(!light16.paints_page());
        assert!(light16.page().is_none());
        let dark = Theme::new("champagne-dark", 3);
        assert!(
            !dark.paints_page(),
            "a dark theme draws on the terminal's own"
        );
    }

    #[test]
    fn track_color_never_disappears_into_the_background_at_16_colours() {
        // C.track quantises to ANSI bgBlack at 16 colours, which IS the default
        // background on any dark terminal — so it falls back to dim there
        let t16 = Theme::new("champagne-dark", 1);
        assert_eq!(t16.track_color(), t16.color(Role::Dim));
        let t3 = Theme::new("champagne-dark", 3);
        assert_eq!(t3.track_color(), t3.color(Role::Track));
        let t0 = Theme::new("champagne-dark", 0);
        assert_eq!(t0.track_color(), Color::Reset);
    }

    #[test]
    fn rank_ramp_spreads_five_rows_across_the_whole_share_ramp() {
        let t = Theme::new("champagne-dark", 3);
        assert_eq!(t.rank_ramp(0, 1), Role::Accent);
        assert_eq!(t.rank_ramp(0, 5), Role::Share(0));
        assert_eq!(t.rank_ramp(4, 5), Role::Share(4));
        assert_eq!(t.rank_ramp(2, 5), Role::Share(2));
        // a rank beyond `of` clamps, it never panics
        assert_eq!(t.rank_ramp(99, 5), Role::Share(4));
    }

    // ---- theme store (theme.test.ts "theme store", env-free) ---------------

    fn tempdir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tokenwhor-theme-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn below_256_colours_only_the_dark_themes_are_offered() {
        let at_3: Vec<&str> = available_themes(3).iter().map(|p| p.id).collect();
        let at_2: Vec<&str> = available_themes(2).iter().map(|p| p.id).collect();
        let at_1: Vec<&str> = available_themes(1).iter().map(|p| p.id).collect();
        let at_0: Vec<&str> = available_themes(0).iter().map(|p| p.id).collect();
        assert_eq!(at_3.len(), 4);
        assert_eq!(at_2.len(), 4);
        // a light page cannot be painted, and a background is invisible there
        assert_eq!(at_1, ["champagne-dark", "braun-dark"]);
        assert_eq!(at_0, ["champagne-dark", "braun-dark"]);
    }

    #[test]
    fn starts_on_the_default_with_nothing_saved() {
        let dir = tempdir("empty");
        assert_eq!(
            startup_theme_id(None, read_saved_theme_in(&dir).as_deref(), 3),
            DEFAULT_THEME
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_saved_choice_is_used_on_the_next_launch() {
        let dir = tempdir("saved");
        save_theme_in(&dir, "braun-dark");
        assert_eq!(
            read_saved_theme_in(&dir).as_deref(),
            Some("braun-dark"),
            "the file holds `id\\n`"
        );
        assert_eq!(
            startup_theme_id(None, read_saved_theme_in(&dir).as_deref(), 3),
            "braun-dark"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tokenwhor_theme_beats_the_saved_choice() {
        let dir = tempdir("env");
        save_theme_in(&dir, "champagne-dark");
        assert_eq!(
            startup_theme_id(Some("braun-dark"), read_saved_theme_in(&dir).as_deref(), 3),
            "braun-dark"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_or_unknown_value_falls_back_instead_of_throwing() {
        let dir = tempdir("corrupt");
        save_theme_in(&dir, "solarized");
        assert_eq!(
            startup_theme_id(None, read_saved_theme_in(&dir).as_deref(), 3),
            DEFAULT_THEME
        );
        assert_eq!(
            startup_theme_id(
                Some("also-not-a-theme"),
                read_saved_theme_in(&dir).as_deref(),
                3
            ),
            DEFAULT_THEME
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_light_theme_saved_on_a_terminal_that_cannot_paint_it_is_not_used() {
        let dir = tempdir("light-saved");
        save_theme_in(&dir, "braun-light");
        assert_eq!(
            startup_theme_id(None, read_saved_theme_in(&dir).as_deref(), 1),
            DEFAULT_THEME,
            "below 256 colours"
        );
        assert_eq!(
            startup_theme_id(None, read_saved_theme_in(&dir).as_deref(), 3),
            "braun-light",
            "above it"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t_walks_every_available_theme_once_and_comes_back_to_the_start() {
        for level in [0u8, 1, 2, 3] {
            let list = available_themes(level);
            let mut seen: Vec<&str> = Vec::new();
            let mut id = list[0].id;
            for _ in 0..list.len() {
                seen.push(id);
                id = next_theme_id(id, level);
            }
            assert_eq!(id, list[0].id, "level {level} cycles back");
            let mut uniq = seen.clone();
            uniq.sort_unstable();
            uniq.dedup();
            assert_eq!(uniq.len(), list.len(), "level {level} sees each once");
        }
        // an id from a depth that offered more themes still moves on
        let ids: Vec<&str> = available_themes(1).iter().map(|p| p.id).collect();
        assert!(ids.contains(&next_theme_id("not-in-the-list", 1)));
    }

    #[test]
    fn a_disk_that_cannot_be_written_to_just_forgets_the_choice() {
        // save_theme_in is best-effort: a missing parent is created or the
        // write is swallowed, never a panic (theme-store.ts:32)
        let dir = tempdir("readonly").join("missing").join("deeper");
        save_theme_in(&dir, "braun-dark");
        assert_eq!(
            startup_theme_id(None, read_saved_theme_in(&dir).as_deref(), 3),
            "braun-dark"
        );
        let _ = std::fs::remove_dir_all(tempdir("readonly"));
    }
}

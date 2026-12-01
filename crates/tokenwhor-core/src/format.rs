//! Ported 1:1 from the TS repo's `packages/core/src/format.ts`.

use chrono::TimeZone;

/// `Math.round` as ES defines it: `floor(x + 0.5)` — ties go toward +∞, which
/// differs from Rust's `f64::round` (half away from zero) on negatives.
/// Public since P5: the web payload's own `fmt`/`shareVar` are JS numbers too.
pub fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// `Number.prototype.toFixed` as ES defines it: pick the integer `n` for which
/// `n / 10^d` is closest to `v`; on a tie pick the LARGER `n`. (Rust's
/// `format!("{:.d}")` rounds half-to-even, which would print 1.225 as "1.22"
/// where JS prints "1.23" territory — so format the scaled integer by hand.)
/// Public since P5: the HTML report's KB figure is `(len/1024).toFixed(0)`.
pub fn to_fixed(v: f64, decimals: u32) -> String {
    let scale = 10f64.powi(decimals as i32);
    let scaled = v * scale;
    let frac = scaled.fract();
    let rounded = if frac >= 0.5 || frac == -0.5 {
        // tie picks the LARGER n (toward +∞), per ES Number#toFixed
        scaled.ceil()
    } else if frac < -0.5 {
        scaled.floor()
    } else {
        scaled.trunc()
    };
    let neg = rounded < 0.0;
    let mut digits = format!("{}", rounded.abs() as i128);
    let d = decimals as usize;
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    // the zero-fill belongs to the DIGIT STRING (0.01 -> "001" -> "0" + "." +
    // "01"), not to the output prefix: pushing it into `out` before the split
    // rendered $0.01 as "$00.1"
    if digits.len() <= d {
        digits = format!("{}{}", "0".repeat(d - digits.len() + 1), digits);
    }
    let split = digits.len().saturating_sub(d);
    out.push_str(&digits[..split]);
    if d > 0 {
        out.push('.');
        out.push_str(&digits[split..]);
    }
    out
}

/// 1234567 -> "1.2M" (TS `fmtTokens`, format.ts:2).
pub fn fmt_tokens(n: f64) -> String {
    if !n.is_finite() {
        return "0".to_string();
    }
    let abs = n.abs();
    if abs >= 1e9 {
        format!("{}B", trim(n / 1e9))
    } else if abs >= 1e6 {
        format!("{}M", trim(n / 1e6))
    } else if abs >= 1e3 {
        format!("{}K", trim(n / 1e3))
    } else {
        format!("{}", js_round(n))
    }
}

fn trim(v: f64) -> String {
    if v >= 100.0 {
        to_fixed(v, 0)
    } else if v >= 10.0 {
        to_fixed(v, 1)
    } else {
        to_fixed(v, 2)
    }
}

/// Integer with en-US thousands grouping (TS `fmtNumber`).
pub fn fmt_number(n: f64) -> String {
    let v = js_round(n);
    let neg = v < 0;
    let digits = format!("{}", v.unsigned_abs());
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    if neg { format!("-{grouped}") } else { grouped }
}

pub fn fmt_cost(usd: Option<f64>) -> String {
    let usd = match usd {
        Some(v) if v.is_finite() => v,
        _ => return "\u{2014}".to_string(),
    };
    if usd == 0.0 {
        return "$0.00".to_string();
    }
    if usd < 0.01 {
        return "<$0.01".to_string();
    }
    format!("${}", to_fixed(usd, 2))
}

/// DISPLAY width of a string, in terminal columns (TS `displayWidth`,
/// format.ts:35).
///
/// Project paths and session names come from other people's machines and can
/// contain CJK, fullwidth forms, emoji or combining marks. Counting code units
/// instead of columns is what moved every panel's right border and overflowed
/// the plot axis in the TS app. Every layout primitive below is in columns.
pub fn display_width(s: &str) -> usize {
    let mut w = 0usize;
    for ch in s.chars() {
        let cp = ch as u32;
        if cp == 0 {
            continue;
        }
        // combining marks and variation selectors occupy no column of their own
        if (0x0300..=0x036f).contains(&cp) || (0xfe00..=0xfe0f).contains(&cp) || cp == 0x200d {
            continue;
        }
        w += if is_wide(cp) { 2 } else { 1 };
    }
    w
}

fn is_wide(cp: u32) -> bool {
    (0x1100..=0x115f).contains(&cp) // Hangul Jamo
        || (0x2e80..=0x303e).contains(&cp) // CJK radicals, Kangxi
        || (0x3041..=0x33ff).contains(&cp) // Hiragana, Katakana, CJK compat
        || (0x3400..=0x4dbf).contains(&cp) // CJK ext A
        || (0x4e00..=0x9fff).contains(&cp) // CJK unified
        || (0xa000..=0xa4cf).contains(&cp) // Yi
        || (0xac00..=0xd7a3).contains(&cp) // Hangul syllables
        || (0xf900..=0xfaff).contains(&cp) // CJK compat ideographs
        || (0xfe30..=0xfe6f).contains(&cp) // CJK compat forms
        || (0xff00..=0xff60).contains(&cp) // fullwidth forms
        || (0xffe0..=0xffe6).contains(&cp)
        || (0x1f300..=0x1f64f).contains(&cp) // emoji
        || (0x1f900..=0x1f9ff).contains(&cp)
        || (0x20000..=0x3fffd).contains(&cp) // CJK ext B+
}

/// Truncate to `w` DISPLAY columns, never splitting a wide character.
pub fn slice_to_width(s: &str, w: usize) -> String {
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let cw = display_width(&ch.to_string());
        if used + cw > w {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

/// The ONE truncation policy (TS `fit`, format.ts:88): every clip ends in an
/// ellipsis. At 80 columns a hard cut on a right-hand numeric field dropped
/// the `%`, so a percentage read as a bare number.
pub fn fit(s: &str, w: usize) -> String {
    if w == 0 {
        return String::new();
    }
    if display_width(s) <= w {
        return s.to_string();
    }
    if w == 1 {
        return slice_to_width(s, 1);
    }
    format!("{}\u{2026}", slice_to_width(s, w - 1))
}

/// Like `fit`, but never truncates a NUMBER: a clipped "18%" reads as "18" —
/// a wrong number rather than a missing word. Numeric fields are dropped by
/// the caller instead, via this returning `None`.
pub fn fit_number(s: &str, w: usize) -> Option<String> {
    if display_width(s) <= w {
        Some(s.to_string())
    } else {
        None
    }
}

/// Pad to `w` DISPLAY columns.
pub fn pad(s: &str, w: usize) -> String {
    let t = fit(s, w);
    let extra = w.saturating_sub(display_width(&t));
    format!("{t}{}", " ".repeat(extra))
}

/// Left-align `s` in `w` display columns.
pub fn pad_end_to(s: &str, w: usize) -> String {
    let t = fit(s, w);
    let extra = w.saturating_sub(display_width(&t));
    format!("{t}{}", " ".repeat(extra))
}

/// Right-align `s` in `w` display columns.
pub fn pad_start_to(s: &str, w: usize) -> String {
    let t = fit(s, w);
    let extra = w.saturating_sub(display_width(&t));
    format!("{}{t}", " ".repeat(extra))
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Day keys -> short axis labels (TS `dayLabel`, format.ts:130). Emit the
/// shortest form that still identifies the day.
pub fn day_label(day: &str, width: u8) -> String {
    let b = day.as_bytes();
    let well_shaped = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit);
    if !well_shaped {
        return day.to_string();
    }
    let mm = &day[5..7];
    let dd = &day[8..10];
    let mo: Option<usize> = mm.parse::<usize>().ok().filter(|m| (1..=12).contains(m));
    let mon = mo.map(|m| MONTHS[m - 1]);
    match width {
        0 => dd.to_string(),
        1 => format!("{} {}", mon.unwrap_or(mm), dd),
        _ => match mon {
            Some(mon) => format!("{mon} {dd}"),
            None => format!("{mm}-{dd}"),
        },
    }
}

/// "2026-09" -> "Sep" (TS `monthLabel`).
pub fn month_label(ym: &str) -> String {
    let slice: String = ym.chars().skip(5).take(2).collect();
    match slice.parse::<usize>() {
        Ok(m) if (1..=12).contains(&m) => MONTHS[m - 1].to_string(),
        _ => ym.to_string(),
    }
}

/// x-axis label row aligned 1:1 with plot columns (TS `axisLine`,
/// format.ts:165).
///
/// - **Placement.** The plot interpolates data across its full width, so data
///   index `i` sits at character column `round(i * (cols-1) / (n-1))` — not at
///   column `i`.
/// - **Density.** At most one label per `max_label + gap` columns.
///
/// Walks RIGHT TO LEFT and refuses anything that would touch: the most recent
/// dates are the ones a reader needs, so when space runs out the oldest go.
/// Everything is measured in display columns — a CJK label is more code units
/// than columns, and indexing by code unit both under-clipped it and desynced
/// the placement.
pub fn axis_line(labels: &[String], cols: usize, max_label: usize, gap: usize) -> String {
    let n = labels.len();
    if n == 0 || cols == 0 {
        return String::new();
    }
    let slot = (max_label + gap).max(1);
    let room = (((cols + gap) / slot) as i64).max(1) as usize;
    let count = room.min(n);
    let col_of = |i: usize| -> i64 {
        if n == 1 {
            0
        } else {
            js_round((i as f64) * ((cols - 1) as f64) / ((n - 1) as f64))
        }
    };

    // Pre-filled with spaces (TS `new Array(cols).fill(' ')`); a wide
    // character's continuation slot becomes empty so the row's display width
    // still equals `cols`.
    let mut out: Vec<String> = vec![" ".to_string(); cols];
    let mut next_start = i64::MAX;
    for k in (0..count).rev() {
        let i = if count == 1 {
            n - 1
        } else {
            js_round((k as f64) * ((n - 1) as f64) / ((count - 1) as f64)) as usize
        };
        let label = fit(labels.get(i).map(String::as_str).unwrap_or(""), max_label);
        if label.is_empty() {
            continue;
        }
        let lw = display_width(&label) as i64;
        let end = col_of(i);
        let at = end + 1 - lw;
        if at < 0 || at >= cols as i64 {
            continue;
        }
        if next_start - end <= gap as i64 {
            continue;
        }
        // `out` is indexed by COLUMN, so a double-width character occupies two
        // slots: itself plus an empty continuation slot.
        let at = at as usize;
        let head = slice_to_width(&label, at);
        let mut c = at;
        for ch in head.chars() {
            let w = display_width(&ch.to_string());
            if c + w > cols {
                break;
            }
            out[c] = ch.to_string();
            if w == 2 && c + 1 < cols {
                out[c + 1] = String::new();
            }
            c += w;
        }
        next_start = at as i64;
    }
    out.concat()
}

/// epoch ms -> "2026-09-19" (local) (TS `dayKey`, format.ts:207). Identical to
/// [`crate::types::local_day_key`]; kept as its own function because the TS
/// file has both.
pub fn day_key(ms: i64) -> String {
    match chrono::Local.timestamp_millis_opt(ms).single() {
        Some(d) => d.format("%Y-%m-%d").to_string(),
        None => "0000-00-00".to_string(),
    }
}

pub fn fmt_date(ms: i64) -> String {
    day_key(ms)
}

pub fn fmt_date_time(ms: i64) -> String {
    match chrono::Local.timestamp_millis_opt(ms).single() {
        Some(d) => format!("{} {}", day_key(ms), d.format("%H:%M")),
        None => "0000-00-00 00:00".to_string(),
    }
}

pub fn project_name(p: &str) -> String {
    if p.is_empty() {
        return "\u{2014}".to_string();
    }
    let trimmed = p.trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    parts
        .last()
        .copied()
        .filter(|s| !s.is_empty())
        .unwrap_or(p)
        .to_string()
}

/// "5m ago", never "in the future": clock skew between devices must not read
/// as a prediction (TS `agoLabel`, format.ts:233).
pub fn ago_label(from_ms: Option<i64>, now_ms: i64) -> String {
    let from = match from_ms {
        Some(v) => v,
        None => return "never".to_string(),
    };
    let s = ((now_ms - from) / 1000).max(0);
    if s < 60 {
        "just now".to_string()
    } else if s < 3600 {
        format!("{}m ago", s / 60)
    } else if s < 86_400 {
        format!("{}h ago", s / 3600)
    } else {
        format!("{}d ago", s / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_fixed_pads_the_digit_string_not_the_output_prefix() {
        // 0.01 * 100 == 1.0000000000000002 in f64; the zero-fill used to land
        // BEFORE the decimal split, rendering $0.01 as "$00.1"
        assert_eq!(to_fixed(0.01, 2), "0.01");
        assert_eq!(to_fixed(0.05, 2), "0.05");
        assert_eq!(to_fixed(0.1, 2), "0.10");
        assert_eq!(to_fixed(0.5, 2), "0.50");
        assert_eq!(to_fixed(0.005, 2), "0.01");
        assert_eq!(to_fixed(5.0, 2), "5.00");
        assert_eq!(to_fixed(123.456, 2), "123.46");
        assert_eq!(to_fixed(-0.01, 2), "-0.01");
        assert_eq!(to_fixed(1_615.0, 0), "1615");
        assert_eq!(to_fixed(1.615e6, 1), "1615000.0");
        // fmt_cost rides on it
        assert_eq!(fmt_cost(Some(0.01)), "$0.01");
        // sub-cent costs read as a bound, not a rounded figure
        assert_eq!(fmt_cost(Some(0.005)), "<$0.01");
    }
}

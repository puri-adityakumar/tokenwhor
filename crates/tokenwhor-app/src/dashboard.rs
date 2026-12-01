//! Shared data and rasterization for the interactive dashboards.

use chrono::{DateTime, Days, Local, NaiveDate};
use tokenwhor_core::aggregate::{Aggregate, harness_label};
use tokenwhor_core::format::{fmt_cost, fmt_tokens};
use tokenwhor_core::types::{HarnessId, HarnessResult};

pub const WEEK: usize = 7;
// Horizontal rectangles in the stepped mark's 100 × 100 design space.
pub const MARK: [(f32, f32, f32, f32); 7] = [
    (0.0, 0.0, 100.0, 25.0),
    (42.0, 25.0, 58.0, 3.0),
    (42.0, 28.0, 28.0, 16.0),
    (20.0, 44.0, 50.0, 12.0),
    (20.0, 56.0, 25.0, 16.0),
    (0.0, 72.0, 45.0, 8.0),
    (0.0, 80.0, 24.0, 20.0),
];
pub const GLYPHS: [&str; 3] = ["◈", "✳", "◇"];
pub const VIEWS: [(&str, &str); 9] = [
    ("Overview", "◈"),
    ("Graphs", "▥"),
    ("Harnesses", "⌘"),
    ("Providers", "◎"),
    ("Models", "◇"),
    ("Projects", "▣"),
    ("Sessions", "≡"),
    ("Health", "✚"),
    ("Flex", "✦"),
];

pub fn series_inks(theme: &str) -> [u32; 4] {
    if theme.ends_with("light") {
        [0xaa531e, 0x27736d, 0x745694, 0x6b655c]
    } else if theme == "braun-dark" {
        [0xfa9468, 0x8cc8bc, 0xb6a1da, 0x9a978d]
    } else {
        [0xf5b56d, 0x7ec9bc, 0xb9a4e6, 0x9a948a]
    }
}

pub fn known_cost(cost: Option<f64>, partial: bool) -> String {
    let mut text = fmt_cost(cost);
    if cost.is_some() && partial {
        text.push('+');
    }
    text
}

#[derive(Debug, Clone)]
pub struct HarnessRow {
    pub id: HarnessId,
    pub name: String,
    pub path: String,
    pub tokens: i64,
    pub sessions: i64,
    pub cost: Option<f64>,
    pub partial: bool,
    pub share: f64,
}

pub fn harness_rows(aggregate: &Aggregate, harnesses: &[HarnessResult]) -> Vec<HarnessRow> {
    let mut rows = aggregate
        .by_harness
        .iter()
        .map(|(id, usage)| HarnessRow {
            id: id.clone(),
            name: harness_label(harnesses, id),
            path: harnesses
                .iter()
                .find(|h| &h.id == id)
                .map_or_else(String::new, |h| h.data_path.clone()),
            tokens: usage.total,
            sessions: usage.sessions,
            cost: usage.cost_usd,
            partial: usage.cost_has_unknown,
            share: if aggregate.grand_total > 0 {
                usage.total as f64 * 100.0 / aggregate.grand_total as f64
            } else {
                0.0
            },
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
    rows
}

#[derive(Debug, Clone)]
pub struct Day {
    pub date: NaiveDate,
    pub tokens: i64,
    pub sessions: i64,
    pub cost: Option<f64>,
    pub harness_tokens: Vec<i64>,
}

impl Day {
    pub fn label(&self) -> String {
        self.date.format("%a %d").to_string()
    }

    pub fn value(&self, metric: Metric, source: Option<usize>) -> f64 {
        match metric {
            Metric::Tokens => source.map_or(self.tokens, |i| {
                self.harness_tokens.get(i).copied().unwrap_or(0)
            }) as f64,
            Metric::Sessions => self.sessions as f64,
            Metric::Cost => self.cost.unwrap_or(0.0),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Week {
    pub days: [Day; WEEK],
    pub harness_names: Vec<String>,
}

impl Week {
    pub fn new(aggregate: &Aggregate, harnesses: &[HarnessRow], now: i64) -> Self {
        let today = DateTime::from_timestamp_millis(now)
            .unwrap_or_default()
            .with_timezone(&Local)
            .date_naive();
        let days = std::array::from_fn(|index| {
            let date = today - Days::new((WEEK - 1 - index) as u64);
            let key = date.format("%Y-%m-%d").to_string();
            let bucket = aggregate
                .by_day
                .binary_search_by(|day| day.day.cmp(&key))
                .ok()
                .map(|i| &aggregate.by_day[i]);
            Day {
                date,
                tokens: bucket.map_or(0, |d| d.total),
                sessions: bucket.map_or(0, |d| d.sessions),
                cost: bucket.and_then(|d| d.cost_usd),
                harness_tokens: harnesses
                    .iter()
                    .map(|h| {
                        bucket
                            .and_then(|d| d.by_harness.get(&h.id))
                            .copied()
                            .unwrap_or(0)
                    })
                    .collect(),
            }
        });
        let harness_names = harnesses.iter().map(|h| h.name.clone()).collect();
        Self {
            days,
            harness_names,
        }
    }

    pub fn label(&self) -> String {
        format!(
            "{} – {}",
            self.days[0].date.format("%b %d"),
            self.days[WEEK - 1].date.format("%b %d")
        )
    }

    pub fn graph(&self, metric: Metric, source: Option<usize>) -> Graph {
        let source = source.filter(|_| metric == Metric::Tokens);
        let values = self.days.each_ref().map(|day| day.value(metric, source));
        let observed = self
            .days
            .each_ref()
            .map(|day| metric != Metric::Cost || day.cost.is_some());
        let bands = self.days.each_ref().map(|day| {
            let mut colors = [0; 4];
            for (i, amount) in day.harness_tokens.iter().enumerate() {
                colors[i.min(3)] += *amount;
            }
            colors
        });
        Graph {
            metric,
            values,
            observed,
            bands,
            ink: source.unwrap_or(0).min(3),
        }
    }

    pub fn breakdown(&self, day: usize) -> impl Iterator<Item = (&str, i64, usize)> {
        let names = self.harness_names.iter().take(3).map(String::as_str);
        let names = names.chain((self.harness_names.len() > 3).then_some("Other"));
        let bands = &self.days[day].harness_tokens;
        names.enumerate().map(move |(ink, name)| {
            let count = if ink == 3 {
                bands[3..].iter().sum()
            } else {
                bands[ink]
            };
            (name, count, ink)
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pattern {
    #[default]
    Blend,
    Bayer,
    Radial,
}

impl Pattern {
    pub fn startup() -> Self {
        match std::env::var("TOKENWHOR_PATTERN").as_deref() {
            Ok("bayer") => Self::Bayer,
            Ok("radial") => Self::Radial,
            _ => Self::Blend,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Blend => "Blend",
            Self::Bayer => "Bayer",
            Self::Radial => "Radial",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Blend => Self::Bayer,
            Self::Bayer => Self::Radial,
            Self::Radial => Self::Blend,
        }
    }

    pub fn threshold(self, x: usize, y: usize, center: (f64, f64), art: bool) -> f64 {
        const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        if self == Self::Radial || (self == Self::Blend && art) {
            ((x as f64 - center.0).hypot(y as f64 - center.1) / 5.0).fract()
        } else {
            (f64::from(BAYER[y & 3][x & 3]) + 0.5) / 16.0
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Metric {
    #[default]
    Tokens,
    Sessions,
    Cost,
}

impl Metric {
    pub const ALL: [Self; 3] = [Self::Tokens, Self::Sessions, Self::Cost];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Tokens => "Tokens",
            Self::Sessions => "Sessions",
            Self::Cost => "Cost",
        }
    }

    pub fn format(self, amount: f64) -> String {
        match self {
            Self::Tokens => fmt_tokens(amount),
            Self::Sessions => format!("{amount:.0}"),
            Self::Cost => fmt_cost(Some(amount)),
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Plot {
    #[default]
    Stacked,
    Trace,
    Columns,
}

impl Plot {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stacked => "Stacked",
            Self::Trace => "Trace",
            Self::Columns => "Columns",
        }
    }

    pub fn step(self, direction: isize, stacked: bool) -> Self {
        let options = if stacked {
            &[Self::Stacked, Self::Trace, Self::Columns][..]
        } else {
            &[Self::Trace, Self::Columns][..]
        };
        let current = options
            .iter()
            .position(|plot| *plot == self)
            .unwrap_or_default();
        options[(current as isize + direction).rem_euclid(options.len() as isize) as usize]
    }
}

#[derive(Debug, Clone)]
pub struct Graph {
    pub metric: Metric,
    pub values: [f64; WEEK],
    pub observed: [bool; WEEK],
    bands: [[i64; 4]; WEEK],
    ink: usize,
}

impl Graph {
    pub fn value(&self, index: usize) -> String {
        if self.observed[index] {
            self.metric.format(self.values[index])
        } else {
            "—".into()
        }
    }

    pub fn peak(&self) -> usize {
        (0..WEEK).filter(|i| self.observed[*i]).fold(0, |best, i| {
            if !self.observed[best] || self.values[i] > self.values[best] {
                i
            } else {
                best
            }
        })
    }

    pub fn change(&self, index: usize) -> String {
        if index == 0 {
            return "First day in range".into();
        }
        if !(self.observed[index] && self.observed[index - 1]) {
            return "No prior cost comparison".into();
        }
        let change = self.values[index] - self.values[index - 1];
        let sign = if change < 0.0 { "−" } else { "+" };
        format!("{sign}{} vs previous day", self.metric.format(change.abs()))
    }

    pub fn raster(
        &self,
        width: usize,
        height: usize,
        plot: Plot,
        focus: usize,
        pattern: Pattern,
    ) -> Raster {
        let mut raster = Raster::new(width, height);
        let max = self.values[self.peak()].max(f64::EPSILON);
        let stride = width as f64 / WEEK as f64;
        for x in 0..width {
            let position = (x as f64 + 0.5) / stride;
            let day = (position as usize).min(WEEK - 1);
            let fraction = position - day as f64;
            if plot != Plot::Trace && !(0.12..=0.88).contains(&fraction) {
                continue;
            }
            let u = (position - 0.5).clamp(0.0, (WEEK - 1) as f64);
            let lower = u as usize;
            let upper = (lower + 1).min(WEEK - 1);
            let value = if plot == Plot::Trace {
                let f = u.fract();
                self.values[lower] * (1.0 - f) + self.values[upper] * f
            } else {
                self.values[day]
            };
            if !self.observed[day] {
                continue;
            }
            let size = ((value / max * height.saturating_sub(2) as f64).round() as usize)
                .clamp(1, height.max(1));
            let top = height.saturating_sub(size);
            for y in top..height {
                let fraction = (height as f64 - y as f64 - 0.5) / size as f64;
                let ink = if plot == Plot::Stacked && self.values[day] > 0.0 {
                    let mut remaining = fraction * self.values[day];
                    self.bands[day]
                        .iter()
                        .position(|weight| {
                            remaining -= *weight as f64;
                            remaining < 0.0
                        })
                        .unwrap_or(3)
                } else {
                    self.ink
                };
                let density = if plot == Plot::Trace { 0.19 } else { 0.40 }
                    + 0.35 * fraction
                    + if day == focus { 0.17 } else { 0.0 };
                let center = ((day as f64 + 0.5) * stride, height as f64 - 1.0);
                if y == top || pattern.threshold(x, y, center, false) < density {
                    raster.set(x, y, ink);
                }
            }
        }
        raster
    }
}

pub struct Raster {
    pub width: usize,
    pub height: usize,
    pixels: Vec<Option<usize>>,
}

impl Raster {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![None; width * height],
        }
    }

    fn set(&mut self, x: usize, y: usize, ink: usize) {
        self.pixels[y * self.width + x] = Some(ink);
    }

    pub fn get(&self, x: usize, y: usize) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.pixels[y * self.width + x]
    }

    pub fn pixels(&self) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
        self.pixels
            .iter()
            .enumerate()
            .filter_map(|(i, pixel)| pixel.map(|ink| (i % self.width, i / self.width, ink)))
    }

    pub fn braille(&self, col: usize, row: usize) -> (char, usize) {
        const DOTS: [[u32; 4]; 2] = [[1, 2, 4, 64], [8, 16, 32, 128]];
        let mut counts = [0; 4];
        let mut mask = 0;
        for (x, column) in DOTS.iter().enumerate() {
            for (y, bit) in column.iter().enumerate() {
                if let Some(ink) = self.get(col * 2 + x, row * 4 + y) {
                    counts[ink] += 1;
                    mask |= bit;
                }
            }
        }
        let ink = (1..counts.len()).fold(0, |a, b| if counts[b] > counts[a] { b } else { a });
        (
            char::from_u32(0x2800 + mask).expect("Braille codepoint"),
            ink,
        )
    }
}

pub fn emblem(index: usize, pattern: Pattern) -> Raster {
    emblem_at(index, pattern, 48, 48)
}

pub fn emblem_at(index: usize, pattern: Pattern, width: usize, height: usize) -> Raster {
    let mut raster = Raster::new(width, height);
    let center = ((width as f64 - 1.0) / 2.0, (height as f64 - 1.0) / 2.0);
    for y in 0..height {
        for x in 0..width {
            let u = (x as f64 - center.0) * 2.4 / width as f64;
            let v = (y as f64 - center.1) * 2.4 / height as f64;
            let radius = u.hypot(v);
            let angle = v.atan2(u);
            let petals = (8.0 * angle).cos();
            let density = match index % 3 {
                0 if (0.49..=0.98).contains(&(u * 0.86).hypot(v * 1.25 + 0.20 * u)) => {
                    0.34 + 0.30 * (1.0 + (angle - 0.72).cos())
                }
                1 if (0.20..=0.67 + 0.23 * petals).contains(&radius) => {
                    0.32 + 0.60 * (1.0 - radius) + 0.16 * petals
                }
                2 if (0.45..=1.22).contains(&(u.abs() + v.abs())) => {
                    0.32 + 0.5 * if u > 0.0 { 0.9 } else { 0.4 } + if v < 0.0 { 0.15 } else { 0.0 }
                }
                _ => continue,
            };
            if pattern.threshold(x, y, center, true) < density {
                raster.set(x, y, index.min(3));
            }
        }
    }
    raster
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_matches_bayer_on_charts_and_radial_on_emblems() {
        let graph = Graph {
            metric: Metric::Tokens,
            values: [10.0, 30.0, 40.0, 10.0, 60.0, 20.0, 50.0],
            observed: [true; WEEK],
            bands: [[0; 4]; WEEK],
            ink: 0,
        };
        let plot = |pattern| graph.raster(56, 28, Plot::Columns, 6, pattern).pixels;
        assert_eq!(plot(Pattern::Blend), plot(Pattern::Bayer));
        assert_ne!(plot(Pattern::Blend), plot(Pattern::Radial));
        assert_eq!(
            emblem(1, Pattern::Blend).pixels,
            emblem(1, Pattern::Radial).pixels
        );
        assert_ne!(
            emblem(1, Pattern::Blend).pixels,
            emblem(1, Pattern::Bayer).pixels
        );
    }

    #[test]
    fn the_week_keeps_calendar_gaps_and_preserves_harness_breakdowns() {
        use tokenwhor_core::aggregate::aggregate;
        use tokenwhor_core::testing::{r, s};

        let now = DateTime::parse_from_rfc3339("2026-11-03T15:00:00Z")
            .unwrap()
            .timestamp_millis();
        let mut sessions = Vec::new();
        let mut harnesses = Vec::new();
        for (i, id) in ["codex", "claude", "opencode", "pi"]
            .into_iter()
            .enumerate()
        {
            let mut row = s(10 * (i + 1) as i64);
            row.harness = HarnessId::new(id);
            row.last_active_at = now;
            row.started_at = now;
            harnesses.push(r(vec![row.clone()], id));
            sessions.push(row);
        }
        let aggregate = aggregate(&sessions);
        let rows = harness_rows(&aggregate, &harnesses);
        let week = Week::new(&aggregate, &rows, now);
        let daily = week.graph(Metric::Tokens, None);
        assert_eq!(daily.values, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 100.0]);
        assert_eq!(week.graph(Metric::Tokens, Some(0)).values[6], 40.0);
        assert_eq!(week.breakdown(6).map(|(_, n, _)| n).sum::<i64>(), 100);
        assert_eq!(week.breakdown(6).last(), Some(("Other", 10, 3)));
        assert_eq!(week.graph(Metric::Cost, None).value(5), "—");
    }
}

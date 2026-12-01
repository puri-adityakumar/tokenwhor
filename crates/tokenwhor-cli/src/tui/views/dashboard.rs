use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use tokenwhor_app::dashboard::{
    GLYPHS, Graph, HarnessRow, Metric, Pattern, Plot, Raster, WEEK, Week, emblem_at, known_cost,
    series_inks,
};
use tokenwhor_core::aggregate::Aggregate;
use tokenwhor_core::format::{display_width, fit, fmt_number, fmt_tokens, pad_end_to};

use super::{failed_line, pct, section_title};
use crate::tui::theme::{Rgb, Role, Theme};

pub(super) fn ink_style(theme: &Theme, ink: usize) -> Style {
    let [_, r, g, b] = series_inks(theme.id())[ink].to_be_bytes();
    theme.style_of(theme.color_of_rgb(Rgb { r, g, b }))
}

fn text(s: impl AsRef<str>, width: usize, theme: &Theme, role: Role) -> Line<'static> {
    Line::styled(fit(s.as_ref(), width), theme.style(role))
}

fn rule(width: usize, theme: &Theme) -> Line<'static> {
    Line::styled("─".repeat(width), theme.style(Role::Border))
}

fn split(
    left: Vec<Line<'static>>,
    right: Vec<Line<'static>>,
    left_width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let count = left.len().max(right.len());
    let mut left = left.into_iter();
    let mut right = right.into_iter();
    (0..count)
        .map(|_| {
            let mut l = left.next().unwrap_or_default();
            l.spans
                .push(Span::raw(" ".repeat(left_width.saturating_sub(l.width()))));
            l.spans.push(Span::styled(" │ ", theme.style(Role::Border)));
            l.spans.extend(right.next().unwrap_or_default().spans);
            l
        })
        .collect()
}

fn plot_lines(raster: &Raster, cursor: Option<usize>, theme: &Theme) -> Vec<Line<'static>> {
    let width = raster.width / 2;
    let cursor = cursor.map(|d| (d * 2 + 1) * width / (2 * WEEK));
    (0..raster.height / 4)
        .map(|row| {
            Line::from(
                (0..width)
                    .map(|col| {
                        let (glyph, ink) = raster.braille(col, row);
                        if glyph == '⠀' && cursor == Some(col) {
                            Span::styled("┆", theme.style(Role::Muted))
                        } else {
                            let style = ink_style(theme, ink);
                            let style = if cursor == Some(col) {
                                style.add_modifier(Modifier::BOLD)
                            } else {
                                style
                            };
                            Span::styled(
                                if glyph == '⠀' {
                                    " ".into()
                                } else {
                                    glyph.to_string()
                                },
                                style,
                            )
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

struct PlotArea<'a> {
    week: &'a Week,
    day: usize,
    pattern: Pattern,
    theme: &'a Theme,
}

impl PlotArea<'_> {
    fn draw(
        &self,
        graph: &Graph,
        plot: Plot,
        width: usize,
        height: usize,
        cursor: bool,
    ) -> Vec<Line<'static>> {
        let peak = graph.value(graph.peak());
        let axis = (display_width(&peak) + 1).min(width.saturating_sub(WEEK * 3));
        let columns = width - axis;
        let raster = graph.raster(columns * 2, height * 4, plot, self.day, self.pattern);
        let mut lines = plot_lines(&raster, cursor.then_some(self.day), self.theme);
        for (i, line) in lines.iter_mut().enumerate() {
            let tick = if i == 0 {
                &peak
            } else if i + 1 == height {
                "0"
            } else {
                ""
            };
            line.spans.insert(
                0,
                Span::styled(
                    pad_end_to(&fit(tick, axis), axis),
                    self.theme.style(Role::Muted),
                ),
            );
        }
        let mut dates = vec![Span::raw(" ".repeat(axis))];
        for (i, day) in self.week.days.iter().enumerate() {
            let w = (i + 1) * columns / WEEK - i * columns / WEEK;
            let label = day.date.format("%d").to_string();
            let pad = w.saturating_sub(2) / 2;
            let text = pad_end_to(&format!("{}{label}", " ".repeat(pad)), w);
            dates.push(Span::styled(
                text,
                if i == self.day {
                    self.theme
                        .style(Role::Accent)
                        .add_modifier(Modifier::UNDERLINED)
                } else {
                    self.theme.style(Role::Muted)
                },
            ));
        }
        lines.push(Line::from(dates));
        lines
    }
}

fn harness_list(
    rows: &[HarnessRow],
    first: usize,
    current: usize,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    rows.iter()
        .enumerate()
        .map(|(i, row)| {
            let index = first + i;
            let value = format!("{:>7}  {:>3.0}%", fmt_tokens(row.tokens as f64), row.share);
            let name_width = width.saturating_sub(display_width(&value) + 4);
            let chosen = index == current;
            Line::from(vec![
                Span::styled(if chosen { "▸ " } else { "  " }, theme.style(Role::Accent)),
                Span::styled(
                    format!("{} ", GLYPHS[index % GLYPHS.len()]),
                    ink_style(theme, index.min(3)),
                ),
                Span::styled(
                    pad_end_to(&fit(&row.name, name_width), name_width),
                    theme.style(if chosen { Role::Accent } else { Role::Fg }),
                ),
                Span::styled(value, theme.style(Role::Muted)),
            ])
        })
        .collect()
}

fn legend(week: &Week, day: usize, width: usize, theme: &Theme) -> Line<'static> {
    let mut line = Line::default();
    for (name, _, ink) in week.breakdown(day) {
        let room = width.saturating_sub(line.width());
        if room < 5 {
            break;
        }
        line.spans.push(Span::styled("■ ", ink_style(theme, ink)));
        line.spans.push(Span::styled(
            fit(&format!("{name}  "), room - 2),
            theme.style(Role::Muted),
        ));
    }
    line
}

pub struct UsageView<'a> {
    pub agg: &'a Aggregate,
    pub week: &'a Week,
    pub rows: &'a [HarnessRow],
    pub day: usize,
    pub pattern: Pattern,
    pub theme: &'a Theme,
    pub width: usize,
    pub height: usize,
    pub failed: usize,
    pub range: &'a str,
}

impl UsageView<'_> {
    fn title(&self, name: &str, detail: Option<&str>) -> Line<'static> {
        section_title(name, detail, self.width, Role::Accent, self.theme)
    }

    fn header(&self, name: &str, detail: Option<&str>) -> Vec<Line<'static>> {
        let mut lines = vec![self.title(name, detail)];
        if self.failed > 0 {
            lines.push(failed_line(self.failed, self.theme));
        }
        lines
    }

    fn plot(&self) -> PlotArea<'_> {
        PlotArea {
            week: self.week,
            day: self.day,
            pattern: self.pattern,
            theme: self.theme,
        }
    }

    pub fn overview(&self, cursor: usize) -> Vec<Line<'static>> {
        let theme = self.theme;
        let width = self.width;
        let agg = self.agg;
        let mut lines = self.header("Overview", Some(self.range));
        let cost = known_cost(agg.total_cost_usd, agg.total_cost_has_unknown);
        let cost_label = if agg.total_cost_has_unknown && agg.total_cost_usd.is_some() {
            " (known floor)"
        } else {
            " known cost"
        };
        lines.push(Line::from(vec![
            Span::styled(
                fmt_tokens(agg.grand_total as f64),
                theme.style(Role::Fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" tokens   ·   ", theme.style(Role::Muted)),
            Span::styled(
                agg.session_count.to_string(),
                theme.style(Role::Fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" sessions   ·   ", theme.style(Role::Muted)),
            Span::styled(cost, theme.style(Role::Fg).add_modifier(Modifier::BOLD)),
            Span::styled(cost_label, theme.style(Role::Muted)),
        ]));
        if agg.unpriced_tokens > 0 {
            lines.push(text(
                format!(
                    "{} tokens unpriced ({})",
                    fmt_tokens(agg.unpriced_tokens as f64),
                    pct(agg.unpriced_tokens, agg.grand_total, 1)
                ),
                width,
                theme,
                Role::Warn,
            ));
        }
        lines.push(rule(width, theme));
        lines.push(self.title("Daily tokens · last 7 days", Some("2 Graphs ↗")));
        let height = self.height.saturating_sub(15).clamp(3, 7);
        lines.extend(self.plot().draw(
            &self.week.graph(Metric::Tokens, None),
            Plot::Stacked,
            width,
            height,
            false,
        ));
        let day = &self.week.days[self.day];
        let day_text = format!(
            "{} · {} tokens · {} sessions",
            day.label(),
            fmt_tokens(day.tokens as f64),
            day.sessions
        );
        let day_width = display_width(&day_text);
        let legend_width = width.saturating_sub(day_width + 2);
        let mut readout = legend(self.week, self.day, legend_width, theme);
        readout.spans.push(Span::raw(
            " ".repeat(width.saturating_sub(readout.width() + day_width)),
        ));
        readout
            .spans
            .push(Span::styled(day_text, theme.style(Role::Muted)));
        lines.push(readout);
        lines.push(rule(width, theme));
        let list = &self.rows[..self.rows.len().min(3)];
        let current = cursor.checked_rem(list.len()).unwrap_or_default();
        let left_width = (width - 3) * 11 / 20;
        let right_width = width - 3 - left_width;
        let mut left = vec![section_title(
            "Top harnesses",
            None,
            left_width,
            Role::Accent,
            theme,
        )];
        left.extend(harness_list(list, 0, current, left_width, theme));
        let mut right = vec![section_title(
            "Selected harness",
            None,
            right_width,
            Role::Accent,
            theme,
        )];
        if let Some(row) = list.get(current) {
            right.push(text(&row.name, right_width, theme, Role::Fg));
            right.push(text(
                format!(
                    "{} sessions · {}",
                    row.sessions,
                    known_cost(row.cost, row.partial)
                ),
                right_width,
                theme,
                Role::Muted,
            ));
            right.push(text("⏎ Inspect harness", right_width, theme, Role::Accent));
        } else {
            left.push(text(
                "No usage in this range",
                left_width,
                theme,
                Role::Muted,
            ));
        }
        lines.extend(split(left, right, left_width, theme));
        lines
    }

    pub fn graphs(&self, metric: Metric, source: Option<usize>, plot: Plot) -> Vec<Line<'static>> {
        let theme = self.theme;
        let width = self.width;
        let graph = self.week.graph(metric, source);
        let peak = graph.peak();
        let heading = format!("{} · {}", self.week.label(), self.pattern.label());
        let mut lines = self.header("Graphs", Some(&heading));
        let mut controls = Line::from(
            Metric::ALL
                .map(|item| {
                    Span::styled(
                        format!(" {} ", item.label()),
                        if item == metric {
                            theme.style(Role::Accent).add_modifier(Modifier::UNDERLINED)
                        } else {
                            theme.style(Role::Muted)
                        },
                    )
                })
                .to_vec(),
        );
        let source = source
            .and_then(|i| self.rows.get(i))
            .map_or("All harnesses", |row| row.name.as_str());
        let suffix = format!("  source {source}  ·  plot {}", plot.label());
        controls.spans.push(Span::styled(
            fit(&suffix, width.saturating_sub(controls.width())),
            theme.style(Role::Muted),
        ));
        lines.push(controls);
        lines.push(Line::default());
        let right_width = (width / 3).clamp(23, 42);
        let left_width = width - 3 - right_width;
        let title = match metric {
            Metric::Tokens => "Daily tokens",
            Metric::Sessions => "Daily sessions",
            Metric::Cost => "Daily known cost",
        };
        let mut left = vec![section_title(title, None, left_width, Role::Accent, theme)];
        left.extend(self.plot().draw(
            &graph,
            plot,
            left_width,
            self.height.saturating_sub(10).clamp(3, 11),
            true,
        ));
        left.push(rule(left_width, theme));
        left.push(text(
            format!(
                "Peak {}  {}",
                self.week.days[peak].label(),
                graph.value(peak)
            ),
            left_width,
            theme,
            Role::Muted,
        ));
        let day = &self.week.days[self.day];
        let mut right = vec![
            section_title("Day inspector", None, right_width, Role::Accent, theme),
            text(
                format!(
                    "{}  {}  {}",
                    if self.day > 0 { "←" } else { " " },
                    day.label(),
                    if self.day < WEEK - 1 { "→" } else { " " }
                ),
                right_width,
                theme,
                Role::Accent,
            ),
            Line::styled(
                graph.value(self.day),
                theme.style(Role::Fg).add_modifier(Modifier::BOLD),
            ),
            text(graph.change(self.day), right_width, theme, Role::Muted),
            rule(right_width, theme),
        ];
        if metric == Metric::Tokens && source == "All harnesses" {
            right.extend(self.week.breakdown(self.day).map(|(name, n, ink)| {
                let value = fmt_number(n as f64);
                let room = right_width.saturating_sub(display_width(&value) + 3);
                Line::from(vec![
                    Span::styled("■ ", ink_style(theme, ink)),
                    Span::styled(pad_end_to(&fit(name, room), room), theme.style(Role::Muted)),
                    Span::raw(format!(" {value}")),
                ])
            }));
        } else {
            right.extend([
                text(
                    format!("Sessions  {}", day.sessions),
                    right_width,
                    theme,
                    Role::Muted,
                ),
                text(
                    format!("All tokens  {}", fmt_tokens(day.tokens as f64)),
                    right_width,
                    theme,
                    Role::Muted,
                ),
                text(
                    format!("Known cost  {}", known_cost(day.cost, false)),
                    right_width,
                    theme,
                    Role::Muted,
                ),
            ]);
        }
        lines.extend(split(left, right, left_width, theme));
        lines
    }

    pub fn harnesses(&self, selected: usize) -> Vec<Line<'static>> {
        let width = self.width;
        let theme = self.theme;
        let mut lines = self.header("Harnesses", Some(self.range));
        let Some(row) = self.rows.get(selected) else {
            lines.push(text(
                "No harness usage in this range · 8 Health for scan status",
                width,
                theme,
                Role::Muted,
            ));
            return lines;
        };
        let left_width = (width - 3) * 9 / 20;
        let right_width = width - 3 - left_width;
        let visible = self.height.saturating_sub(4).max(1);
        let first = selected.saturating_sub(visible - 1);
        let end = self.rows.len().min(first + visible);
        let mut left = vec![section_title(
            "Local harnesses",
            None,
            left_width,
            Role::Accent,
            theme,
        )];
        left.extend(harness_list(
            &self.rows[first..end],
            first,
            selected,
            left_width,
            theme,
        ));
        let art = plot_lines(&emblem_at(selected, self.pattern, 14, 12), None, theme);
        let mut right = vec![section_title(
            "Selected harness",
            None,
            right_width,
            Role::Accent,
            theme,
        )];
        let text_width = right_width - 8;
        let labels = [
            Line::styled(
                fit(&row.name, text_width),
                theme.style(Role::Fg).add_modifier(Modifier::BOLD),
            ),
            text(&row.path, text_width, theme, Role::Muted),
            Line::default(),
        ];
        right.extend(art.into_iter().zip(labels).map(|(mut raster, label)| {
            raster.spans.push(Span::raw(" "));
            raster.spans.extend(label.spans);
            raster
        }));
        right.extend([
            text(
                format!("Tokens  {}", fmt_number(row.tokens as f64)),
                right_width,
                theme,
                Role::Fg,
            ),
            text(
                format!("Sessions  {}", row.sessions),
                right_width,
                theme,
                Role::Fg,
            ),
            text(
                format!("Known cost  {}", known_cost(row.cost, row.partial)),
                right_width,
                theme,
                Role::Fg,
            ),
            rule(right_width, theme),
            section_title(
                "Daily tokens",
                Some("⏎ Graph ↗"),
                right_width,
                Role::Accent,
                theme,
            ),
        ]);
        right.extend(self.plot().draw(
            &self.week.graph(Metric::Tokens, Some(selected)),
            Plot::Trace,
            right_width,
            self.height.saturating_sub(13).clamp(2, 5),
            false,
        ));
        let day = &self.week.days[self.day];
        right.push(text(
            format!(
                "{} · {} tokens",
                day.label(),
                fmt_number(day.harness_tokens[selected] as f64)
            ),
            right_width,
            theme,
            Role::Muted,
        ));
        lines.extend(split(left, right, left_width, theme));
        lines
    }

    pub fn flex_chart(&self) -> Vec<Line<'static>> {
        let mut lines = vec![self.title("Daily tokens", Some("Last 7 days · c copy"))];
        lines.extend(self.plot().draw(
            &self.week.graph(Metric::Tokens, None),
            Plot::Stacked,
            self.width,
            4,
            false,
        ));
        lines.push(legend(self.week, self.day, self.width, self.theme));
        lines
    }
}

use crate::data::{Data, LOCAL_DEVICE, Usage};
use crate::native;
#[cfg(target_os = "macos")]
use crate::status::{self, OutsideClick};
#[cfg(target_os = "macos")]
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Bounds, ClickEvent, ClipboardItem, Context, Div, Entity, FocusHandle, FontWeight,
    KeyDownEvent, Pixels, Render, SharedString, Stateful, Subscription, Window, canvas, div, fill,
    point, prelude::*, px, rgb, size,
};
use std::rc::Rc;
use tokenwhor_app::dashboard::{
    Graph, HarnessRow, Metric, Pattern, Plot, Raster, VIEWS, WEEK, emblem, known_cost, series_inks,
};
use tokenwhor_core::format::{fmt_number, fmt_tokens};
use tokenwhor_core::types::HarnessId;

#[cfg(target_os = "macos")]
const MONOSPACE: &str = "Menlo";
#[cfg(target_os = "windows")]
const MONOSPACE: &str = "Consolas";
#[cfg(target_os = "linux")]
const MONOSPACE: &str = "DejaVu Sans Mono";

const THEMES: [&str; 4] = [
    "champagne-dark",
    "champagne-light",
    "braun-dark",
    "braun-light",
];

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    fg: u32,
    muted: u32,
    surface: u32,
    rule: u32,
    chosen: u32,
    accent: u32,
    inks: [u32; 4],
}

impl Palette {
    fn new(theme: usize) -> Self {
        let [bg, fg, muted, surface, rule, chosen, accent] = match theme {
            1 => [
                0xf6f3ec, 0x1c1a17, 0x6b655c, 0xefebe4, 0xd3d0ca, 0xece3d4, 0x9c5f0e,
            ],
            2 => [
                0x0b0c0b, 0xe8e6df, 0x9a978d, 0x131413, 0x2e2f2d, 0x26160f, 0xff6b35,
            ],
            3 => [
                0xefefeb, 0x161615, 0x63625b, 0xe7e7e3, 0xccccca, 0xeadcd3, 0xbf3f12,
            ],
            _ => [
                0x0a0b0d, 0xedeae4, 0x9a948a, 0x121315, 0x2e2f2f, 0x221d12, 0xe5a93c,
            ],
        };
        Self {
            bg,
            fg,
            muted,
            surface,
            rule,
            chosen,
            accent,
            inks: series_inks(THEMES[theme]),
        }
    }
}

mod settings;
mod setup;
use tokenwhor_app::onboarding::{Preferences, Wizard};
pub struct Dashboard {
    setup: Option<Wizard>,
    saving_setup: Option<&'static str>,
    setup_index: usize,
    inspected_device: Option<String>,
    pub profile: Option<Preferences>,
    usage: Entity<Usage>,
    _subscriptions: Vec<Subscription>,
    #[cfg(target_os = "macos")]
    _outside: Option<(OutsideClick, gpui::Task<()>)>,
    focus: FocusHandle,
    widget: bool,
    all_time: bool,
    view: usize,
    day: usize,
    harness: Option<HarnessId>,
    source: Option<HarnessId>,
    metric: Metric,
    plot: Plot,
    source_open: bool,
    row: usize,
    filter: String,
    editing: bool,
    replace_filter: bool,
    copied: bool,
    theme: usize,
    pattern: Pattern,
    emblems: [Rc<Raster>; 4],
}

impl Dashboard {
    pub fn new(
        usage: Entity<Usage>,
        widget: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        let mut subscriptions = vec![cx.observe_in(&usage, window, |_, _, window, cx| {
            cx.notify();
            window.refresh();
            #[cfg(target_os = "macos")]
            status::request_frame(window);
        })];
        if widget {
            let mut was_active = false;
            subscriptions.push(cx.observe_window_activation(window, move |_, window, _| {
                let active = window.is_window_active();
                if was_active && !active {
                    window.remove_window();
                }
                was_active = active;
            }));
        }
        #[cfg(target_os = "macos")]
        let outside = if widget {
            let (tx, mut rx) = mpsc::unbounded();
            OutsideClick::new(move || {
                let _ = tx.unbounded_send(());
            })
            .map(|monitor| {
                let handle = window.window_handle();
                let task = cx.spawn(async move |_, cx| {
                    if rx.next().await.is_some() {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                });
                (monitor, task)
            })
        } else {
            None
        };
        let saved = std::fs::read_to_string(tokenwhor_store::data_dir().join("theme")).ok();
        let theme = std::env::var("TOKENWHOR_THEME")
            .ok()
            .or(saved)
            .and_then(|id| THEMES.iter().position(|t| *t == id.trim()))
            .unwrap_or_default();
        let pattern = Pattern::startup();
        Self {
            setup: None,
            saving_setup: None,
            setup_index: 0,
            inspected_device: None,
            profile: Preferences::load().ok().flatten(),
            usage,
            focus,
            widget,
            all_time: true,
            theme,
            pattern,
            _subscriptions: subscriptions,
            #[cfg(target_os = "macos")]
            _outside: outside,
            emblems: std::array::from_fn(|i| Rc::new(emblem(i, pattern))),
            view: 0,
            day: WEEK - 1,
            harness: None,
            source: None,
            metric: Metric::Tokens,
            plot: Plot::Stacked,
            source_open: false,
            row: 0,
            filter: String::new(),
            editing: false,
            replace_filter: false,
            copied: false,
        }
    }

    pub fn open(&mut self, id: Option<HarnessId>, cx: &mut Context<Self>) {
        self.navigate(if id.is_some() { 2 } else { 0 });
        self.harness = id;
        cx.notify();
    }

    fn navigate(&mut self, view: usize) {
        if self.view != view {
            self.view = view;
            self.row = 0;
            self.filter.clear();
            self.editing = false;
            self.replace_filter = false;
            self.copied = false;
            self.source_open = false;
        }
    }

    fn palette(&self) -> Palette {
        Palette::new(self.theme)
    }

    fn selected(&self, rows: &[HarnessRow]) -> usize {
        self.harness
            .as_ref()
            .and_then(|id| rows.iter().position(|row| &row.id == id))
            .unwrap_or_default()
    }

    fn source_index(&self, rows: &[HarnessRow]) -> Option<usize> {
        self.source
            .as_ref()
            .and_then(|id| rows.iter().position(|row| &row.id == id))
    }

    fn set_metric(&mut self, metric: Metric) {
        self.metric = metric;
        self.source = None;
        self.source_open = false;
        if metric != Metric::Tokens && self.plot == Plot::Stacked {
            self.plot = Plot::Columns;
        }
    }

    fn button(
        &self,
        id: impl Into<gpui::ElementId>,
        active: bool,
        cx: &Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let color = self.palette();
        self.button_with_hover(id, active, (color.chosen, color.accent), cx, f)
    }

    fn button_with_hover(
        &self,
        id: impl Into<gpui::ElementId>,
        active: bool,
        hover: (u32, u32),
        cx: &Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let color = self.palette();
        div()
            .id(id)
            .cursor_pointer()
            .when(self.profile.is_some() && self.setup.is_some(), |d| {
                d.focusable()
                    .tab_stop(true)
                    .focus(move |s| s.border_1().border_color(rgb(color.accent)))
            })
            .when(active, |d| {
                d.bg(rgb(color.chosen)).text_color(rgb(color.accent))
            })
            .hover(move |d| d.bg(rgb(hover.0)).text_color(rgb(hover.1)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                f(this, window, cx);
                cx.notify();
            }))
    }

    fn control(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        active: bool,
        cx: &Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let color = self.palette();
        self.button(id, active, cx, f)
            .border_1()
            .border_color(rgb(if active { color.accent } else { color.rule }))
            .rounded_sm()
            .px_2()
            .py_1()
            .text_sm()
            .child(label.into())
    }

    fn small(&self, text: impl Into<SharedString>) -> Div {
        div()
            .text_size(px(11.0))
            .text_color(rgb(self.palette().muted))
            .child(text.into())
    }

    fn section(&self, text: &'static str, trail: impl IntoElement) -> Div {
        let color = self.palette();
        split()
            .mb_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.hatch(7.0, 14.0))
                    .child(
                        div()
                            .text_color(rgb(color.fg))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(text),
                    ),
            )
            .child(trail)
    }

    fn hatch(&self, width: f32, height: f32) -> impl IntoElement {
        let pattern = self.pattern;
        let color = self.palette().accent;
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                for x in 0..(width / 2.0).ceil() as usize {
                    for y in 0..(height / 2.0).ceil() as usize {
                        if pattern.threshold(x, y, (3.0, 7.0), true) < 0.48 {
                            paint(
                                bounds,
                                x as f32 * 2.0,
                                y as f32 * 2.0,
                                1.5,
                                1.5,
                                color,
                                window,
                            );
                        }
                    }
                }
            },
        )
        .w(px(width))
        .h(px(height))
        .flex_shrink_0()
    }

    fn brand(&self) -> Div {
        let mark = setup::step_image(18.0);
        div()
            .flex()
            .gap_2()
            .items_center()
            .font_family(MONOSPACE)
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(17.0))
            .child(mark)
            .child("Tokenwhor")
    }

    fn sidebar(&self, storage_status: &str, cx: &Context<Self>) -> Div {
        let color = self.palette();
        div()
            .flex()
            .flex_col()
            .w(px(165.0))
            .flex_shrink_0()
            .px_3()
            .py_4()
            .bg(rgb(color.surface))
            .border_r_1()
            .border_color(rgb(color.rule))
            .child(div().mb_5().px_1().child(self.brand()))
            .children(VIEWS.iter().enumerate().map(|(i, (label, glyph))| {
                self.button(("view", i), self.view == i, cx, move |this, _, _| {
                    this.navigate(i)
                })
                .flex()
                .justify_between()
                .items_center()
                .h(px(33.0))
                .px_2()
                .text_color(rgb(if self.view == i {
                    color.accent
                } else {
                    color.muted
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().w_4().child(*glyph))
                        .child(*label),
                )
                .when(self.view == i, |d| d.child(self.hatch(8.0, 24.0)))
            }))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .mb_2()
                    .child(self.control("theme", "Theme", false, cx, |this, _, _| {
                        this.theme = (this.theme + 1) % THEMES.len();
                        let dir = tokenwhor_store::data_dir();
                        if std::fs::create_dir_all(&dir).is_ok() {
                            let _ = std::fs::write(dir.join("theme"), THEMES[this.theme]);
                        }
                    }))
                    .child(self.control(
                        "pattern",
                        self.pattern.label(),
                        false,
                        cx,
                        |this, _, _| {
                            this.pattern = this.pattern.next();
                            this.emblems =
                                std::array::from_fn(|i| Rc::new(emblem(i, this.pattern)));
                        },
                    )),
            )
            .child(self.small(storage_status.to_owned()))
    }

    fn period_picker(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .gap_1()
            .children(
                [("All time", true), ("Last 7 days", false)].map(|(label, all_time)| {
                    self.control(
                        label,
                        label,
                        self.all_time == all_time,
                        cx,
                        move |this, _, _| {
                            this.all_time = all_time;
                            this.row = 0;
                        },
                    )
                }),
            )
    }

    fn stats(&self, data: &Data) -> Div {
        div().flex().items_end().gap_8().mb_5().children(
            ["Total tokens", "Sessions", "Known cost"]
                .into_iter()
                .zip(&data.totals)
                .enumerate()
                .map(|(i, (label, amount))| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(self.small(label))
                        .child(
                            div()
                                .text_size(px(if i == 0 { 42.0 } else { 24.0 }))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(amount.clone()),
                        )
                }),
        )
    }

    fn chart(&self, data: &Data, graph: Graph, plot: Plot, height: f32, cx: &Context<Self>) -> Div {
        let color = self.palette();
        let pattern = self.pattern;
        let day = self.day;
        let peak = graph.value(graph.peak());
        let image = canvas(
            move |bounds, _, _| {
                graph.raster(
                    ((bounds.size.width / px(3.1)) as usize).max(14),
                    ((bounds.size.height / px(3.1)) as usize).max(8),
                    plot,
                    day,
                    pattern,
                )
            },
            move |bounds, raster, window, _| {
                for y in [0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0] {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.origin.x, bounds.origin.y + bounds.size.height * y),
                            size(bounds.size.width, px(1.0)),
                        ),
                        rgb(color.rule),
                    ));
                }
                paint_raster(bounds, &raster, color, window);
            },
        )
        .w_full()
        .h_full();
        let hit_area = div()
            .absolute()
            .inset_0()
            .flex()
            .children((0..WEEK).map(|index| {
                div()
                    .id(("plot-day", index))
                    .flex_1()
                    .cursor_crosshair()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.day = index;
                        cx.notify();
                    }))
            }));
        let dates = div()
            .flex()
            .border_t_1()
            .border_color(rgb(color.rule))
            .children(data.week.days.iter().enumerate().map(|(index, entry)| {
                self.button(("date", index), day == index, cx, move |this, _, _| {
                    this.day = index
                })
                .flex_1()
                .text_center()
                .font_family(MONOSPACE)
                .text_size(px(10.0))
                .py_1()
                .child(entry.date.format("%d").to_string())
            }));
        div()
            .flex()
            .gap_2()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .pb_6()
                    .child(self.small(peak))
                    .child(self.small("0")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(height))
                            .child(image)
                            .child(hit_area),
                    )
                    .child(dates),
            )
    }

    fn legend(&self, data: &Data, amounts: bool) -> Div {
        let color = self.palette();
        div()
            .flex()
            .flex_wrap()
            .gap_3()
            .my_2()
            .children(data.week.breakdown(self.day).map(|(name, n, ink)| {
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(div().size(px(6.0)).bg(rgb(color.inks[ink])))
                    .child(self.small(if amounts {
                        format!("{name} {}", fmt_number(n as f64))
                    } else {
                        name.to_owned()
                    }))
            }))
    }

    fn emblem(&self, index: usize, size_px: f32) -> impl IntoElement {
        let art = self.emblems[index.min(3)].clone();
        let color = self.palette();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| paint_raster(bounds, &art, color, window),
        )
        .size(px(size_px))
        .flex_shrink_0()
    }

    fn rows(&self, data: &Data, limit: usize, cx: &Context<Self>) -> Div {
        let color = self.palette();
        let current = self.selected(&data.rows);
        div()
            .children(data.rows.iter().take(limit).enumerate().map(|(i, row)| {
                let id = row.id.clone();
                self.button(("harness", i), current == i, cx, move |this, _, _| {
                    this.harness = Some(id.clone())
                })
                .flex()
                .items_center()
                .gap_2()
                .border_t_1()
                .border_color(rgb(color.rule))
                .px_2()
                .py_1()
                .w_full()
                .child(self.emblem(i, if self.widget { 20.0 } else { 28.0 }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(row.name.clone()))
                        .when(!self.widget, |d| {
                            d.child(self.small(format!("{} sessions", row.sessions)))
                        }),
                )
                .child(
                    div()
                        .text_right()
                        .font_family(MONOSPACE)
                        .text_sm()
                        .when(self.widget, |d| d.line_height(px(15.0)))
                        .child(fmt_tokens(row.tokens as f64))
                        .child(self.small(format!("{:.0}%", row.share))),
                )
            }))
            .when(data.rows.is_empty(), |d| {
                d.child(self.small("No harness usage in this range."))
            })
    }

    fn fields(&self, fields: &[(&str, String)]) -> Div {
        let color = self.palette();
        div()
            .flex()
            .flex_col()
            .children(fields.iter().map(|(label, value)| {
                div()
                    .flex()
                    .justify_between()
                    .items_start()
                    .gap_3()
                    .py_1p5()
                    .border_b_1()
                    .border_color(rgb(color.rule))
                    .child(self.small(label.to_string()).flex_shrink_0())
                    .child(
                        div()
                            .text_right()
                            .min_w_0()
                            .font_family(MONOSPACE)
                            .text_size(px(11.0))
                            .child(value.clone()),
                    )
            }))
    }

    fn overview(&self, data: &Data, cx: &Context<Self>) -> Div {
        let color = self.palette();
        let day = &data.week.days[self.day];
        let graph = data.week.graph(Metric::Tokens, None);
        let inspect = self
            .button("overview-graphs", false, cx, |this, _, _| {
                this.set_metric(Metric::Tokens);
                this.plot = Plot::Stacked;
                this.navigate(1);
            })
            .text_color(rgb(color.accent))
            .text_sm()
            .child("Inspect ↗");
        div().child(self.stats(data)).child(
            div()
                .flex()
                .gap_4()
                .border_t_1()
                .border_color(rgb(color.rule))
                .pt_4()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.section("Daily tokens · Last 7 days", inspect))
                        .child(self.chart(data, graph, Plot::Stacked, 137.0, cx))
                        .child(self.legend(data, false))
                        .child(self.small(format!(
                            "{} · {} tokens · {} sessions",
                            day.label(),
                            fmt_tokens(day.tokens as f64),
                            day.sessions
                        ))),
                )
                .child(
                    div()
                        .w(gpui::relative(0.41))
                        .min_w_0()
                        .pl_4()
                        .border_l_1()
                        .border_color(rgb(color.rule))
                        .child(self.section("Top harnesses", div()))
                        .child(self.rows(data, 3, cx))
                        .when_some(data.rows.get(self.selected(&data.rows)), |d, row| {
                            d.child(
                                self.button("inspect-harness", false, cx, |this, _, _| {
                                    this.navigate(2)
                                })
                                .mt_3()
                                .text_sm()
                                .text_color(rgb(color.accent))
                                .child(format!("Inspect {} →", row.name)),
                            )
                        }),
                ),
        )
    }

    fn graphs(&self, data: &Data, cx: &Context<Self>) -> Div {
        let color = self.palette();
        let source = self.source_index(&data.rows);
        let stacked = self.metric == Metric::Tokens && source.is_none();
        let plot = if !stacked && self.plot == Plot::Stacked {
            Plot::Trace
        } else {
            self.plot
        };
        let graph = data.week.graph(self.metric, source);
        let peak = graph.peak();
        let name = source.map_or("All harnesses", |i| data.rows[i].name.as_str());
        let selector = if self.metric == Metric::Tokens {
            self.control(
                "source",
                format!("{name}  ▾"),
                self.source_open,
                cx,
                |this, _, _| this.source_open = !this.source_open,
            )
            .into_any_element()
        } else {
            self.small("All harnesses").into_any_element()
        };
        let controls = split()
            .flex_wrap()
            .child(div().flex().gap_1().children(Metric::ALL.map(|metric| {
                let id = metric.label();
                self.control(id, id, self.metric == metric, cx, move |this, _, _| {
                    this.set_metric(metric)
                })
            })))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(selector)
                    .child(self.control(
                        "plot",
                        format!("{}  ↻", plot.label()),
                        false,
                        cx,
                        move |this, _, _| this.plot = plot.step(1, stacked),
                    )),
            );
        let total = graph.values.iter().sum::<f64>();
        let observed_count = graph.observed.iter().filter(|b| **b).count();
        let subtotal = if observed_count == 0 {
            "—".into()
        } else {
            self.metric.format(total)
        };
        let mean = if observed_count == 0 {
            "—".into()
        } else {
            self.metric.format(total / observed_count as f64)
        };
        let mut view = div().child(controls);
        if self.source_open {
            view = view.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .border_1()
                    .border_color(rgb(color.rule))
                    .p_2()
                    .mt_2()
                    .child(self.control(
                        "all-sources",
                        "All harnesses",
                        source.is_none(),
                        cx,
                        |this, _, _| {
                            this.source = None;
                            this.source_open = false;
                        },
                    ))
                    .children(data.rows.iter().enumerate().map(|(i, row)| {
                        let id = row.id.clone();
                        self.button(
                            ("source-option", i),
                            Some(i) == source,
                            cx,
                            move |this, _, _| {
                                this.source = Some(id.clone());
                                this.source_open = false;
                                if this.plot == Plot::Stacked {
                                    this.plot = Plot::Trace;
                                }
                            },
                        )
                        .px_2()
                        .py_1()
                        .child(row.name.clone())
                    })),
            );
        }
        view.child(
            split()
                .items_end()
                .my_3()
                .child(
                    div()
                        .child(self.small(format!(
                            "{} · {}",
                            data.week.days[self.day].label(),
                            self.metric.label()
                        )))
                        .child(
                            div()
                                .text_size(px(36.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(graph.value(self.day)),
                        )
                        .child(self.small(graph.change(self.day))),
                )
                .child(self.small(format!(
                    "Peak {}  {}",
                    data.week.days[peak].label(),
                    graph.value(peak)
                ))),
        )
        .child(self.chart(data, graph, plot, 175.0, cx))
        .when(plot == Plot::Stacked, |d| d.child(self.legend(data, true)))
        .child(
            split()
                .mt_3()
                .pt_2()
                .border_t_1()
                .border_color(rgb(color.rule))
                .child(self.small(format!(
                    "7-day {}total  {subtotal}",
                    if self.metric == Metric::Cost {
                        "known cost "
                    } else {
                        ""
                    }
                )))
                .child(self.small(format!(
                    "{} mean  {mean}",
                    if self.metric == Metric::Cost {
                        "Recorded-day"
                    } else {
                        "Daily"
                    }
                ))),
        )
    }

    fn harnesses(&self, data: &Data, cx: &Context<Self>) -> Div {
        let color = self.palette();
        let i = self.selected(&data.rows);
        let Some(row) = data.rows.get(i) else {
            return self.small("No harness usage in this range.");
        };
        let id = row.id.clone();
        let inspect = self
            .button("harness-graph", false, cx, move |this, _, _| {
                this.metric = Metric::Tokens;
                this.plot = Plot::Trace;
                this.source = Some(id.clone());
                this.navigate(1);
            })
            .text_color(rgb(color.accent))
            .text_sm()
            .child("Open graph ↗");
        div()
            .flex()
            .gap_4()
            .child(
                div()
                    .w(gpui::relative(0.43))
                    .min_w_0()
                    .child(self.section("Local harnesses", self.small("Tokens / share")))
                    .child(self.rows(data, data.rows.len(), cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl_4()
                    .border_l_1()
                    .border_color(rgb(color.rule))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .mb_3()
                            .child(self.emblem(i, 60.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .child(self.small("Selected harness"))
                                    .child(
                                        div()
                                            .text_xl()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(row.name.clone()),
                                    )
                                    .child(self.small(row.path.clone())),
                            ),
                    )
                    .child(self.fields(&[
                        ("Tokens", fmt_number(row.tokens as f64)),
                        ("Sessions", row.sessions.to_string()),
                        ("Known cost", known_cost(row.cost, row.partial)),
                    ]))
                    .child(
                        div()
                            .mt_4()
                            .child(self.section("Daily tokens · Last 7 days", inspect)),
                    )
                    .child(self.chart(
                        data,
                        data.week.graph(Metric::Tokens, Some(i)),
                        Plot::Trace,
                        78.0,
                        cx,
                    ))
                    .child(div().mt_2().child(self.small(format!(
                        "{} · {} tokens",
                        data.week.days[self.day].label(),
                        fmt_number(data.week.days[self.day].harness_tokens[i] as f64)
                    )))),
            )
    }

    fn details(&self, data: &Data, cx: &Context<Self>) -> Div {
        let color = self.palette();
        let rows = &data.records[self.view - 3];
        let query = self.filter.to_lowercase();
        let filtered = rows
            .iter()
            .filter(|r| r.searchable.contains(&query))
            .collect::<Vec<_>>();
        let count = filtered.len();
        let page_start = self.row.min(count.saturating_sub(1)) / 70 * 70;
        let selected = self.row.min(filtered.len().saturating_sub(1));
        let title = [
            "By provider",
            "By model",
            "Top projects",
            "Recent sessions",
            "Source health",
        ][self.view - 3];
        div()
            .when(self.view == 6, |d| {
                d.child(
                    split()
                        .mb_4()
                        .child(
                            self.button("session-filter", self.editing, cx, |this, window, _| {
                                this.editing = true;
                                window.focus(&this.focus);
                            })
                            .border_1()
                            .border_color(rgb(if self.editing {
                                color.accent
                            } else {
                                color.rule
                            }))
                            .min_w(px(225.0))
                            .px_2()
                            .py_1()
                            .child(if self.filter.is_empty() {
                                "Filter sessions…".to_string()
                            } else if self.editing {
                                format!("{}▏", self.filter)
                            } else {
                                self.filter.clone()
                            }),
                        )
                        .child(self.small(format!("{} of {} recent", filtered.len(), rows.len()))),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(
                        div()
                            .w(gpui::relative(0.45))
                            .min_w_0()
                            .child(self.section(
                                title,
                                self.small(if self.view == 7 { "Status" } else { "Tokens" }),
                            ))
                            .children(filtered.iter().enumerate().skip(page_start).take(70).map(
                                |(i, entry)| {
                                    self.button(
                                        ("record", i),
                                        selected == i,
                                        cx,
                                        move |this, _, _| this.row = i,
                                    )
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .py_2()
                                    .px_2()
                                    .border_t_1()
                                    .border_color(rgb(color.rule))
                                    .child(div().min_w_0().truncate().child(entry.name.clone()))
                                    .child(self.small(entry.value.clone()))
                                },
                            ))
                            .when(filtered.is_empty(), |d| {
                                d.child(self.small("No matching records."))
                            })
                            .when(filtered.len() > 70, |d| {
                                let end = (page_start + 70).min(filtered.len());
                                d.child(
                                    split()
                                        .my_3()
                                        .child(self.control(
                                            "prev-page",
                                            "←",
                                            false,
                                            cx,
                                            move |this, _, _| {
                                                this.row = page_start.saturating_sub(70)
                                            },
                                        ))
                                        .child(self.small(format!(
                                            "{}–{end} of {}",
                                            page_start + 1,
                                            filtered.len()
                                        )))
                                        .child(self.control(
                                            "next-page",
                                            "→",
                                            false,
                                            cx,
                                            move |this, _, _| {
                                                this.row =
                                                    if end < count { end } else { page_start }
                                            },
                                        )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl_4()
                            .border_l_1()
                            .border_color(rgb(color.rule))
                            .child(self.small("Inspector"))
                            .when_some(filtered.get(selected), |d, row| {
                                d.child(
                                    div()
                                        .my_2()
                                        .text_xl()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(row.name.clone()),
                                )
                                .child(self.fields(&row.fields))
                            }),
                    ),
            )
    }

    fn flex_card(&self, data: &Data, cx: &Context<Self>) -> Div {
        let color = self.palette();
        let [tokens, sessions, cost] = &data.totals;
        let range = data.week.label();
        let content =
            format!("{tokens} tokens · {sessions} sessions · {cost} known cost · {range}");
        div()
            .child(
                div()
                    .p_4()
                    .bg(rgb(color.surface))
                    .border_1()
                    .border_color(rgb(color.rule))
                    .max_w(px(600.0))
                    .child(split().mb_4().child(self.brand()).child(self.small(range)))
                    .child(self.stats(data))
                    .child(self.chart(
                        data,
                        data.week.graph(Metric::Tokens, None),
                        Plot::Stacked,
                        90.0,
                        cx,
                    ))
                    .child(self.legend(data, false)),
            )
            .child(div().mt_3().child(self.control(
                "copy",
                if self.copied {
                    "Copied"
                } else {
                    "Copy weekly summary"
                },
                false,
                cx,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                    this.copied = true;
                },
            )))
    }

    fn widget(&self, data: &Data, cx: &Context<Self>) -> Div {
        let today = &data.week.days[WEEK - 1];
        let day = &data.week.days[self.day];
        div()
            .child(
                div()
                    .my_2()
                    .child(self.small("Today"))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(34.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(fmt_tokens(today.tokens as f64)),
                            )
                            .child(self.small("tokens").pb_1()),
                    )
                    .child(self.small(format!(
                        "{} sessions · {} known cost",
                        today.sessions,
                        known_cost(today.cost, false)
                    ))),
            )
            .child(self.section("Last 7 days", self.small(data.totals[0].clone())))
            .child(self.chart(
                data,
                data.week.graph(Metric::Tokens, None),
                Plot::Stacked,
                52.0,
                cx,
            ))
            .child(div().my_2().child(self.small(format!(
                "{} · {} tokens",
                day.label(),
                fmt_tokens(day.tokens as f64)
            ))))
            .child(self.rows(data, 3, cx))
    }

    fn widget_footer(&self, data: Option<&Data>, cx: &Context<Self>) -> Div {
        let color = self.palette();
        div()
            .flex_shrink_0()
            .mx(px(15.0))
            .pb_2()
            .child(
                split()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(color.rule))
                    .when_some(
                        data.and_then(|data| data.rows.get(self.selected(&data.rows))),
                        |d, row| {
                            let id = row.id.clone();
                            d.child(
                                self.button("widget-inspect", false, cx, move |_, _, cx| {
                                    let id = id.clone();
                                    App::defer(cx, move |cx| native::handoff(Some(id), cx));
                                })
                                .text_color(rgb(color.accent))
                                .child(format!("Inspect {} ↗", row.name)),
                            )
                        },
                    )
                    .child(
                        self.button("widget-dashboard", false, cx, |_, _, cx| {
                            App::defer(cx, move |cx| native::handoff(None, cx));
                        })
                        .text_color(rgb(color.accent))
                        .child("Dashboard ↗"),
                    ),
            )
            .child(
                self.button("widget-quit", false, cx, |_, _, cx| native::quit(cx))
                    .mt_2()
                    .text_color(rgb(color.muted))
                    .text_size(px(10.0))
                    .child("Quit Tokenwhor"),
            )
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_setup() {
            self.setup_key(event, window, cx);
            return;
        }
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        if self.widget && key == "escape" {
            window.remove_window();
            return;
        }
        if self.editing {
            let shortcut = if cfg!(target_os = "macos") {
                mods.platform
            } else {
                mods.control
            };
            match key {
                "escape" | "enter" => self.editing = false,
                "a" if shortcut => self.replace_filter = true,
                "v" if shortcut => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.push_filter(&text);
                    }
                }
                "backspace" | "delete" => {
                    if self.replace_filter {
                        self.filter.clear();
                    } else {
                        self.filter.pop();
                    }
                    self.replace_filter = false;
                    self.row = 0;
                }
                _ if !mods.platform && !mods.control => {
                    if let Some(text) = &event.keystroke.key_char {
                        self.push_filter(text);
                    }
                }
                _ => return,
            }
        } else if !(mods.platform || mods.control || mods.alt) {
            match key {
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
                    if !self.widget {
                        self.navigate(key.as_bytes()[0] as usize - b'1' as usize);
                    }
                }
                "left" => self.day = self.day.saturating_sub(1),
                "right" => self.day = (self.day + 1).min(WEEK - 1),
                "m" if self.view == 1 => self.set_metric(self.metric.next()),
                "[" | "]" if self.view == 1 => {
                    self.plot = self.plot.step(
                        if key == "[" { -1 } else { 1 },
                        self.metric == Metric::Tokens && self.source.is_none(),
                    );
                }
                "/" if !self.widget => {
                    self.navigate(6);
                    self.editing = true;
                }
                "r" => self.usage.update(cx, Usage::refresh),
                _ => return,
            }
        } else {
            return;
        }
        cx.notify();
    }

    fn push_filter(&mut self, text: &str) {
        if self.replace_filter {
            self.filter.clear();
            self.replace_filter = false;
        }
        let remaining = 120usize.saturating_sub(self.filter.chars().count());
        self.filter
            .extend(text.chars().filter(|c| !c.is_control()).take(remaining));
        self.row = 0;
    }
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = self.palette();
        if self.in_setup() {
            if self.setup.as_mut().is_some_and(|w| w.poll_scan()) {
                window.request_animation_frame();
            }
            return self
                .setup_view(window.viewport_size().width < px(650.), cx)
                .into_any_element();
        }
        let usage = self.usage.read(cx);
        // Graphs, the shareable weekly card and the compact widget have fixed weekly axes.
        let fixed_week = self.widget || matches!(self.view, 1 | 8);
        let data = usage
            .periods
            .as_ref()
            .map(|p| p.selected(!fixed_week && self.all_time).clone());
        let error = usage.error.clone();
        let storage_status = if let Some(data) = data.as_ref().filter(|d| d.paired) {
            data.sync_status
        } else if usage.live_only {
            "Live scan"
        } else if data.is_some() {
            "Local storage"
        } else {
            "Loading usage…"
        };
        let page = div()
            .id(("page", self.view))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll();
        let refresh = self
            .button("refresh", false, cx, |this, _, cx| {
                this.usage.update(cx, Usage::refresh)
            })
            .text_color(rgb(color.muted))
            .text_size(px(11.0))
            .child("Refresh");
        let header = if self.widget {
            split()
                .pb_2()
                .border_b_1()
                .border_color(rgb(color.rule))
                .child(self.brand())
                .child(
                    self.small(
                        data.as_ref()
                            .map_or(LOCAL_DEVICE, |d| d.location.as_str())
                            .to_owned(),
                    ),
                )
        } else {
            split()
                .flex_wrap()
                .gap_2()
                .pb_3()
                .mb_4()
                .border_b_1()
                .border_color(rgb(color.rule))
                .child(
                    div()
                        .text_size(px(30.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(VIEWS[self.view].0),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .flex_wrap()
                        .when_some(data.as_ref(), |d, data| {
                            if fixed_week {
                                d.child(self.small(data.week.label()))
                            } else {
                                d.child(self.period_picker(cx))
                            }
                        })
                        .when_some(data.as_ref().filter(|d| d.paired), |el, d| {
                            el.child(self.control(
                                "device-scope",
                                d.location.clone(),
                                false,
                                cx,
                                |this, _, cx| {
                                    this.usage.update(cx, |u, cx| {
                                        u.options.device = if u.options.device == "all" {
                                            "this"
                                        } else {
                                            "all"
                                        }
                                        .into();
                                        u.restart(this.profile.as_ref(), cx);
                                    });
                                },
                            ))
                        })
                        .when_some(self.profile.as_ref(), |d, p| {
                            d.when(!p.photo.is_empty(), |d| {
                                d.child(
                                    gpui::img(std::path::PathBuf::from(&p.photo))
                                        .size(px(24.0))
                                        .rounded_full(),
                                )
                            })
                            .child(self.small(p.display_name().to_owned()))
                        })
                        .child(
                            self.control("settings", "Settings", false, cx, |this, _, cx| {
                                this.start_setup(cx)
                            }),
                        )
                        .child(refresh),
                )
        };
        let body = match data.as_deref() {
            Some(data) if self.widget => self.widget(data, cx),
            Some(data) => match self.view {
                0 => self.overview(data, cx),
                1 => self.graphs(data, cx),
                2 => self.harnesses(data, cx),
                8 => self.flex_card(data, cx),
                _ => self.details(data, cx),
            },
            None => div()
                .py_3()
                .when(error.is_none(), |d| d.child(self.small("Loading usage…"))),
        };
        let root = div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::handle_key))
            .size_full()
            .flex()
            .bg(rgb(color.bg))
            .text_color(rgb(color.fg))
            .font_family(".SystemUIFont")
            .text_size(px(13.0));
        root.when(self.widget, |d| d.flex_col())
            .when(!self.widget, |d| d.child(self.sidebar(storage_status, cx)))
            .child(
                page.px(if self.widget { px(15.0) } else { px(24.0) })
                    .py_4()
                    .child(header)
                    .when_some(error, |d, error| {
                        d.child(
                            div()
                                .mb_3()
                                .text_color(rgb(color.accent))
                                .child(error)
                                .child(self.control("retry", "Retry", false, cx, |this, _, cx| {
                                    this.usage.update(cx, Usage::refresh)
                                })),
                        )
                    })
                    .when_some(
                        data.as_ref().and_then(|d| d.warning.clone()),
                        |d, warning| {
                            d.child(div().mb_2().text_color(rgb(color.accent)).child(warning))
                        },
                    )
                    .child(body),
            )
            .when(self.widget, |d| {
                d.child(self.widget_footer(data.as_deref(), cx))
            })
            .into_any_element()
    }
}

fn split() -> Div {
    div().flex().justify_between().items_center().gap_2()
}

fn paint_raster(bounds: Bounds<Pixels>, raster: &Raster, color: Palette, window: &mut Window) {
    let x_step = f32::from(bounds.size.width) / raster.width as f32;
    let y_step = f32::from(bounds.size.height) / raster.height as f32;
    for (x, y, ink) in raster.pixels() {
        paint(
            bounds,
            x as f32 * x_step,
            y as f32 * y_step,
            x_step * 0.9125,
            y_step * 0.9125,
            color.inks[ink],
            window,
        );
    }
}

fn paint(
    bounds: Bounds<Pixels>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    color: u32,
    window: &mut Window,
) {
    window.paint_quad(fill(
        Bounds::new(
            bounds.origin + point(px(x), px(y)),
            size(px(width), px(height)),
        ),
        rgb(color),
    ));
}

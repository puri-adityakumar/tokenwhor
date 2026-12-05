//! Returning-device settings. First launch continues through the shared setup wizard.
use super::*;
use crate::data::RefreshCooldown;
use tokenwhor_app::onboarding::{Action, Page};

fn section_for(page: Page) -> Page {
    match page {
        Page::Agents | Page::Missing => Page::Agents,
        Page::Profile => Page::Profile,
        _ => Page::Settings,
    }
}

impl Dashboard {
    pub(super) fn navigate_settings(&mut self, dest: Option<Page>, cx: &mut Context<Self>) {
        let Some(w) = &mut self.setup else { return };
        if w.editing.is_some() {
            w.message = "Apply or cancel this edit first.".into();
            return;
        }
        let same_section = dest.is_some_and(|p| section_for(p) == section_for(w.page));
        let leaving_storage =
            matches!(w.page, Page::Storage | Page::Review) && dest == Some(Page::Settings);
        if (!same_section || leaving_storage)
            && self.profile.as_ref().is_some_and(|p| w.has_changes(p))
        {
            w.message = "Save or discard your changes before leaving.".into();
            return;
        }
        if let Some(page) = dest {
            if let Err(message) = w.activate(Action::Go(page)) {
                w.message = message;
            }
        } else {
            self.setup = None;
            self.navigate(0);
        }
        self.setup_index = 0;
        self.inspected_device = None;
        cx.notify();
    }

    pub(super) fn settings_layout(&self, w: &Wizard, compact: bool, cx: &Context<Self>) -> Div {
        let c = self.palette();
        let active = section_for(w.page);
        let mut rail = div()
            .flex()
            .flex_shrink_0()
            .gap_1()
            .bg(rgb(c.surface))
            .border_color(rgb(c.rule))
            .when(compact, |d| d.items_center().border_b_1().flex_wrap().p_2())
            .when(!compact, |d| {
                d.flex_col()
                    .w(px(166.))
                    .border_r_1()
                    .p_3()
                    .pt_5()
                    .child(div().mb_5().child(self.brand()))
            });
        for (i, (page, label)) in [
            (Page::Settings, "Connection"),
            (Page::Agents, "Agents"),
            (Page::Profile, "Profile"),
        ]
        .into_iter()
        .enumerate()
        {
            rail = rail.child(
                self.button(
                    ("settings-section", i),
                    active == page,
                    cx,
                    move |this, window, cx| {
                        window.focus(&this.focus);
                        this.navigate_settings(Some(page), cx);
                    },
                )
                .px_3()
                .py_2()
                .rounded_md()
                .child(label),
            );
        }
        rail = rail.child(div().flex_1()).child(
            self.button("settings-overview", false, cx, |this, _, cx| {
                this.navigate_settings(None, cx);
            })
            .rounded_md()
            .px_2()
            .py_2()
            .text_color(rgb(c.muted))
            .child("← Overview"),
        );

        let title = match w.page {
            Page::Storage => "Storage",
            Page::Review => "Review connection",
            Page::Agents => "Agents",
            Page::Missing => "Locate an agent",
            Page::Profile => "Profile",
            _ => "Connection",
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .max_w(px(820.))
            .child(
                div()
                    .text_3xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            );
        if w.page == Page::Settings {
            panel = panel
                .child(self.connection(w, cx))
                .when(!w.message.is_empty(), |d| {
                    d.child(self.small(w.message.clone()))
                });
        } else {
            let detail = if w.page == Page::Agents && w.editing.is_none() {
                format!(
                    "Choose which agents to read on this device. {} selected.",
                    w.prefs.sources.len()
                )
            } else {
                w.detail()
            };
            panel = self.setup_fields(
                w,
                panel.child(div().text_color(rgb(c.muted)).child(detail)),
                cx,
            );
            if w.editing.is_none() && self.profile.as_ref().is_some_and(|p| w.has_changes(p)) {
                let page = section_for(w.page);
                panel = panel.child(self.control(
                    "discard-settings",
                    "Discard changes",
                    false,
                    cx,
                    move |this, _, cx| {
                        this.start_setup(cx);
                        this.navigate_settings(Some(page), cx);
                    },
                ));
            }
        }
        div()
            .size_full()
            .flex()
            .when(compact, |d| d.flex_col())
            .child(rail)
            .child(
                div()
                    .id(("settings-content", w.page as usize))
                    .min_w_0()
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .p(if compact { px(16.) } else { px(27.) })
                    .child(panel),
            )
    }

    fn connection(&self, w: &Wizard, cx: &Context<Self>) -> Div {
        let c = self.palette();
        let usage = self.usage.read(cx);
        let data = usage
            .periods
            .as_ref()
            .map(|periods| periods.selected(self.all_time).as_ref());
        let busy = usage.refreshing();
        let status = if busy {
            "Refreshing usage…"
        } else if usage.error.is_some() {
            "Refresh failed"
        } else {
            data.map_or("Usage unavailable", |d| d.sync_status)
        };
        let paired = w.connected_server().is_some();
        let error = usage
            .error
            .as_ref()
            .or_else(|| data.and_then(|d| d.sync_error.as_ref()));
        let offline =
            tokenwhor_app::load::offline_requested(usage.options.offline) || usage.live_only;
        let mut card = div()
            .flex()
            .flex_col()
            .rounded_lg()
            .overflow_hidden()
            .bg(rgb(c.surface))
            .border_1()
            .border_color(rgb(c.rule))
            .child(
                split()
                    .gap_2()
                    .flex_wrap()
                    .p_4()
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().size(px(8.)).rounded_full().bg(rgb(
                                        if status == "Server synced" {
                                            c.inks[1]
                                        } else {
                                            c.muted
                                        },
                                    )))
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(status),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(MONOSPACE)
                                    .text_xs()
                                    .text_color(rgb(c.muted))
                                    .child(
                                        w.connected_server().unwrap_or("Local SQLite").to_owned(),
                                    ),
                            ),
                    )
                    .when(!busy, |d| {
                        if paired || offline {
                            let label = if offline {
                                "Refresh"
                            } else if error.is_some() {
                                "Retry sync"
                            } else {
                                "Sync now"
                            };
                            d.child(
                                self.button_with_hover(
                                    "settings-sync",
                                    false,
                                    (c.fg, c.bg),
                                    cx,
                                    |this, _, cx| this.usage.update(cx, Usage::refresh),
                                )
                                .rounded_md()
                                .px_3()
                                .py_2()
                                .bg(rgb(c.accent))
                                .text_color(rgb(c.bg))
                                .child(label),
                            )
                        } else {
                            d.child(self.control(
                                "settings-connect",
                                "Connect a server",
                                true,
                                cx,
                                |this, _, cx| {
                                    this.navigate_settings(Some(Page::Storage), cx);
                                    if let Some(w) = &mut this.setup {
                                        let _ = w.activate(Action::Connect);
                                    }
                                },
                            ))
                        }
                    }),
            );
        if paired {
            let metrics = [
                (
                    "Last synced",
                    data.map_or_else(|| "—".into(), |d| d.last_sync.clone()),
                ),
                (
                    "Paired devices",
                    data.map_or_else(|| "—".into(), |d| d.paired_devices.to_string()),
                ),
                (
                    "Pending uploads",
                    data.map_or_else(|| "—".into(), |d| d.pending.clone()),
                ),
            ];
            card = card.child(
                div()
                    .flex()
                    .border_t_1()
                    .border_color(rgb(c.rule))
                    .children(metrics.into_iter().enumerate().map(|(i, (label, value))| {
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .gap_1()
                            .p_3()
                            .when(i > 0, |d| d.border_l_1().border_color(rgb(c.rule)))
                            .child(self.small(label))
                            .child(div().font_family(MONOSPACE).text_sm().child(value))
                    })),
            );
        }
        let cooldown = usage.refresh_cooldown();
        let refresh_card = div()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_lg()
            .bg(rgb(c.surface))
            .border_1()
            .border_color(rgb(c.rule))
            .p_4()
            .child(
                split()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Auto-refresh on reopen"),
                            )
                            .child(self.small(cooldown.description())),
                    )
                    .child(div().flex().flex_wrap().gap_1().children(
                        RefreshCooldown::ALL.into_iter().map(|option| {
                            self.control(
                                option.control_id(),
                                option.label(),
                                cooldown == option,
                                cx,
                                move |this, _, cx| {
                                    let result = this
                                        .usage
                                        .update(cx, |u, cx| u.set_refresh_cooldown(option, cx));
                                    if let Some(w) = &mut this.setup {
                                        w.message = match result {
                                            Ok(()) => String::new(),
                                            Err(e) => {
                                                format!("Could not save refresh setting: {e}")
                                            }
                                        };
                                    }
                                },
                            )
                        }),
                    )),
            );
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(card)
            .when_some(error, |d, e| {
                d.child(div().text_color(rgb(c.accent)).child(e.clone()))
            })
            .child(refresh_card);
        if let Some(data) = data {
            body = body
                .child(
                    div()
                        .mt_3()
                        .child(self.section("Usage by device", self.period_picker(cx))),
                )
                .child(
                    split()
                        .child(self.small("Device"))
                        .child(self.small("Tokens")),
                );
            let total = data
                .devices
                .iter()
                .map(|d| i128::from(d.tokens))
                .sum::<i128>();
            for (i, device) in data.devices.iter().enumerate() {
                let name = if device.local {
                    &w.prefs.device
                } else {
                    &device.name
                };
                let id = device.id.clone();
                let expanded = self.inspected_device.as_ref() == Some(&id);
                let origin = if device.local {
                    LOCAL_DEVICE
                } else if device.revoked {
                    "Revoked device"
                } else {
                    "Remote device"
                };
                let fraction = if total > 0 {
                    device.tokens as f32 / total as f32
                } else {
                    0.
                };
                body = body.child(
                    self.button(("inspect-device", i), expanded, cx, move |this, _, _| {
                        this.inspected_device = if expanded { None } else { Some(id.clone()) };
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(c.rule))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(32.))
                                    .rounded_md()
                                    .bg(rgb(c.surface))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(MONOSPACE)
                                    .text_color(rgb(c.muted))
                                    .child(if device.local { "▣" } else { "›_" }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .child(div().truncate().child(name.clone()))
                                    .child(self.small(origin)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .child(
                                div()
                                    .font_family(MONOSPACE)
                                    .child(fmt_tokens(device.tokens as f64)),
                            )
                            .child(self.small(format!("{} sessions", device.sessions)))
                            .child(div().mt_1().w(px(65.)).h(px(3.)).bg(rgb(c.rule)).child(
                                div().h_full().w(gpui::relative(fraction)).bg(rgb(c.accent)),
                            )),
                    ),
                );
                if expanded {
                    let agents = device
                        .agents
                        .iter()
                        .map(|id| id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let detail = if agents.is_empty() {
                        "No sessions recorded in this period.".into()
                    } else {
                        format!(
                            "{} tokens from {}.",
                            fmt_number(device.tokens as f64),
                            agents
                        )
                    };
                    body = body.child(div().px_2().py_1().child(self.small(detail)));
                }
            }
            if data.devices.len() > 1
                && total > 0
                && let Some(sole) = data.devices.iter().find(|d| i128::from(d.tokens) == total)
            {
                let source = if sole.local { LOCAL_DEVICE } else { &sole.name };
                body = body
                    .child(self.small(format!("All tokens in this period came from {source}.")));
            }
        }
        if paired {
            body = body.child(div().mt_3().flex().child(self.control(
                "manage-storage",
                "Manage connection",
                false,
                cx,
                |this, _, cx| {
                    this.navigate_settings(Some(Page::Storage), cx);
                },
            )));
        }
        body
    }
}

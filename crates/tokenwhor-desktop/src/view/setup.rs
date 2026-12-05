use super::*;
use std::sync::{Arc, OnceLock};
use tokenwhor_app::onboarding::{Action, Field, Page, STEP_PNG};

pub(super) fn step_image(side: f32) -> impl IntoElement {
    static IMAGE: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    gpui::img(
        IMAGE
            .get_or_init(|| {
                Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    STEP_PNG.to_vec(),
                ))
            })
            .clone(),
    )
    .size(px(side))
}
impl Dashboard {
    pub fn in_setup(&self) -> bool {
        self.saving_setup.is_some() || self.setup.is_some()
    }
    pub fn start_setup(&mut self, cx: &mut Context<Self>) {
        let options = &self.usage.read(cx).options;
        match Wizard::new(
            tokenwhor_app::load::offline_requested(options.offline),
            options.no_history,
        ) {
            Ok(w) => {
                self.setup = Some(w);
                self.setup_index = 0;
            }
            Err(e) => self.usage.update(cx, |u, _| u.error = Some(e)),
        }
        cx.notify();
    }
    fn form_rows(&self, w: &Wizard) -> Vec<(String, Action)> {
        let mut rows = w.rows();
        if self.profile.is_some() && matches!(w.page, Page::Profile | Page::Agents) {
            rows.retain(|(_, action)| !matches!(action, Action::Go(Page::Settings)));
            if let Some((label, action)) = rows
                .iter_mut()
                .find(|(_, a)| matches!(a, Action::Go(Page::Review)))
            {
                *label = if w.page == Page::Profile {
                    "Save profile"
                } else {
                    "Save agents"
                }
                .into();
                *action = Action::Finish;
            }
        }
        rows
    }
    fn select_setup(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(w) = &self.setup else { return };
        let Some((_, action)) = self.form_rows(w).get(index).cloned() else {
            return;
        };
        self.run_setup_action(action, index, cx);
    }
    fn run_setup_action(&mut self, action: Action, index: usize, cx: &mut Context<Self>) {
        if matches!(action, Action::Finish | Action::Check) {
            let save = matches!(action, Action::Finish);
            let mut wizard = self.setup.take().unwrap();
            self.saving_setup = Some(if save && self.profile.is_some() {
                "Saving changes…"
            } else if save {
                "Saving setup…"
            } else {
                "Checking server…"
            });
            let task = cx.background_executor().spawn(async move {
                let result = if save {
                    wizard.finish()
                } else {
                    wizard.activate(Action::Check)
                };
                (wizard, result)
            });
            cx.spawn(async move |this, cx| {
                let (mut wizard, result) = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.saving_setup = None;
                    let disconnected = wizard.take_disconnected();
                    match result {
                        Ok(()) if !save => this.setup = Some(wizard),
                        Ok(()) => {
                            this.usage.update(cx, |u, cx| {
                                if disconnected {
                                    u.reset_remote_device();
                                }
                                u.apply_profile(&wizard.prefs, cx);
                            });
                            let returning = this.profile.is_some();
                            this.profile = Some(wizard.prefs.clone());
                            if returning {
                                if wizard.page == Page::Review {
                                    wizard.page = Page::Settings;
                                }
                                if wizard.message.is_empty() {
                                    wizard.message = "Changes saved.".into();
                                }
                                this.setup = Some(wizard);
                                this.setup_index = 0;
                            }
                        }
                        Err(e) => {
                            if disconnected {
                                this.usage.update(cx, |u, cx| {
                                    u.reset_remote_device();
                                    u.restart(this.profile.as_ref(), cx);
                                });
                            }
                            wizard.message = e;
                            this.setup = Some(wizard);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        if self.profile.is_some() && matches!(action, Action::Go(Page::Settings)) {
            self.navigate_settings(Some(Page::Settings), cx);
            return;
        }
        let w = self.setup.as_mut().unwrap();
        let prev = w.page;
        if let Err(e) = w.activate(action) {
            w.message = e;
        }
        self.setup_index = if prev == w.page { index } else { 0 };
    }
    pub(super) fn setup_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.profile.is_some() && self.setup.as_ref().is_some_and(|w| w.editing.is_none()) {
            match event.keystroke.key.as_str() {
                "tab" if event.keystroke.modifiers.shift => window.focus_prev(),
                "tab" => window.focus_next(),
                "escape" => {
                    let page = self.setup.as_ref().unwrap().page;
                    let dest = match page {
                        Page::Missing => Some(Page::Agents),
                        Page::Review => Some(Page::Storage),
                        Page::Settings => None,
                        _ => Some(Page::Settings),
                    };
                    self.navigate_settings(dest, cx);
                }
                _ => return,
            }
            cx.notify();
            return;
        }
        let Some(w) = &mut self.setup else { return };
        let k = &event.keystroke;
        if w.editing.is_some() {
            match k.key.as_str() {
                "enter" => {
                    if let Err(e) = w.accept() {
                        w.message = e;
                    }
                }
                "escape" => {
                    w.back();
                }
                "backspace" | "delete" => {
                    w.input.pop();
                }
                "a" if k.modifiers.platform || k.modifiers.control => w.input.clear(),
                "v" if k.modifiers.platform || k.modifiers.control => {
                    if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        w.paste(&s);
                    }
                }
                _ if !k.modifiers.platform && !k.modifiers.control => {
                    if let Some(s) = &k.key_char {
                        w.input.extend(s.chars().filter(|c| !c.is_control()));
                    }
                }
                _ => {}
            }
        } else {
            let n = w.rows().len();
            match k.key.as_str() {
                "tab" if k.modifiers.shift => self.setup_index = (self.setup_index + n - 1) % n,
                "tab" | "down" => self.setup_index = (self.setup_index + 1) % n,
                "up" => self.setup_index = (self.setup_index + n - 1) % n,
                "enter" | "space" => self.select_setup(self.setup_index, cx),
                "escape" => {
                    if !w.back() && self.profile.is_some() {
                        self.setup = None;
                    }
                    self.setup_index = 0;
                }
                _ => {}
            }
        }
        cx.notify();
    }
    pub(super) fn setup_view(&self, compact: bool, cx: &Context<Self>) -> impl IntoElement {
        let color = self.palette();
        let root = div()
            .id("setup")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::handle_key))
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(color.bg))
            .text_color(rgb(color.fg));
        let Some(w) = &self.setup else {
            return root.child(
                div()
                    .p_6()
                    .child(self.saving_setup.unwrap_or("Loading setup…")),
            );
        };
        if self.profile.is_some() {
            return root.child(self.settings_layout(w, compact, cx));
        }
        let root = root.p_8();
        if w.page == Page::Welcome {
            return root.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_8()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .max_w(px(345.))
                            .child(
                                div()
                                    .text_size(px(56.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(w.title()),
                            )
                            .child(div().text_lg().child(w.detail()))
                            .child(
                                self.button("get-started", true, cx, |this, _, cx| {
                                    this.select_setup(0, cx)
                                })
                                .rounded_md()
                                .px_4()
                                .py_2()
                                .bg(rgb(0xffc16f))
                                .text_color(rgb(0x282014))
                                .child("Get started  →"),
                            ),
                    )
                    .child(
                        div()
                            .size(px(220.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(0x191b16))
                            .rounded_lg()
                            .child(step_image(194.)),
                    ),
            );
        }
        let mut panel =
            div()
                .max_w(px(660.))
                .flex()
                .flex_col()
                .gap_3()
                .child(div().text_color(rgb(color.accent)).text_sm().child(
                    if self.profile.is_some() {
                        "Tokenwhor / Settings"
                    } else {
                        "Tokenwhor / Setup"
                    },
                ))
                .child(
                    div()
                        .text_3xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(w.title()),
                )
                .child(div().text_color(rgb(color.muted)).child(w.detail()));
        panel = self.setup_fields(w, panel, cx);
        root.child(div().w_full().flex().justify_center().child(panel.w_full()))
    }
    pub(super) fn setup_fields(&self, w: &Wizard, mut panel: Div, cx: &Context<Self>) -> Div {
        let color = self.palette();
        if w.page == Page::Profile {
            panel = panel.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .when(w.prefs.photo.is_empty(), |d| {
                        d.child(
                            div()
                                .size(px(40.))
                                .rounded_full()
                                .bg(rgb(color.chosen))
                                .text_color(rgb(color.accent))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(w.prefs.initials()),
                        )
                    })
                    .when(!w.prefs.photo.is_empty(), |d| {
                        d.child(
                            gpui::img(std::path::PathBuf::from(&w.prefs.photo))
                                .size(px(40.))
                                .rounded_full(),
                        )
                    })
                    .child(w.prefs.display_name().to_owned()),
            );
        }
        if w.editing.is_some() {
            panel = panel
                .child(
                    div()
                        .bg(rgb(color.surface))
                        .p_3()
                        .child(format!("{}▏", w.shown_input())),
                )
                .child(self.small("Enter applies · Esc cancels · Cmd/Ctrl-A clears"))
                .child(self.control(
                    "save-field",
                    if self.profile.is_some() && w.page == Page::Profile {
                        "Save profile"
                    } else if self.profile.is_some() {
                        "Apply edit"
                    } else {
                        "Save field"
                    },
                    true,
                    cx,
                    |this, _, cx| {
                        if let Some(w) = &mut this.setup {
                            if let Err(e) = w.accept() {
                                w.message = e;
                            } else if this.profile.is_some() && w.page == Page::Profile {
                                this.run_setup_action(Action::Finish, 0, cx);
                            }
                        }
                    },
                ));
            if matches!(w.editing, Some(Field::Photo | Field::Path(_))) {
                panel =
                    panel.child(self.control("browse", "Browse…", false, cx, |this, _, cx| {
                        let Some((field, files)) = this
                            .setup
                            .as_ref()
                            .and_then(|w| Some((w.editing.clone()?, w.editing_file()?)))
                        else {
                            return;
                        };
                        let pick = cx.prompt_for_paths(gpui::PathPromptOptions {
                            files,
                            directories: !files,
                            multiple: false,
                            prompt: None,
                        });
                        cx.spawn(async move |this, cx| {
                            if let Ok(Ok(Some(paths))) = pick.await
                                && let Some(path) = paths.first()
                            {
                                let _ = this.update(cx, |this, cx| {
                                    if let Some(w) = &mut this.setup
                                        && w.editing.as_ref() == Some(&field)
                                    {
                                        if let Some(path) = path.to_str() {
                                            w.input = path.to_owned();
                                            if let Err(e) = w.accept() {
                                                w.message = e;
                                            }
                                        } else {
                                            w.message = "Choose a path with a Unicode name.".into();
                                        }
                                    }
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    }));
            }
        } else {
            for (i, (label, action)) in self.form_rows(w).into_iter().enumerate() {
                if self.profile.is_some() && matches!(w.page, Page::Profile | Page::Agents) {
                    let hover = if matches!(action, Action::Finish) {
                        (color.fg, color.bg)
                    } else {
                        (color.chosen, color.accent)
                    };
                    let button = self.button_with_hover(
                        ("setting-field", i),
                        false,
                        hover,
                        cx,
                        move |this, window, cx| {
                            window.focus(&this.focus);
                            this.select_setup(i, cx);
                        },
                    );
                    match action {
                        Action::Edit(field) => {
                            let (label, value) = match field {
                                Field::Device => ("Device name", w.prefs.device.as_str()),
                                Field::Username => ("Username", w.prefs.username.as_str()),
                                Field::Photo => ("Profile picture", w.prefs.photo.as_str()),
                                _ => unreachable!("profile edit field"),
                            };
                            panel = panel.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(self.small(label))
                                    .child(
                                        button
                                            .flex()
                                            .justify_between()
                                            .items_center()
                                            .gap_2()
                                            .px_3()
                                            .py_2()
                                            .border_1()
                                            .border_color(rgb(color.rule))
                                            .bg(rgb(color.surface))
                                            .rounded_md()
                                            .child(div().min_w_0().truncate().child(
                                                if value.is_empty() {
                                                    "Choose…".to_owned()
                                                } else {
                                                    value.to_owned()
                                                },
                                            ))
                                            .child(self.small("Edit")),
                                    ),
                            );
                        }
                        Action::Toggle(index) => {
                            let (name, status, on) = w.agent_choice(index);
                            panel = panel.child(
                                button
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .py_2()
                                    .border_b_1()
                                    .border_color(rgb(color.rule))
                                    .child(
                                        div()
                                            .child(name.to_owned())
                                            .child(self.small(status.to_owned())),
                                    )
                                    .child(
                                        div()
                                            .size(px(20.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded_sm()
                                            .border_1()
                                            .border_color(rgb(color.rule))
                                            .when(on, |d| {
                                                d.bg(rgb(color.accent))
                                                    .text_color(rgb(color.bg))
                                                    .child("✓")
                                            }),
                                    ),
                            );
                        }
                        _ => {
                            panel = panel.child(
                                div().flex().child(
                                    button
                                        .rounded_md()
                                        .px_3()
                                        .py_2()
                                        .border_1()
                                        .border_color(rgb(color.rule))
                                        .when(matches!(action, Action::Finish), |d| {
                                            d.bg(rgb(color.accent)).text_color(rgb(color.bg))
                                        })
                                        .child(label),
                                ),
                            );
                        }
                    }
                    continue;
                }
                panel = panel.child(
                    self.button(
                        ("setup-option", i),
                        if self.profile.is_some() {
                            matches!(action, Action::Finish)
                        } else {
                            self.setup_index == i
                        },
                        cx,
                        move |this, window, cx| {
                            window.focus(&this.focus);
                            this.select_setup(i, cx);
                        },
                    )
                    .border_1()
                    .rounded_md()
                    .border_color(rgb(color.rule))
                    .px_3()
                    .py_2()
                    .child(label),
                );
            }
        }
        if w.editing.is_some() && self.profile.is_some() {
            panel = panel.child(self.control(
                "cancel-field",
                "Cancel edit",
                false,
                cx,
                |this, _, _| {
                    if let Some(w) = &mut this.setup {
                        w.back();
                    }
                },
            ));
        }
        panel.when(!w.message.is_empty(), |d| {
            d.child(div().text_color(rgb(color.accent)).child(w.message.clone()))
        })
    }
}

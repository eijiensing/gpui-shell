use std::time::Duration;

use gpui::{AnyElement, Context, KeyDownEvent, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::process::Processes;

use super::super::widgets::{Palette, panel_footer, status_message};
use super::super::widgets::PanelMessage;
use crate::island::Island;

/// How long after a stop request the tray rescans processes, so a process that
/// exits promptly disappears without waiting for the periodic refresh.
const TRAY_REFRESH_DELAY: Duration = Duration::from_millis(350);

impl Island {
    pub(super) fn on_tray_process_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        if keystroke.modifiers.secondary() && keystroke.key == "a" {
            self.tray.process_search.select_all = true;
            cx.notify();
            return;
        }

        match keystroke.key.as_str() {
            "escape" => {
                // Escape cancels an armed stop before it closes the tray.
                if self.tray.process_armed.take().is_some() {
                    self.tray.message = None;
                    cx.notify();
                    return;
                }
                return self.request_close(cx);
            }
            "tab" => {
                self.tray.tab = super::TrayTab::Items;
                self.tray.message = None;
                self.tray.process_armed = None;
                cx.notify();
                return;
            }
            "enter" => return self.stop_selected(keystroke.modifiers.shift, cx),
            // Delete is explicit enough to skip the arming press.
            "delete" => return self.stop_selected_now(keystroke.modifiers.shift, cx),
            "up" => return self.move_process_selection(-1, cx),
            "down" => return self.move_process_selection(1, cx),
            "backspace" => {
                if self.tray.process_search.backspace() {
                    self.refilter_tray_processes(cx);
                }
                return;
            }
            _ => {}
        }

        if control {
            return;
        }
        if let Some(text) = keystroke.key_char.as_deref()
            && !text.is_empty()
            && !text.chars().any(char::is_control)
        {
            self.tray.process_search.insert_text(text);
            self.refilter_tray_processes(cx);
        }
    }

    fn refilter_tray_processes(&mut self, cx: &mut Context<Self>) {
        self.tray.refilter_processes();
        self.tray.message = None;
        cx.notify();
    }

    fn move_process_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.tray.process_search.move_selection(delta);
        self.tray.process_armed = None;
        cx.notify();
    }

    /// Stops the highlighted process.
    ///
    /// The first press only arms the row; a second press sends the signal. This
    /// makes a stray Enter harmless while keeping the common case to two keys.
    /// Shift forces the kill (SIGKILL) instead of the polite stop (SIGTERM).
    fn stop_selected(&mut self, force: bool, cx: &mut Context<Self>) {
        self.stop_selected_with(force, true, cx);
    }

    /// Stops the highlighted process without arming it first, for Delete.
    fn stop_selected_now(&mut self, force: bool, cx: &mut Context<Self>) {
        self.stop_selected_with(force, false, cx);
    }

    fn stop_selected_with(&mut self, force: bool, confirm: bool, cx: &mut Context<Self>) {
        let Some(process) = self.tray.selected_process() else {
            return;
        };
        let (pid, start_time, name) = (process.pid, process.start_time, process.name.clone());

        if confirm && self.tray.process_armed != Some((pid, start_time)) {
            self.tray.process_armed = Some((pid, start_time));
            self.tray.message = None;
            cx.notify();
            return;
        }

        let outcome = if force {
            crate::process::force_stop(pid, start_time)
        } else {
            crate::process::stop(pid, start_time)
        };

        self.tray.process_armed = None;
        match outcome {
            Ok(()) => {
                let signal = if force { "SIGKILL" } else { "SIGTERM" };
                eprintln!("gpui-shell: sent {signal} to {name} ({pid})");
                self.tray.message = Some(PanelMessage {
                    text: format!("Sent {signal} to {name}"),
                    error: false,
                });
            }
            Err(err) => {
                eprintln!("gpui-shell: failed to stop {name} ({pid}): {err}");
                self.tray.message = Some(PanelMessage {
                    text: format!("Couldn't stop {name}: {err}"),
                    error: true,
                });
            }
        }
        cx.notify();
        self.refresh_tray_soon(cx);
    }

    /// Rescans shortly after a signal so a prompt exit disappears from the list
    /// without waiting for the periodic refresh.
    fn refresh_tray_soon(&self, cx: &mut Context<Self>) {
        let generation = self.tray.generation;
        cx.spawn(async move |island, cx| {
            cx.background_executor().timer(TRAY_REFRESH_DELAY).await;
            let processes = cx
                .background_executor()
                .spawn(async { Processes::scan() })
                .await;

            island
                .update(cx, |island, cx| {
                    if island.tray.generation == generation
                        && cx.global::<Settings>().mode == IslandMode::Tray
                    {
                        island.tray.refresh_processes(processes);
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Fallback process list used when an application has no tray item.
    pub(super) fn render_tray_processes(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let input = self.render_search_field(
            "tray-processes-input",
            &self.tray.focus,
            &self.tray.process_search,
            "Search processes…",
            colors,
            cx,
        );

        let body: AnyElement = if self.tray.scanning && self.tray.process_search.results.is_empty()
        {
            status_message("Scanning processes…".to_string(), colors.muted)
        } else if self.tray.process_search.results.is_empty() {
            let message = if self.tray.process_search.query.is_empty() {
                "No running processes".to_string()
            } else {
                "No matching processes".to_string()
            };
            status_message(message, colors.muted)
        } else {
            let rows = self
                .tray
                .process_search
                .results
                .iter()
                .enumerate()
                .map(|(row, &index)| {
                    let Some(process) = self.tray.processes.entry(index) else {
                        return div().into_any_element();
                    };
                    let selected = row == self.tray.process_search.selected;
                    let armed = self.tray.process_armed == Some((process.pid, process.start_time));
                    let name_color = if armed { colors.danger } else { colors.text };

                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .px(px(10.0))
                        .py(px(6.0))
                        .flex_shrink_0()
                        .rounded_md()
                        .when(selected, |row| row.bg(colors.selection))
                        .when(armed, |row| row.border_1().border_color(colors.danger))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .w_full()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(name_color)
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .flex_1()
                                        .min_w_0()
                                        .child(process.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(colors.muted)
                                        .child(process.pid.to_string()),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted)
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(process.command.clone()),
                        )
                        .into_any_element()
                });

            div()
                .id("tray-processes")
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.tray.process_search.scroll)
                .children(rows)
                .into_any_element()
        };

        let hint = if self.tray.process_armed.is_some() {
            "Press enter again to stop · shift+enter to force · esc cancels"
        } else {
            "Enter arms stop · shift+enter force · Del stops now · tab items · esc close"
        };
        let footer = panel_footer(self.tray.message.as_ref(), hint, colors);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .child(input)
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

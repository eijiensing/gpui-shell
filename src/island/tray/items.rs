use gpui::{AnyElement, Context, KeyDownEvent, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::status_notifier;

use super::super::widgets::{Palette, panel_footer, status_message};
use super::super::widgets::PanelMessage;
use super::menu::MenuView;
use crate::island::Island;

impl Island {
    pub(super) fn on_tray_item_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        if keystroke.modifiers.secondary() && keystroke.key == "a" {
            self.tray.item_search.select_all = true;
            cx.notify();
            return;
        }

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "tab" => {
                self.tray.tab = super::TrayTab::Processes;
                self.tray.message = None;
                cx.notify();
                return;
            }
            "enter" => {
                if keystroke.modifiers.shift {
                    return self.secondary_activate_selected(cx);
                }
                return self.activate_selected(cx);
            }
            // Quit the selected application without opening its menu.
            "delete" => return self.quit_selected(cx),
            // Right opens the menu even for items that don't set ItemIsMenu.
            "right" => return self.open_selected_menu(cx),
            "up" => return self.move_item_selection(-1, cx),
            "down" => return self.move_item_selection(1, cx),
            "backspace" => {
                if self.tray.item_search.backspace() {
                    self.refilter_tray_items(cx);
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
            self.tray.item_search.insert_text(text);
            self.refilter_tray_items(cx);
        }
    }

    fn refilter_tray_items(&mut self, cx: &mut Context<Self>) {
        self.tray.refilter_items();
        self.tray.message = None;
        cx.notify();
    }

    fn move_item_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.tray.item_search.move_selection(delta);
        cx.notify();
    }

    /// Activates the selected item, or opens its menu when it asks to be a menu.
    fn activate_selected(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.tray.selected_item() else {
            return;
        };
        let menu_is_primary = item.item_is_menu && item.menu_path.is_some();

        if menu_is_primary {
            self.open_selected_menu(cx);
        } else {
            self.send_item_command(false, cx);
        }
    }

    fn secondary_activate_selected(&mut self, cx: &mut Context<Self>) {
        self.send_item_command(true, cx);
    }

    /// Asks the selected application to quit.
    ///
    /// The item's own menu action is used when it has one, so the application
    /// can save state and prompt; otherwise the process that owns the item's
    /// bus name receives SIGTERM. The item removes itself from the tray once
    /// its bus name loses its owner, so there is nothing to clean up here.
    fn quit_selected(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.tray.selected_item() else {
            return;
        };
        let service = item.service.clone();
        let menu_path = item.menu_path.clone();
        let generation = self.tray.generation;

        self.tray.message = Some(PanelMessage {
            text: "Quitting…".to_string(),
            error: false,
        });
        cx.notify();

        let reply = status_notifier::quit(&service, menu_path.as_deref());
        cx.spawn(async move |island, cx| {
            let result = reply.recv().await;
            island
                .update(cx, |island, cx| {
                    if island.tray.generation != generation {
                        return;
                    }
                    island.tray.message = Some(match result {
                        Ok(Ok(text)) => PanelMessage { text, error: false },
                        Ok(Err(err)) => PanelMessage {
                            text: format!("Couldn't quit: {err}"),
                            error: true,
                        },
                        Err(_) => PanelMessage {
                            text: "quit request was cancelled".to_string(),
                            error: true,
                        },
                    });
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Sends Activate or SecondaryActivate to the selected item.
    fn send_item_command(&mut self, secondary: bool, cx: &mut Context<Self>) {
        let Some(item) = self.tray.selected_item() else {
            return;
        };
        let (service, path, interface) = (
            item.service.clone(),
            item.path.clone(),
            item.interface.clone(),
        );

        let reply = if secondary {
            status_notifier::secondary_activate(&service, &path, &interface)
        } else {
            status_notifier::activate(&service, &path, &interface)
        };
        let action = if secondary {
            "secondary-activate"
        } else {
            "activate"
        };

        self.watch_item_command(reply, action, cx);
    }

    /// Loads the selected item's DBusMenu into a drill-down view.
    fn open_selected_menu(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.tray.selected_item() else {
            return;
        };
        let Some(menu_path) = item.menu_path.clone() else {
            return;
        };
        let (service, key, title) = (item.service.clone(), item.key.clone(), item.title.clone());
        let generation = self.tray.menu_generation.wrapping_add(1);
        self.tray.menu_generation = generation;

        self.tray.menu = Some(MenuView::new(key.clone(), title, generation));
        self.tray.message = None;
        cx.notify();

        let reply = status_notifier::open_menu(&service, &menu_path);
        cx.spawn(async move |island, cx| {
            let result = reply.recv().await;
            island
                .update(cx, |island, cx| {
                    let Some(menu) = &mut island.tray.menu else {
                        return;
                    };
                    if !menu.matches(&key, generation) {
                        return;
                    }
                    menu.finish(match result {
                        Ok(result) => result,
                        Err(_) => Err("menu request was cancelled".to_string()),
                    });
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Reports a failed item command in the tray footer.
    fn watch_item_command<T: Send + 'static>(
        &self,
        reply: async_channel::Receiver<Result<T, String>>,
        action: &'static str,
        cx: &mut Context<Self>,
    ) {
        let generation = self.tray.generation;
        cx.spawn(async move |island, cx| {
            let Ok(result) = reply.recv().await else {
                return;
            };
            if let Err(err) = result {
                island
                    .update(cx, |island, cx| {
                        if island.tray.generation != generation
                            || cx.global::<Settings>().mode != IslandMode::Tray
                        {
                            return;
                        }
                        island.tray.message = Some(PanelMessage {
                            text: format!("Couldn't {action} item: {err}"),
                            error: true,
                        });
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
    }

    /// Registered StatusNotifierItems.
    pub(super) fn render_tray_items(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let input = self.render_search_field(
            "tray-items-input",
            &self.tray.focus,
            &self.tray.item_search,
            "Search status items…",
            colors,
            cx,
        );

        let body: AnyElement = if self.tray.items.is_empty() {
            if let Some(error) = &self.tray.service_error {
                status_message(format!("Tray unavailable: {error}"), colors.danger)
            } else {
                status_message(
                    "No status notifier items registered".to_string(),
                    colors.muted,
                )
            }
        } else if self.tray.item_search.results.is_empty() {
            status_message("No matching status items".to_string(), colors.muted)
        } else {
            let rows = self
                .tray
                .item_search
                .results
                .iter()
                .enumerate()
                .map(|(row, &index)| {
                    let Some(item) = self.tray.items.get(index) else {
                        return div().into_any_element();
                    };
                    let selected = row == self.tray.item_search.selected;
                    let status_color = match item.status {
                        status_notifier::ItemStatus::Passive => colors.muted,
                        status_notifier::ItemStatus::Active => colors.text,
                        status_notifier::ItemStatus::NeedsAttention => colors.danger,
                    };
                    let has_menu = item.menu_path.is_some();
                    let subtitle = item
                        .tooltip
                        .clone()
                        .or_else(|| (!item.category.is_empty()).then(|| item.category.clone()));

                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .px(px(10.0))
                        .py(px(6.0))
                        .flex_shrink_0()
                        .rounded_md()
                        .when(selected, |row| row.bg(colors.selection))
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(status_color),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .w_full()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(status_color)
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .flex_1()
                                                .min_w_0()
                                                .child(item.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(colors.muted)
                                                .child(item.id.clone()),
                                        ),
                                )
                                .children(subtitle.map(|text| {
                                    div()
                                        .w_full()
                                        .text_xs()
                                        .text_color(colors.muted)
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(text)
                                })),
                        )
                        .when(has_menu, |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .text_sm()
                                    .text_color(colors.muted)
                                    .child("›"),
                            )
                        })
                        .into_any_element()
                });

            div()
                .id("tray-items")
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.tray.item_search.scroll)
                .children(rows)
                .into_any_element()
        };

        let hint = match self.tray.selected_item() {
            Some(item) if item.item_is_menu && item.menu_path.is_some() => {
                "Enter menu · Del quit · → opens menu · shift+enter secondary · tab processes · esc close"
            }
            Some(item) if item.menu_path.is_some() => {
                "Enter activate · Del quit · → menu · shift+enter secondary · tab processes · esc close"
            }
            Some(_) => {
                "Enter activate · Del quit · shift+enter secondary · tab processes · esc close"
            }
            None => "tab processes · esc close",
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

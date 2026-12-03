use gpui::{AnyElement, Context, KeyDownEvent, div, prelude::*, px};

use crate::appearance::Appearance;
use crate::status_notifier::{self, MenuEntry};

use super::super::widgets::{Palette, panel_footer, status_message};
use super::super::widgets::PanelMessage;
use crate::island::Island;

/// An item's DBusMenu opened in place.
pub(super) struct MenuView {
    /// Key of the item that owns this menu.
    pub(super) item_key: String,
    title: String,
    entries: Vec<MenuEntry>,
    loading: bool,
    error: Option<String>,
    search: super::super::search::SearchState,
    message: Option<PanelMessage>,
    /// Identifies this menu instance so a late reply cannot populate a newer
    /// menu opened for the same item.
    generation: u64,
}

impl MenuView {
    pub(super) fn new(item_key: String, title: String, generation: u64) -> Self {
        Self {
            item_key,
            title,
            entries: Vec::new(),
            loading: true,
            error: None,
            search: super::super::search::SearchState::new(),
            message: None,
            generation,
        }
    }

    fn selected_entry(&self) -> Option<&MenuEntry> {
        self.search
            .selected_index()
            .and_then(|index| self.entries.get(index))
    }

    fn refilter(&mut self) {
        let query = self.search.query.trim().to_lowercase();
        let results = if query.is_empty() {
            (0..self.entries.len()).collect()
        } else {
            self.entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.label.to_lowercase().contains(&query))
                .map(|(index, _)| index)
                .collect()
        };
        self.search.refilter(results);
    }

    /// Whether a reply still belongs to this menu instance.
    pub(super) fn matches(&self, item_key: &str, generation: u64) -> bool {
        self.item_key == item_key && self.generation == generation
    }

    /// Applies a completed menu load.
    pub(super) fn finish(&mut self, result: Result<Vec<MenuEntry>, String>) {
        self.loading = false;
        match result {
            Ok(entries) => {
                self.entries = entries;
                self.refilter();
            }
            Err(err) => self.error = Some(err),
        }
    }
}

impl Island {
    pub(super) fn on_tray_menu_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        if keystroke.modifiers.secondary() && keystroke.key == "a" {
            if let Some(menu) = self.tray.menu.as_mut() {
                menu.search.select_all = true;
            }
            cx.notify();
            return;
        }

        match keystroke.key.as_str() {
            "escape" | "left" => {
                self.tray.menu = None;
                self.tray.message = None;
                cx.notify();
                return;
            }
            "enter" => return self.invoke_selected_menu(cx),
            "up" | "down" => {
                let delta = if keystroke.key == "up" { -1 } else { 1 };
                if let Some(menu) = self.tray.menu.as_mut() {
                    menu.search.move_selection(delta);
                }
                cx.notify();
                return;
            }
            "backspace" => {
                if let Some(menu) = self.tray.menu.as_mut()
                    && menu.search.backspace()
                {
                    menu.refilter();
                }
                cx.notify();
                return;
            }
            // Leave Tab to GPUI's focus navigation.
            "tab" => return,
            _ => {}
        }

        if control {
            return;
        }
        if let Some(text) = keystroke.key_char.as_deref()
            && !text.is_empty()
            && !text.chars().any(char::is_control)
            && let Some(menu) = self.tray.menu.as_mut()
        {
            menu.search.insert_text(text);
            menu.refilter();
            cx.notify();
        }
    }

    /// Clicks the highlighted DBusMenu entry.
    fn invoke_selected_menu(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.tray.menu.as_ref() else {
            return;
        };
        let Some(entry) = menu.selected_entry() else {
            return;
        };
        if !entry.enabled {
            let text = format!("{} is disabled", entry.label);
            if let Some(menu) = &mut self.tray.menu {
                menu.message = Some(PanelMessage { text, error: false });
            }
            cx.notify();
            return;
        }

        let (id, label) = (entry.id, entry.label.clone());
        let (item_key, menu_generation) = (menu.item_key.clone(), menu.generation);
        let Some(item) = self.tray.items.iter().find(|item| item.key == item_key) else {
            return;
        };
        let Some(menu_path) = item.menu_path.clone() else {
            return;
        };
        let service = item.service.clone();

        let reply = status_notifier::invoke_menu(&service, &menu_path, id);
        cx.spawn(async move |island, cx| {
            let result = reply.recv().await;
            island
                .update(cx, |island, cx| {
                    let Some(menu) = &mut island.tray.menu else {
                        return;
                    };
                    if !menu.matches(&item_key, menu_generation) {
                        return;
                    }
                    menu.message = Some(match result {
                        Ok(Ok(())) => PanelMessage {
                            text: format!("Selected {label}"),
                            error: false,
                        },
                        Ok(Err(err)) => PanelMessage {
                            text: format!("Couldn't select {label}: {err}"),
                            error: true,
                        },
                        Err(_) => PanelMessage {
                            text: "menu request was cancelled".to_string(),
                            error: true,
                        },
                    });
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// An item's DBusMenu, rendered as a drill-down list.
    pub(super) fn render_tray_menu(
        &self,
        progress: f32,
        island: Appearance,
        menu: &MenuView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let placeholder = format!("Search {} menu…", menu.title);
        let input = self.render_search_field(
            "tray-menu-input",
            &self.tray.focus,
            &menu.search,
            &placeholder,
            colors,
            cx,
        );

        let body: AnyElement = if menu.loading {
            status_message("Loading menu…".to_string(), colors.muted)
        } else if let Some(error) = &menu.error {
            status_message(error.clone(), colors.danger)
        } else if menu.search.results.is_empty() {
            let message = if menu.search.query.is_empty() {
                "This menu has no actions"
            } else {
                "No matching menu entries"
            };
            status_message(message.to_string(), colors.muted)
        } else {
            let rows = menu.search.results.iter().enumerate().map(|(row, &index)| {
                let Some(entry) = menu.entries.get(index) else {
                    return div().into_any_element();
                };
                let selected = row == menu.search.selected;

                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .pl(px(10.0 + entry.depth as f32 * 12.0))
                    .pr(px(10.0))
                    .py(px(6.0))
                    .flex_shrink_0()
                    .rounded_md()
                    .when(selected, |row| row.bg(colors.selection))
                    .child(
                        div()
                            .text_sm()
                            .text_color(if entry.enabled {
                                colors.text
                            } else {
                                colors.muted
                            })
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .flex_1()
                            .min_w_0()
                            .child(entry.label.clone()),
                    )
                    .into_any_element()
            });

            div()
                .id("tray-menu")
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&menu.search.scroll)
                .children(rows)
                .into_any_element()
        };

        let hint = if menu.loading {
            "Loading menu…"
        } else {
            "Enter selects · ← back · esc back"
        };
        let footer = panel_footer(menu.message.as_ref(), hint, colors);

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

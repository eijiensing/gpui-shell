use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, div, prelude::*, px};

use crate::appearance::Appearance;
use crate::launcher::Catalog;

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, status_message};

/// Launcher-specific interaction state, owned per window.
pub(super) struct Launcher {
    /// Focus target for the search input.
    pub(super) focus: FocusHandle,
    search: SearchState,
    /// Message shown when launching fails.
    error: Option<String>,
}

impl Launcher {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            search: SearchState::new(),
            error: None,
        }
    }

    /// Clears transient feedback when the overlay closes.
    pub(super) fn reset_transient(&mut self) {
        self.error = None;
    }
}

impl Island {
    /// Resets the launcher for a fresh search. Called on the transient launcher
    /// surface when the launcher mode is requested.
    pub fn prepare_launcher(&mut self, cx: &mut Context<Self>) {
        self.launcher.search.query.clear();
        self.launcher.search.select_all = false;
        self.launcher.search.selected = 0;
        self.launcher.search.scroll = gpui::ScrollHandle::new();
        self.launcher.error = None;
        self.launcher.search.results = cx.global::<Catalog>().search("");
        cx.notify();
    }

    pub(super) fn on_launcher_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        // Select the whole query so the next keystroke replaces it. `secondary`
        // is Ctrl on Linux and Cmd on macOS.
        if keystroke.modifiers.secondary() && keystroke.key == "a" {
            self.launcher.search.select_all = true;
            cx.notify();
            return;
        }

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "enter" => return self.launch_selected(cx),
            "up" => return self.move_launcher_selection(-1, cx),
            "down" => return self.move_launcher_selection(1, cx),
            "backspace" => {
                if self.launcher.search.backspace() {
                    self.refilter_launcher(cx);
                }
                return;
            }
            // Leave Tab to GPUI's focus navigation.
            "tab" => return,
            _ => {}
        }

        // Plain typing only; ignore shortcuts and control characters.
        if control {
            return;
        }
        if let Some(text) = keystroke.key_char.as_deref()
            && !text.is_empty()
            && !text.chars().any(char::is_control)
        {
            self.launcher.search.insert_text(text);
            self.refilter_launcher(cx);
        }
    }

    /// Recomputes the filtered results for the current query and selects the
    /// first match.
    fn refilter_launcher(&mut self, cx: &mut Context<Self>) {
        let results = cx.global::<Catalog>().search(&self.launcher.search.query);
        self.launcher.search.refilter(results);
        cx.notify();
    }

    /// Moves the highlighted row by `delta`, clamped to the result list.
    fn move_launcher_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.launcher.search.move_selection(delta);
        cx.notify();
    }

    /// Launches the highlighted application and closes the launcher.
    fn launch_selected(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.launcher.search.selected_index() else {
            return;
        };

        // Resolve the entry and spawn it while only holding an immutable borrow
        // of the app context, so the launcher can then be closed.
        let outcome = {
            let catalog = cx.global::<Catalog>();
            match catalog.entry(index) {
                Some(entry) => (entry.name.clone(), entry.launch()),
                None => return,
            }
        };

        match outcome.1 {
            Ok(()) => self.request_close(cx),
            Err(err) => {
                eprintln!("gpui-shell: failed to launch {}: {err}", outcome.0);
                self.launcher.error = Some(format!("Couldn't launch {}", outcome.0));
                cx.notify();
            }
        }
    }

    /// The expanded search view.
    pub(super) fn render_launcher(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);
        let has_query = !self.launcher.search.query.is_empty();

        let input = self.render_search_field(
            "launcher-input",
            &self.launcher.focus,
            &self.launcher.search,
            "Search applications…",
            colors,
            cx,
        );

        let catalog = cx.global::<Catalog>();

        let body: AnyElement = if let Some(error) = self.launcher.error.clone() {
            status_message(error, colors.muted)
        } else if self.launcher.search.results.is_empty() {
            let message = if has_query {
                "No matching applications".to_string()
            } else {
                "No applications found".to_string()
            };
            status_message(message, colors.muted)
        } else {
            let rows =
                self.launcher
                    .search
                    .results
                    .iter()
                    .enumerate()
                    .map(|(row, &index)| {
                        let Some(entry) = catalog.entry(index) else {
                            return div().into_any_element();
                        };
                        let selected = row == self.launcher.search.selected;

                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .px(px(10.0))
                            .py(px(6.0))
                            .flex_shrink_0()
                            .rounded_md()
                            .when(selected, |row| row.bg(colors.selection))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(colors.text)
                                    .child(entry.name.clone()),
                            )
                            .children(entry.comment.clone().map(|comment| {
                                div().text_xs().text_color(colors.muted).child(comment)
                            }))
                            .into_any_element()
                    });

            div()
                .id("launcher-results")
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.launcher.search.scroll)
                .children(rows)
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .child(input)
            .child(body)
            .into_any_element()
    }
}

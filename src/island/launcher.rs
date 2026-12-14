use std::ops::Range;

use gpui::{
    AnyElement, Context, FocusHandle, KeyDownEvent, ScrollStrategy, UniformListScrollHandle, div,
    prelude::*, px, uniform_list,
};

use crate::appearance::Appearance;
use crate::launcher::Catalog;

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, status_message};

/// Height of a launcher row. `uniform_list` measures one row and lays out the
/// rest at that height, so every row must occupy the same space.
const ROW_HEIGHT: f32 = 48.0;

/// Launcher-specific interaction state, owned per window.
pub(super) struct Launcher {
    /// Focus target for the search input.
    pub(super) focus: FocusHandle,
    search: SearchState,
    /// Virtualized scroll position for the result list. The list only renders
    /// the rows currently in view, so scrolling and selection go through this
    /// handle instead of [`SearchState::scroll`].
    scroll: UniformListScrollHandle,
    /// Message shown when launching fails.
    error: Option<String>,
}

impl Launcher {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            search: SearchState::new(),
            scroll: UniformListScrollHandle::new(),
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
        self.launcher.scroll = UniformListScrollHandle::new();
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
        self.launcher.scroll = UniformListScrollHandle::new();
        cx.notify();
    }

    /// Rescans installed applications, in case the catalog was built before an
    /// application was installed, then re-applies the current filter.
    fn refresh_catalog(&mut self, cx: &mut Context<Self>) {
        cx.set_global(Catalog::discover());
        self.refilter_launcher(cx);
    }

    /// Moves the highlighted row by `delta`, clamped to the result list.
    fn move_launcher_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.launcher.search.move_selection(delta);
        self.launcher
            .scroll
            .scroll_to_item(self.launcher.search.selected, ScrollStrategy::Nearest);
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

    /// Shown instead of the result list when a query matches nothing: the
    /// catalog may simply be stale, so offer a rescan.
    fn render_no_matches(&self, colors: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .flex_1()
            .w_full()
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted)
                    .child("No matching applications"),
            )
            .child(
                div()
                    .id("launcher-refresh")
                    .cursor_pointer()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .text_sm()
                    .text_color(colors.text)
                    .hover(|style| style.bg(colors.selection))
                    .on_click(cx.listener(|island, _event, _window, cx| {
                        island.refresh_catalog(cx);
                    }))
                    .child("Refresh"),
            )
            .into_any_element()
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

        let body: AnyElement = if let Some(error) = self.launcher.error.clone() {
            status_message(error, colors.muted)
        } else if self.launcher.search.results.is_empty() {
            if has_query {
                self.render_no_matches(colors, cx)
            } else {
                status_message("No applications found".to_string(), colors.muted)
            }
        } else {
            // Only render the rows in (and just around) the viewport. The
            // catalog is small enough to search eagerly, but laying out and
            // shaping every result on every frame is the dominant cost while
            // the launcher expands.
            uniform_list(
                "launcher-results",
                self.launcher.search.results.len(),
                cx.processor(move |island, range: Range<usize>, _window, cx| {
                    let catalog = cx.global::<Catalog>();
                    range
                        .map(|row| {
                            let Some(index) = island.launcher.search.results.get(row) else {
                                return div().h(px(ROW_HEIGHT)).into_any_element();
                            };
                            let Some(entry) = catalog.entry(*index) else {
                                return div().h(px(ROW_HEIGHT)).into_any_element();
                            };
                            let selected = row == island.launcher.search.selected;

                            div()
                                .id(row)
                                .flex()
                                .flex_col()
                                .justify_center()
                                .gap_1()
                                .w_full()
                                .h(px(ROW_HEIGHT))
                                .px(px(10.0))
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
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted)
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(comment)
                                }))
                                .into_any_element()
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .w_full()
            .flex_1()
            .min_h_0()
            .track_scroll(&self.launcher.scroll)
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

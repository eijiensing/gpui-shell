use std::ops::Range;

use gpui::{
    AnyElement, Context, FocusHandle, KeyDownEvent, ScrollStrategy, UniformListScrollHandle, div,
    prelude::*, px, uniform_list,
};

use crate::appearance::Appearance;
use crate::clipboard::{self, ClipEntry};
use crate::launcher::Catalog;

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, panel_footer, status_message};

/// Height of a launcher row. `uniform_list` measures one row and lays out the
/// rest at that height, so every row must occupy the same space.
const ROW_HEIGHT: f32 = 48.0;

/// Which source the launcher is searching.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LauncherTab {
    Apps,
    Clipboard,
}

/// Launcher-specific interaction state, owned per window.
pub(super) struct Launcher {
    /// Focus target for the search input.
    pub(super) focus: FocusHandle,
    tab: LauncherTab,
    search: SearchState,
    /// Virtualized scroll position for the app result list. The list only
    /// renders the rows currently in view, so scrolling and selection go
    /// through this handle instead of [`SearchState::scroll`].
    scroll: UniformListScrollHandle,
    /// Message shown when launching an app or restoring a clipboard entry
    /// fails.
    error: Option<String>,
    clip_entries: Vec<ClipEntry>,
    clip_search: SearchState,
    /// Virtualized scroll position for the clipboard result list.
    clip_scroll: UniformListScrollHandle,
    /// Bumped on every prepare, so a clipboard-list fetch from a superseded
    /// session cannot populate the current one.
    generation: u64,
}

impl Launcher {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            tab: LauncherTab::Apps,
            search: SearchState::new(),
            scroll: UniformListScrollHandle::new(),
            error: None,
            clip_entries: Vec::new(),
            clip_search: SearchState::new(),
            clip_scroll: UniformListScrollHandle::new(),
            generation: 0,
        }
    }

    /// Clears transient feedback when the overlay closes.
    pub(super) fn reset_transient(&mut self) {
        self.error = None;
        self.generation = self.generation.wrapping_add(1);
    }
}

impl Island {
    /// Resets the launcher for a fresh search. Called on the transient launcher
    /// surface when the launcher mode is requested.
    pub fn prepare_launcher(&mut self, cx: &mut Context<Self>) {
        self.launcher.tab = LauncherTab::Apps;
        self.launcher.search.query.clear();
        self.launcher.search.select_all = false;
        self.launcher.search.selected = 0;
        self.launcher.search.scroll = gpui::ScrollHandle::new();
        self.launcher.scroll = UniformListScrollHandle::new();
        self.launcher.error = None;
        self.launcher.search.results = cx.global::<Catalog>().search("");

        self.launcher.clip_search.query.clear();
        self.launcher.clip_search.select_all = false;
        self.launcher.clip_entries = Vec::new();
        self.launcher.clip_search.refilter(Vec::new());
        self.launcher.clip_scroll = UniformListScrollHandle::new();
        self.launcher.generation = self.launcher.generation.wrapping_add(1);
        cx.notify();

        self.refresh_clipboard(cx);
    }

    /// Fetches the clipboard history off the UI thread, so switching to the
    /// clipboard tab is instant rather than spawning `cliphist list` per
    /// keystroke.
    fn refresh_clipboard(&self, cx: &mut Context<Self>) {
        let generation = self.launcher.generation;

        cx.spawn(async move |island, cx| {
            let entries = cx.background_executor().spawn(async { clipboard::list() }).await;

            island
                .update(cx, |island, cx| {
                    if island.launcher.generation != generation {
                        return;
                    }
                    island.launcher.clip_entries = entries;
                    let results =
                        clipboard::search(&island.launcher.clip_entries, &island.launcher.clip_search.query);
                    island.launcher.clip_search.refilter(results);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn on_launcher_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        // Select the whole query so the next keystroke replaces it. `secondary`
        // is Ctrl on Linux and Cmd on macOS.
        if keystroke.modifiers.secondary() && keystroke.key == "a" {
            match self.launcher.tab {
                LauncherTab::Apps => self.launcher.search.select_all = true,
                LauncherTab::Clipboard => self.launcher.clip_search.select_all = true,
            }
            cx.notify();
            return;
        }

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "enter" => return self.activate_launcher_selection(cx),
            "up" => return self.move_launcher_selection(-1, cx),
            "down" => return self.move_launcher_selection(1, cx),
            "backspace" => {
                match self.launcher.tab {
                    LauncherTab::Apps => {
                        if self.launcher.search.backspace() {
                            self.refilter_launcher(cx);
                        }
                    }
                    LauncherTab::Clipboard => {
                        if self.launcher.clip_search.backspace() {
                            self.refilter_clipboard(cx);
                        }
                    }
                }
                return;
            }
            // A second searchable source alongside desktop entries.
            "tab" => {
                self.launcher.tab = match self.launcher.tab {
                    LauncherTab::Apps => LauncherTab::Clipboard,
                    LauncherTab::Clipboard => LauncherTab::Apps,
                };
                self.launcher.error = None;
                cx.notify();
                return;
            }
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
            match self.launcher.tab {
                LauncherTab::Apps => {
                    self.launcher.search.insert_text(text);
                    self.refilter_launcher(cx);
                }
                LauncherTab::Clipboard => {
                    self.launcher.clip_search.insert_text(text);
                    self.refilter_clipboard(cx);
                }
            }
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

    /// Recomputes the filtered clipboard results for the current query and
    /// selects the first match.
    fn refilter_clipboard(&mut self, cx: &mut Context<Self>) {
        let results = clipboard::search(&self.launcher.clip_entries, &self.launcher.clip_search.query);
        self.launcher.clip_search.refilter(results);
        self.launcher.clip_scroll = UniformListScrollHandle::new();
        cx.notify();
    }

    /// Rescans installed applications, in case the catalog was built before an
    /// application was installed, then re-applies the current filter.
    fn refresh_catalog(&mut self, cx: &mut Context<Self>) {
        cx.set_global(Catalog::discover());
        self.refilter_launcher(cx);
    }

    /// Moves the highlighted row by `delta`, clamped to the current tab's
    /// result list.
    fn move_launcher_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        match self.launcher.tab {
            LauncherTab::Apps => {
                self.launcher.search.move_selection(delta);
                self.launcher
                    .scroll
                    .scroll_to_item(self.launcher.search.selected, ScrollStrategy::Nearest);
            }
            LauncherTab::Clipboard => {
                self.launcher.clip_search.move_selection(delta);
                self.launcher
                    .clip_scroll
                    .scroll_to_item(self.launcher.clip_search.selected, ScrollStrategy::Nearest);
            }
        }
        cx.notify();
    }

    /// Activates the highlighted row on the current tab: launches an app, or
    /// restores a clipboard entry to the live clipboard.
    fn activate_launcher_selection(&mut self, cx: &mut Context<Self>) {
        match self.launcher.tab {
            LauncherTab::Apps => self.launch_selected(cx),
            LauncherTab::Clipboard => self.restore_selected_clip(cx),
        }
    }

    /// Restores the highlighted clipboard entry and closes the launcher.
    /// `cliphist decode`/`wl-copy` are spawned off the UI thread, same as the
    /// initial history fetch.
    fn restore_selected_clip(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.launcher.clip_search.selected_index() else {
            return;
        };
        let Some(entry) = self.launcher.clip_entries.get(index).cloned() else {
            return;
        };

        cx.spawn(async move |island, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { entry.copy_to_clipboard() })
                .await;

            island
                .update(cx, |island, cx| match result {
                    Ok(()) => island.request_close(cx),
                    Err(err) => {
                        eprintln!("gpui-shell: failed to restore clipboard entry: {err}");
                        island.launcher.error = Some("Couldn't restore that entry".to_string());
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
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

    /// The expanded search view: a search field shared by both tabs, and
    /// either the app results or the clipboard-history results below it.
    pub(super) fn render_launcher(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);

        let (search, placeholder) = match self.launcher.tab {
            LauncherTab::Apps => (&self.launcher.search, "Search applications…"),
            LauncherTab::Clipboard => (&self.launcher.clip_search, "Search clipboard history…"),
        };
        let input =
            self.render_search_field("launcher-input", &self.launcher.focus, search, placeholder, colors, cx);

        let body = match self.launcher.tab {
            LauncherTab::Apps => self.render_launcher_apps(colors, cx),
            LauncherTab::Clipboard => self.render_launcher_clipboard(colors, cx),
        };

        let hint = "Enter open/restore · tab switch list · esc close";

        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(px(10.0))
            .child(input)
            .child(body)
            .child(panel_footer(None, hint, colors))
            .into_any_element()
    }

    fn render_launcher_apps(&self, colors: Palette, cx: &mut Context<Self>) -> AnyElement {
        let has_query = !self.launcher.search.query.is_empty();

        if let Some(error) = self.launcher.error.clone() {
            return status_message(error, colors.muted);
        }
        if self.launcher.search.results.is_empty() {
            return if has_query {
                self.render_no_matches(colors, cx)
            } else {
                status_message("No applications found".to_string(), colors.muted)
            };
        }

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
    }

    fn render_launcher_clipboard(&self, colors: Palette, cx: &mut Context<Self>) -> AnyElement {
        if let Some(error) = self.launcher.error.clone() {
            return status_message(error, colors.muted);
        }
        if self.launcher.clip_entries.is_empty() {
            return status_message("No clipboard history".to_string(), colors.muted);
        }
        if self.launcher.clip_search.results.is_empty() {
            return status_message("No matching entries".to_string(), colors.muted);
        }

        uniform_list(
            "launcher-clipboard-results",
            self.launcher.clip_search.results.len(),
            cx.processor(move |island, range: Range<usize>, _window, _cx| {
                range
                    .map(|row| {
                        let Some(&index) = island.launcher.clip_search.results.get(row) else {
                            return div().h(px(ROW_HEIGHT)).into_any_element();
                        };
                        let Some(entry) = island.launcher.clip_entries.get(index) else {
                            return div().h(px(ROW_HEIGHT)).into_any_element();
                        };
                        let selected = row == island.launcher.clip_search.selected;

                        div()
                            .id(row)
                            .flex()
                            .items_center()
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
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(entry.preview.clone()),
                            )
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .w_full()
        .flex_1()
        .min_h_0()
        .track_scroll(&self.launcher.clip_scroll)
        .into_any_element()
    }
}

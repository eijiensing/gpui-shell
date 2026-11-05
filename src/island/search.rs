use gpui::ScrollHandle;

/// Shared query/filter state for the overlay panels.
///
/// The panels differ in what they search (applications, status items,
/// processes, notifications, menu entries), but the interaction model is the
/// same: a single-line query, an all-or-nothing selection, filtered index
/// results, and a highlighted row kept in view.
pub(super) struct SearchState {
    /// What the user has typed.
    pub query: String,
    /// Whether Ctrl/Cmd+A has selected the whole query. The fields have no
    /// movable caret, so selection is all-or-nothing.
    pub select_all: bool,
    /// Indices matching `query`, in display order.
    pub results: Vec<usize>,
    /// Index into `results` of the highlighted row.
    pub selected: usize,
    /// Keeps the selected row in view.
    pub scroll: ScrollHandle,
}

impl SearchState {
    pub(super) fn new() -> Self {
        Self {
            query: String::new(),
            select_all: false,
            results: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
        }
    }

    /// Replaces the filtered results and selects the first match.
    pub(super) fn refilter(&mut self, results: Vec<usize>) {
        self.results = results;
        self.selected = 0;
        self.scroll = ScrollHandle::new();
    }

    /// Moves the highlighted row by `delta`, clamped to the result list.
    pub(super) fn move_selection(&mut self, delta: isize) {
        let len = self.results.len();
        if len == 0 {
            return;
        }

        let current = self.selected.min(len - 1) as isize;
        let next = (current + delta).clamp(0, len as isize - 1) as usize;
        self.selected = next;
        self.scroll.scroll_to_item(next);
    }

    /// Index into the panel's item list for the highlighted row.
    pub(super) fn selected_index(&self) -> Option<usize> {
        self.results.get(self.selected).copied()
    }

    /// Clears the query or removes its last character.
    ///
    /// Returns whether the query changed, so the caller knows to refilter.
    pub(super) fn backspace(&mut self) -> bool {
        if self.select_all {
            self.select_all = false;
            self.query.clear();
            true
        } else {
            self.query.pop().is_some()
        }
    }

    /// Appends typed text, replacing a select-all selection first.
    pub(super) fn insert_text(&mut self, text: &str) {
        if self.select_all {
            self.select_all = false;
            self.query.clear();
        }
        self.query.push_str(text);
    }
}

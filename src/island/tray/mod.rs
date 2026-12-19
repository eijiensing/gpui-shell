mod items;
mod menu;
mod processes;

use std::time::Duration;

use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::process::Processes;
use crate::status_notifier::{self, Item};

use super::Island;
use super::search::SearchState;
use super::widgets::PanelMessage;
use menu::MenuView;

/// Which list the tray is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TrayTab {
    /// StatusNotifierItems registered on the session bus.
    Items,
    /// Fallback list of the current user's processes.
    Processes,
}

/// System-tray-specific interaction state, owned per window.
pub(super) struct Tray {
    /// Focus target shared by the item, menu, and process search fields.
    pub(super) focus: FocusHandle,
    /// Which list is showing when no menu is open.
    tab: TrayTab,
    /// One-line feedback shown under the current list.
    message: Option<PanelMessage>,
    /// Error reported by the D-Bus side, if any.
    service_error: Option<String>,

    /// Registered StatusNotifierItems.
    items: Vec<Item>,
    item_search: SearchState,

    /// Drill-down into an item's DBusMenu.
    menu: Option<MenuView>,

    /// Fallback process list.
    processes: Processes,
    process_search: SearchState,
    /// Whether the background `/proc` scan is still running.
    scanning: bool,
    /// PID and start time that have been armed by one Enter press and will be
    /// stopped by the next one. The start time keeps a recycled PID from
    /// inheriting the armed state.
    process_armed: Option<(u32, u64)>,

    /// Bumped when the tray is re-prepared or closed, so replies from an older
    /// session cannot update the current one.
    generation: u64,
    /// Bumped whenever a menu is opened, so a late menu reply cannot populate a
    /// newer menu.
    menu_generation: u64,
}

impl Tray {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            tab: TrayTab::Items,
            message: None,
            service_error: None,
            items: Vec::new(),
            item_search: SearchState::new(),
            menu: None,
            processes: Processes::default(),
            process_search: SearchState::new(),
            scanning: false,
            process_armed: None,
            generation: 0,
            menu_generation: 0,
        }
    }

    /// Clears per-session state when the overlay closes and invalidates any
    /// async replies still in flight.
    pub(super) fn reset_transient(&mut self) {
        self.message = None;
        self.menu = None;
        self.process_armed = None;
        self.generation = self.generation.wrapping_add(1);
        self.menu_generation = self.menu_generation.wrapping_add(1);
    }

    /// Number of registered StatusNotifierItems, shown on the overview hub's
    /// tray card.
    pub(super) fn item_count(&self) -> usize {
        self.items.len()
    }

    fn selected_item(&self) -> Option<&Item> {
        self.item_search
            .selected_index()
            .and_then(|index| self.items.get(index))
    }

    fn selected_process(&self) -> Option<&crate::process::Process> {
        self.process_search
            .selected_index()
            .and_then(|index| self.processes.entry(index))
    }

    /// Replaces the status-item list while keeping the highlighted item stable.
    fn refresh_items(&mut self, snapshot: status_notifier::Snapshot) {
        let selected_key = self.selected_item().map(|item| item.key.clone());
        let selected_row = self.item_search.selected;

        self.items = snapshot.items;
        self.service_error = snapshot.error;
        let results = self.filter_items(&self.item_search.query);
        self.item_search.results = results;
        self.item_search.selected = selected_key
            .and_then(|key| {
                self.item_search
                    .results
                    .iter()
                    .position(|&index| self.items.get(index).is_some_and(|item| item.key == key))
            })
            .unwrap_or(selected_row);
        if self.item_search.selected >= self.item_search.results.len() {
            self.item_search.selected = self.item_search.results.len().saturating_sub(1);
        }

        // The item backing an open menu may have exited.
        if let Some(menu) = &self.menu
            && !self.items.iter().any(|item| item.key == menu.item_key)
        {
            self.menu = None;
            self.message = Some(PanelMessage {
                text: "The status item disappeared".to_string(),
                error: true,
            });
        }
    }

    fn filter_items(&self, query: &str) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return (0..self.items.len()).collect();
        }

        let mut prefix = Vec::new();
        let mut substring = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let title = item.title.to_lowercase();
            let id = item.id.to_lowercase();

            if title.starts_with(&query) || id.starts_with(&query) {
                prefix.push(index);
            } else if title.contains(&query)
                || id.contains(&query)
                || item.category.to_lowercase().contains(&query)
                || item
                    .tooltip
                    .as_deref()
                    .is_some_and(|tooltip| tooltip.to_lowercase().contains(&query))
            {
                substring.push(index);
            }
        }

        prefix.extend(substring);
        prefix
    }

    fn refilter_items(&mut self) {
        let results = self.filter_items(&self.item_search.query);
        self.item_search.refilter(results);
    }

    /// Replaces the process list while keeping the highlighted process stable.
    fn refresh_processes(&mut self, processes: Processes) {
        self.scanning = false;
        let selected = self
            .selected_process()
            .map(|process| (process.pid, process.start_time));
        let selected_row = self.process_search.selected;
        let armed = self.process_armed;

        self.processes = processes;
        let results = self.processes.search(&self.process_search.query);
        self.process_search.results = results;
        // Follow the process if it is still there; otherwise keep the row where
        // it was, so stopping an item doesn't jump the selection to the top.
        self.process_search.selected = selected
            .and_then(|(pid, start_time)| {
                self.process_search.results.iter().position(|&index| {
                    self.processes.entry(index).is_some_and(|process| {
                        process.pid == pid && process.start_time == start_time
                    })
                })
            })
            .unwrap_or(selected_row);
        if self.process_search.selected >= self.process_search.results.len() {
            self.process_search.selected = self.process_search.results.len().saturating_sub(1);
        }

        // A process that has exited is no longer armed.
        if armed.is_some_and(|(pid, start_time)| !self.processes.contains(pid, start_time)) {
            self.process_armed = None;
        }
    }

    fn refilter_processes(&mut self) {
        let results = self.processes.search(&self.process_search.query);
        self.process_search.refilter(results);
        self.process_armed = None;
    }
}

impl Island {
    /// Resets the tray for a fresh look at the session bus. Called on the
    /// transient overlay surface when the tray mode is requested.
    pub fn prepare_tray(&mut self, cx: &mut Context<Self>) {
        status_notifier::start();

        self.tray.tab = TrayTab::Items;
        self.tray.message = None;
        self.tray.menu = None;
        self.tray.service_error = None;
        self.tray.generation = self.tray.generation.wrapping_add(1);
        self.tray.menu_generation = self.tray.menu_generation.wrapping_add(1);

        self.tray.item_search.query.clear();
        self.tray.item_search.select_all = false;
        self.tray.item_search.selected = 0;
        self.tray.item_search.scroll = gpui::ScrollHandle::new();

        self.tray.process_search.query.clear();
        self.tray.process_search.select_all = false;
        self.tray.process_search.selected = 0;
        self.tray.process_search.scroll = gpui::ScrollHandle::new();
        self.tray.process_armed = None;
        self.tray.processes = Processes::default();
        self.tray.process_search.results = self.tray.processes.search("");
        self.tray.scanning = true;

        let snapshot = status_notifier::snapshot();
        self.tray.refresh_items(snapshot);
        cx.notify();

        // Reading /proc can be slow on a busy machine, so fill the fallback
        // list off the UI thread. The item list is already visible.
        let generation = self.tray.generation;
        cx.spawn(async move |island, cx| {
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

    pub(super) fn on_tray_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.tray.menu.is_some() {
            self.on_tray_menu_key_down(event, cx);
            return;
        }

        match self.tray.tab {
            TrayTab::Items => self.on_tray_item_key_down(event, cx),
            TrayTab::Processes => self.on_tray_process_key_down(event, cx),
        }
    }

    /// The expanded tray view.
    pub(super) fn render_tray(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(menu) = &self.tray.menu {
            return self.render_tray_menu(progress, island, menu, cx);
        }

        match self.tray.tab {
            TrayTab::Items => self.render_tray_items(progress, island, cx),
            TrayTab::Processes => self.render_tray_processes(progress, island, cx),
        }
    }

    /// Keeps status items and the process fallback fresh while the overlay
    /// surface exists.
    pub(super) fn start_tray_refresh(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |island, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;

                // The window is reused for the launcher, so only refresh while
                // the tray is actually showing. A failed read means it was
                // removed.
                let Ok(tray_active) = island.read_with(cx, |_island, cx| {
                    cx.global::<Settings>().mode == IslandMode::Tray
                }) else {
                    break;
                };
                if !tray_active {
                    continue;
                }

                let Ok(tab) = island.read_with(cx, |island, _cx| island.tray.tab) else {
                    break;
                };
                let processes = if tab == TrayTab::Processes {
                    Some(
                        cx.background_executor()
                            .spawn(async { Processes::scan() })
                            .await,
                    )
                } else {
                    None
                };
                let snapshot = status_notifier::snapshot();

                if island
                    .update(cx, |island, cx| {
                        island.tray.refresh_items(snapshot);
                        if let Some(processes) = processes {
                            island.tray.refresh_processes(processes);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
}

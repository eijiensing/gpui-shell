use chrono::{DateTime, Local};
use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, ScrollHandle, div, prelude::*, px};

use crate::appearance::{Appearance, IslandMode, Settings};
use crate::notifications::{self, Notification, Urgency};

use super::Island;
use super::search::SearchState;
use super::widgets::{Palette, panel_footer, status_message};

/// Notification-center interaction state, owned per overlay window.
pub(super) struct NotificationPanel {
    /// Focus target for the filter input and key handling.
    pub(super) focus: FocusHandle,
    /// Notifications currently stored by the D-Bus server, newest first.
    list: Vec<Notification>,
    search: SearchState,
    /// Error reported by the D-Bus side, if any.
    error: Option<String>,
    /// Change feed from the notification server, present on the overlay only.
    subscription: Option<notifications::Subscription>,
}

impl NotificationPanel {
    pub(super) fn new(focus: FocusHandle, subscribe: bool) -> Self {
        Self {
            focus,
            list: Vec::new(),
            search: SearchState::new(),
            error: None,
            subscription: subscribe.then(notifications::subscribe),
        }
    }

    /// Number of stored notifications, shown on the overview hub's
    /// notifications card.
    pub(super) fn count(&self) -> usize {
        self.list.len()
    }

    fn selected_notification(&self) -> Option<&Notification> {
        self.search
            .selected_index()
            .and_then(|index| self.list.get(index))
    }

    fn filter(&self, query: &str) -> Vec<usize> {
        filter_notifications(&self.list, query)
    }

    /// Replaces the list while keeping the highlighted notification stable.
    fn apply(&mut self, snapshot: notifications::Snapshot) {
        let selected_id = self
            .selected_notification()
            .map(|notification| notification.id);
        let selected_row = self.search.selected;

        self.list = snapshot.notifications;
        self.error = snapshot.error;
        self.search.results = self.filter(&self.search.query);
        self.search.selected = selected_id
            .and_then(|id| {
                self.search.results.iter().position(|&index| {
                    self.list
                        .get(index)
                        .is_some_and(|notification| notification.id == id)
                })
            })
            .unwrap_or(selected_row);
        if self.search.selected >= self.search.results.len() {
            self.search.selected = self.search.results.len().saturating_sub(1);
        }
    }

    fn refilter(&mut self) {
        let results = self.filter(&self.search.query);
        self.search.refilter(results);
    }

    /// Removes a notification locally so dismissal feels immediate. The D-Bus
    /// side also broadcasts the change and the next snapshot confirms it.
    fn remove(&mut self, id: u32) {
        self.list.retain(|notification| notification.id != id);
        let selected_row = self.search.selected;
        let results = self.filter(&self.search.query);
        self.search.results = results;
        self.search.selected = selected_row.min(self.search.results.len().saturating_sub(1));
    }

    fn clear(&mut self) {
        self.list.clear();
        self.search.results.clear();
        self.search.selected = 0;
        self.search.scroll = ScrollHandle::new();
    }
}

/// Indices of notifications matching `query`, case-insensitively.
pub(super) fn filter_notifications(list: &[Notification], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..list.len()).collect();
    }

    list.iter()
        .enumerate()
        .filter(|(_, notification)| {
            notification.app_name.to_lowercase().contains(&query)
                || notification.summary.to_lowercase().contains(&query)
                || notification.body.to_lowercase().contains(&query)
        })
        .map(|(index, _)| index)
        .collect()
}

impl Island {
    /// Resets the notification center for a fresh look at the stored
    /// notifications. Called on the transient overlay surface.
    pub fn prepare_notifications(&mut self, cx: &mut Context<Self>) {
        notifications::start();

        self.notifications.search.query.clear();
        self.notifications.search.select_all = false;
        self.notifications.search.selected = 0;
        self.notifications.search.scroll = ScrollHandle::new();
        self.notifications.apply(notifications::snapshot());
        cx.notify();
    }

    /// Keeps the notification panel live while the overlay surface exists.
    ///
    /// Compact-island toasts are driven globally in `server`, so this listener
    /// only refreshes the open panel.
    pub(super) fn start_notification_updates(&self, cx: &mut Context<Self>) {
        let Some(subscription) = &self.notifications.subscription else {
            return;
        };
        let updates = subscription.receiver().clone();

        cx.spawn(async move |island, cx| {
            while updates.recv().await.is_ok() {
                let active = island.read_with(cx, |_island, cx| {
                    cx.global::<Settings>().mode == IslandMode::Notifications
                });
                let Ok(active) = active else {
                    break;
                };
                if !active {
                    continue;
                }

                let snapshot = notifications::snapshot();
                if island
                    .update(cx, |island, cx| {
                        island.notifications.apply(snapshot);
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

    pub(super) fn on_notifications_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let control =
            keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform;

        if keystroke.modifiers.secondary() && keystroke.key == "a" {
            self.notifications.search.select_all = true;
            cx.notify();
            return;
        }

        // Ctrl/Cmd+D clears the whole center, matching the footer hint.
        if keystroke.modifiers.secondary() && keystroke.key == "d" {
            return self.dismiss_all_notifications(cx);
        }

        match keystroke.key.as_str() {
            "escape" => return self.request_close(cx),
            "enter" | "delete" => return self.dismiss_selected_notification(cx),
            "up" => return self.move_notification_selection(-1, cx),
            "down" => return self.move_notification_selection(1, cx),
            "backspace" => {
                if self.notifications.search.backspace() {
                    self.refilter_notifications(cx);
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
            self.notifications.search.insert_text(text);
            self.refilter_notifications(cx);
        }
    }

    fn refilter_notifications(&mut self, cx: &mut Context<Self>) {
        self.notifications.refilter();
        cx.notify();
    }

    fn move_notification_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.notifications.search.move_selection(delta);
        cx.notify();
    }

    /// Dismisses the highlighted notification and removes it immediately.
    fn dismiss_selected_notification(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self
            .notifications
            .selected_notification()
            .map(|notification| notification.id)
        else {
            return;
        };

        notifications::dismiss(id);
        self.notifications.remove(id);
        cx.notify();
    }

    /// Dismisses every notification in one go.
    fn dismiss_all_notifications(&mut self, cx: &mut Context<Self>) {
        if self.notifications.list.is_empty() {
            return;
        }

        notifications::dismiss_all();
        self.notifications.clear();
        cx.notify();
    }

    /// The notification center: one card per stored notification.
    pub(super) fn render_notifications(
        &self,
        progress: f32,
        island: Appearance,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Palette::new(progress, island);

        let input = self.render_search_field(
            "notifications-input",
            &self.notifications.focus,
            &self.notifications.search,
            "Filter notifications…",
            colors,
            cx,
        );

        let body: AnyElement = if self.notifications.list.is_empty() {
            if let Some(error) = &self.notifications.error {
                status_message(format!("Notifications unavailable: {error}"), colors.danger)
            } else {
                status_message("No notifications".to_string(), colors.muted)
            }
        } else if self.notifications.search.results.is_empty() {
            status_message("No matching notifications".to_string(), colors.muted)
        } else {
            let now = Local::now();
            let rows = self
                .notifications
                .search
                .results
                .iter()
                .enumerate()
                .map(|(row, &index)| {
                    let Some(notification) = self.notifications.list.get(index) else {
                        return div().into_any_element();
                    };
                    let selected = row == self.notifications.search.selected;
                    let urgency_color = match notification.urgency {
                        Urgency::Low => colors.muted,
                        Urgency::Normal => colors.text,
                        Urgency::Critical => colors.danger,
                    };

                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .w_full()
                        .px(px(10.0))
                        .py(px(8.0))
                        .flex_shrink_0()
                        .rounded_md()
                        .when(selected, |row| row.bg(colors.selection))
                        .when(notification.urgency == Urgency::Critical, |row| {
                            row.border_1().border_color(colors.danger)
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .mt(px(4.0))
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(urgency_color),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .flex_1()
                                .min_w_0()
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
                                                .text_xs()
                                                .text_color(colors.muted)
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .flex_1()
                                                .min_w_0()
                                                .child(notification.app_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(colors.muted)
                                                .child(relative_time(now, notification.received)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(colors.text)
                                        .child(notification.summary.clone()),
                                )
                                .children((!notification.body.is_empty()).then(|| {
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted)
                                        .child(notification.body.clone())
                                })),
                        )
                        .into_any_element()
                });

            div()
                .id("notifications")
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.notifications.search.scroll)
                .children(rows)
                .into_any_element()
        };

        let hint = "Type to filter · Enter dismiss · ctrl+d dismiss all · esc close";
        let footer = panel_footer(None, hint, colors);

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

/// Compact age label shown on a notification card.
pub(super) fn relative_time(now: DateTime<Local>, received: DateTime<Local>) -> String {
    let seconds = now.signed_duration_since(received).num_seconds().max(0);
    match seconds {
        0..=59 => "now".to_string(),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86399 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

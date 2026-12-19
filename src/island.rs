use std::time::{Duration, Instant};

use chrono::Local;
use gpui::{AnyElement, Context, DisplayId, Render, Window, div, prelude::*, px};

use crate::animation::Animation;
use crate::appearance::{IslandMode, NORMAL_TEXT_SIZE, Settings, TEXT_FONT_FAMILY};
use crate::audio;
use crate::brightness::{self, Brightness};

mod bluetooth;
mod launcher;
mod mixer;
mod normal;
mod notifications;
mod overview;
mod power;
mod search;
mod settings;
#[cfg(test)]
mod tests;
mod theme_picker;
mod tray;
mod widgets;
mod wifi;

use normal::NormalIndicator;
use widgets::{display_matches_output, overlay_progress};

/// How long the volume or brightness indicator stays on screen after the last
/// change before the island shows the clock again.
const INDICATOR_HOLD: Duration = Duration::from_millis(2000);

/// Fraction of the travel between the normal and expanded sizes at which the
/// launcher content is considered hidden (below) or shown (above). Deriving
/// visibility from the animated size keeps the content switch tied to the
/// resize animation rather than to a separate timer.
const REVEAL_EDGE: f32 = 0.35;

pub struct Island {
    /// What this surface is for.
    role: IslandRole,
    /// Display this surface was opened for, if any.
    ///
    /// Kept separately from [`Window::display`] because the bar is created
    /// before its surface has entered an output; the platform window's display
    /// can still be unset on the first frames.
    display_id: Option<DisplayId>,
    /// Current wall-clock time, refreshed once a second.
    time: String,
    /// Current date shown on the overview, formatted like `6 Nov 金`.
    date: String,
    /// Weekday, day, and month shown under the overview clock, formatted
    /// like `Fri 6 Nov`.
    date_row: String,
    /// ISO week number shown under the overview clock, formatted like `wk 45`.
    week: String,
    /// What normal mode shows right now.
    indicator: NormalIndicator,
    /// Bumped on every volume change so a superseded revert timer is ignored.
    generation: u64,
    launcher: launcher::Launcher,
    tray: tray::Tray,
    notifications: notifications::NotificationPanel,
    overview: overview::Overview,
    wifi: wifi::WifiPanel,
    bluetooth: bluetooth::BluetoothPanel,
    mixer: mixer::MixerPanel,
    settings: settings::SettingsPanel,
    theme_picker: theme_picker::ThemePickerPanel,
    power: power::PowerPanel,
}

/// Which kind of surface an [`Island`] drives.
///
/// [`IslandRole::Bar`] surfaces exist for every display and only ever show the
/// compact clock. [`IslandRole::Overlay`] is a transient surface created on the
/// compositor's focused output while an overlay panel is open, so it can
/// expand and take keyboard focus without disturbing the bars.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IslandRole {
    Bar,
    Overlay,
}

impl Island {
    pub fn new(role: IslandRole, display_id: Option<DisplayId>, cx: &mut Context<Self>) -> Self {
        let island = Self::build(role, display_id, role == IslandRole::Overlay, cx);

        island.start_timer(cx);
        island.watch_volume(cx);
        island.watch_brightness(cx);
        if role == IslandRole::Overlay {
            island.start_tray_refresh(cx);
            island.start_notification_updates(cx);
            island.start_wifi_refresh(cx);
            island.start_bluetooth_refresh(cx);
            island.start_mixer_refresh(cx);
        }

        island
    }

    fn build(
        role: IslandRole,
        display_id: Option<DisplayId>,
        subscribe_notifications: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let now = Local::now();

        Self {
            role,
            display_id,
            time: now.format("%H:%M").to_string(),
            date: overview::format_date(&now),
            date_row: overview::format_date_row(&now),
            week: overview::format_week(&now),
            indicator: NormalIndicator::Clock,
            generation: 0,
            launcher: launcher::Launcher::new(cx.focus_handle()),
            tray: tray::Tray::new(cx.focus_handle()),
            notifications: notifications::NotificationPanel::new(
                cx.focus_handle(),
                subscribe_notifications,
            ),
            overview: overview::Overview::new(cx.focus_handle()),
            wifi: wifi::WifiPanel::new(cx.focus_handle()),
            bluetooth: bluetooth::BluetoothPanel::new(cx.focus_handle()),
            mixer: mixer::MixerPanel::new(cx.focus_handle()),
            settings: settings::SettingsPanel::new(cx.focus_handle()),
            theme_picker: theme_picker::ThemePickerPanel::new(cx.focus_handle()),
            power: power::PowerPanel::new(cx.focus_handle()),
        }
    }

    /// Builds an island without timers, watchers, or D-Bus subscriptions.
    /// Used by render-cost tests, which only need the widget state.
    #[cfg(test)]
    pub(super) fn new_for_test(
        role: IslandRole,
        display_id: Option<DisplayId>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(role, display_id, false, cx)
    }

    pub fn role(&self) -> IslandRole {
        self.role
    }

    /// Hides or clears everything that belonged to the closing overlay.
    ///
    /// Deferred because leaving an overlay mode re-creates the layer surface (to
    /// hand keyboard interactivity back), and that must not run while this
    /// window is borrowed.
    fn request_close(&mut self, cx: &mut Context<Self>) {
        self.launcher.reset_transient();
        self.tray.reset_transient();
        self.wifi.reset_transient();
        self.bluetooth.reset_transient();
        self.mixer.reset_transient();
        self.settings.reset_transient();
        self.theme_picker.reset_transient();
        self.power.reset_transient();
        cx.defer(crate::server::close_overlay);
    }

    fn on_key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keys arriving after an overlay has been closed are ignored.
        match cx.global::<Settings>().mode {
            IslandMode::Overview => self.on_overview_key_down(event, cx),
            IslandMode::Launcher => self.on_launcher_key_down(event, cx),
            IslandMode::Tray => self.on_tray_key_down(event, cx),
            IslandMode::Notifications => self.on_notifications_key_down(event, cx),
            IslandMode::Wifi => self.on_wifi_key_down(event, cx),
            IslandMode::Bluetooth => self.on_bluetooth_key_down(event, cx),
            IslandMode::Mixer => self.on_mixer_key_down(event, cx),
            IslandMode::Settings => self.on_settings_key_down(event, cx),
            IslandMode::ThemePicker => self.on_theme_picker_key_down(event, cx),
            IslandMode::Power => self.on_power_key_down(event, cx),
            IslandMode::Normal => {}
        }
    }

    /// Shows the default sink's volume, reverting to the clock shortly after
    /// the last change.
    fn watch_volume(&self, cx: &mut Context<Self>) {
        let volume_rx = audio::subscribe();

        cx.spawn(async move |island, cx| {
            while let Ok(volume) = volume_rx.recv().await {
                let Ok(generation) = island.update(cx, |island, cx| {
                    island.indicator = NormalIndicator::Volume(volume);
                    island.generation = island.generation.wrapping_add(1);
                    cx.notify();
                    island.generation
                }) else {
                    break;
                };

                // Each change schedules its own revert; the generation check
                // makes sure only the newest one hides the volume.
                let scheduled = island.update(cx, |_island, cx| {
                    cx.spawn(async move |island, cx| {
                        cx.background_executor().timer(INDICATOR_HOLD).await;
                        island
                            .update(cx, |island, cx| {
                                if island.generation == generation {
                                    island.indicator = NormalIndicator::Clock;
                                    cx.notify();
                                }
                            })
                            .ok();
                    })
                    .detach();
                });
                if scheduled.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Shows the backlight level after a `brightnessctl` keypress, reverting
    /// to the clock shortly after the last change. Mirrors [`Self::watch_volume`]
    /// exactly, sharing the same `generation` counter so a volume change and a
    /// brightness change correctly preempt each other however they interleave.
    fn watch_brightness(&self, cx: &mut Context<Self>) {
        let brightness_rx = brightness::subscribe();

        cx.spawn(async move |island, cx| {
            while let Ok(state) = brightness_rx.recv().await {
                // A desktop with no backlight never has anything to show.
                let Brightness::Present { .. } = state else {
                    continue;
                };

                let Ok(generation) = island.update(cx, |island, cx| {
                    island.indicator = NormalIndicator::Brightness(state);
                    island.generation = island.generation.wrapping_add(1);
                    cx.notify();
                    island.generation
                }) else {
                    break;
                };

                let scheduled = island.update(cx, |_island, cx| {
                    cx.spawn(async move |island, cx| {
                        cx.background_executor().timer(INDICATOR_HOLD).await;
                        island
                            .update(cx, |island, cx| {
                                if island.generation == generation {
                                    island.indicator = NormalIndicator::Clock;
                                    cx.notify();
                                }
                            })
                            .ok();
                    })
                    .detach();
                });
                if scheduled.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_timer(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |island, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;

                // A window may be re-created (e.g. when keyboard interactivity
                // changes); stop ticking once this island's entity is gone.
                // The clock only shows minutes, so redraw when the minute or
                // the day changes instead of once per second.
                let updated = island.update(cx, |island, cx| {
                    let now = Local::now();
                    let time = now.format("%H:%M").to_string();
                    let date = overview::format_date(&now);
                    if island.time != time || island.date != date {
                        island.time = time;
                        island.date = date;
                        island.date_row = overview::format_date_row(&now);
                        island.week = overview::format_week(&now);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Render for Island {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Advance the shared animation before building the tree so this frame
        // draws the new position. While it is in flight, request the next frame
        // from the compositor; this paces the animation on frame callbacks
        // instead of a fixed timer, keeping it in step with presentation.
        let target = cx.global::<Settings>().target;
        let (animated, reveal, settled) = cx.global_mut::<Animation>().tick(target, Instant::now());
        cx.global_mut::<Settings>().current = animated;

        if settled {
            // Surface bookkeeping must not mutate windows while this one is
            // being drawn, so hand it to the next effect cycle.
            cx.defer(crate::server::finish_animation);
        } else if cx.global::<Animation>().running() {
            window.request_animation_frame();
        }

        let (
            window_size,
            island,
            mode,
            overlay_mode,
            normal_size,
            progress,
            overlay_engaged,
            fullscreen_output,
        ) = {
            let settings = cx.global::<Settings>();
            (
                settings.window_size,
                settings.current,
                settings.mode,
                settings.overlay_mode,
                settings.normal_size_with_status(),
                overlay_progress(settings),
                settings.overlay_engaged,
                settings.fullscreen_output.clone(),
            )
        };

        // `true` from the moment an overlay starts opening until the island has
        // contracted back past the reveal edge.
        let overlay_active = mode != IslandMode::Normal || progress > REVEAL_EDGE;

        // Only the transient overlay surface is interactive, and only while a
        // mode with a search field is open.
        if self.role == IslandRole::Overlay {
            let focus = match mode {
                IslandMode::Overview => Some(self.overview.focus.clone()),
                IslandMode::Launcher => Some(self.launcher.focus.clone()),
                IslandMode::Tray => Some(self.tray.focus.clone()),
                IslandMode::Notifications => Some(self.notifications.focus.clone()),
                IslandMode::Wifi => Some(self.wifi.focus.clone()),
                IslandMode::Bluetooth => Some(self.bluetooth.focus.clone()),
                IslandMode::Mixer => Some(self.mixer.focus.clone()),
                IslandMode::Settings => Some(self.settings.focus.clone()),
                IslandMode::ThemePicker => Some(self.theme_picker.focus.clone()),
                IslandMode::Power => Some(self.power.focus.clone()),
                IslandMode::Normal => None,
            };
            if let Some(focus) = focus
                && !focus.is_focused(window)
            {
                window.defer(cx, move |window, cx| focus.focus(window, cx));
            }
        }

        // Bar surfaces stay compact and keep showing the clock while another
        // display hosts an overlay. The overlay surface follows the animated
        // size and swaps back to the clock at the end of the closing animation.
        let (surface_size, box_size, content): (_, _, AnyElement) = match self.role {
            IslandRole::Bar => {
                // Bars never follow an overlay resize. They stay compact until
                // the closing animation has fully settled and the surface is
                // handed back, otherwise they would briefly jump to the
                // expanded surface size as the overlay shrinks past the reveal
                // edge.
                let (surface, box_size) = if overlay_engaged {
                    (normal_size, normal_size)
                } else {
                    (window_size, island.size)
                };
                // Fullscreen slides the bar up against the top edge by
                // collapsing its animated height. Only the bar on the output
                // hosting the fullscreen window is affected; other displays
                // keep their clock. The surface keeps its normal size so it
                // can be reused when the overlay toggles.
                let bar_reveal = if fullscreen_output
                    .as_deref()
                    .is_some_and(|output| display_matches_output(cx, self.display_id, output))
                {
                    reveal
                } else {
                    1.0
                };
                let box_size = gpui::Size::new(box_size.width, box_size.height * bar_reveal);
                (surface, box_size, self.render_normal(cx))
            }
            IslandRole::Overlay => {
                // While closing, `mode` is already `Normal`; keep drawing the
                // overlay that is animating away until it contracts.
                let content_mode = if mode == IslandMode::Normal {
                    overlay_mode
                } else {
                    mode
                };
                let content = if overlay_active {
                    match content_mode {
                        IslandMode::Overview => self.render_overview(progress, island, cx),
                        IslandMode::Launcher => self.render_launcher(progress, island, cx),
                        IslandMode::Tray => self.render_tray(progress, island, cx),
                        IslandMode::Notifications => {
                            self.render_notifications(progress, island, cx)
                        }
                        IslandMode::Wifi => self.render_wifi(progress, island, cx),
                        IslandMode::Bluetooth => self.render_bluetooth(progress, island, cx),
                        IslandMode::Mixer => self.render_mixer(progress, island, cx),
                        IslandMode::Settings => self.render_settings(progress, island, cx),
                        IslandMode::ThemePicker => self.render_theme_picker(progress, island, cx),
                        IslandMode::Power => self.render_power(progress, island, cx),
                        IslandMode::Normal => self.render_normal(cx),
                    }
                } else {
                    self.render_normal(cx)
                };
                (window_size, island.size, content)
            }
        };

        // The surface is transparent around the island, so we fill it with a
        // transparent layout and draw the (animated) island inside it, centered
        // horizontally and pinned to the top.
        div()
            .w(surface_size.width)
            .h(surface_size.height)
            .flex()
            .justify_center()
            .items_start()
            .child(
                div()
                    .w(box_size.width)
                    .h(box_size.height)
                    .bg(island.background)
                    .text_color(island.text_color)
                    .text_size(px(NORMAL_TEXT_SIZE))
                    .rounded_b_lg()
                    .font_family(TEXT_FONT_FAMILY)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(content),
            )
    }
}

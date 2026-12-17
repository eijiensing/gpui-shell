use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use chrono::{DateTime, Local};
use clap::Parser;
use gpui::layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions};
use gpui::{
    App, AppContext, DisplayId, Global, Pixels, QuitMode, Size, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, font, point, px,
};
use gpui_platform::application;

use crate::animation::Animation;
use crate::appearance::{IslandMode, NORMAL_TEXT_SIZE, Settings, TEXT_FONT_FAMILY, Toast};
use crate::battery;
use crate::cli::{Cli, Command, GlyphAction};
use crate::config::{self, ShellConfig};
use crate::glyphs::Glyph;
use crate::ipc;
use crate::island::{Island, IslandRole};
use crate::launcher::Catalog;
use crate::notifications::{self, Notification, Update};
use crate::theme::{self, ThemeCatalog};

/// How often to look for newly connected displays.
const DISPLAY_POLL: Duration = Duration::from_millis(500);

/// How long each notification summary stays on the compact island.
const TOAST_HOLD: Duration = Duration::from_secs(4);

/// Horizontal breathing room around a toast summary, in px.
const TOAST_PADDING: f32 = 20.0;

/// Cap on the text area so a very long notification cannot take over the bar.
const TOAST_MAX_WIDTH: f32 = 320.0;

/// Notifications waiting to be shown as toasts, plus the one on screen.
///
/// This lives in an app global rather than in an [`Island`] because every bar
/// shares the clock surface: each display should show the same toast at the
/// same time, and only one timer should drive the queue.
#[derive(Default)]
struct Toasts {
    queue: VecDeque<Notification>,
    current: Option<Notification>,
    /// Last revision of each notification already queued or shown. The store
    /// keeps notifications until they are dismissed, so this is what stops
    /// each arrival from re-queueing every older entry in the snapshot.
    seen: HashMap<u32, DateTime<Local>>,
    /// Bumped whenever a toast starts, so a superseded hold timer does nothing.
    generation: u64,
    /// Notifications have arrived that the user has not opened yet.
    unread: bool,
}

impl Global for Toasts {}

pub fn run() {
    let (command_tx, command_rx) = async_channel::unbounded::<Command>();

    // Parse each request line with the same clap definition the client used.
    ipc::serve(move |line| {
        let argv = std::iter::once("gpui-shell").chain(line.split_whitespace());
        match Cli::try_parse_from(argv) {
            Ok(cli) => match cli.command {
                Some(command) => command
                    .validate()
                    .and_then(|()| command_tx.try_send(command).map_err(|err| err.to_string())),
                None => Err("missing command".to_string()),
            },
            Err(err) => Err(err.to_string()),
        }
    });

    // Own the StatusNotifierWatcher (or attach to an existing one) before any
    // application has a chance to register a tray item.
    crate::status_notifier::start();

    // Become the session's notification server before any application tries
    // to send a notification. If another server owns the name, the panel
    // reports that instead of silently dropping notifications.
    crate::notifications::start();

    // Connect to NetworkManager before the Wi-Fi screen or the `wifi-down`
    // glyph need it.
    crate::network::start();

    // Connect to BlueZ before the Bluetooth screen or the `bluetooth-off`
    // glyph need it.
    crate::bluetooth::start();

    // Walk the desktop-entry locations once, before any window exists, so the
    // launcher never touches the filesystem from the render path.
    let catalog = Catalog::discover();

    application().run(move |cx: &mut App| {
        // Both bar windows close whenever every output disconnects at once
        // (e.g. turning off both monitors), which would otherwise hit zero
        // open windows and quit the whole server under gpui's default
        // last-window-closed behavior. The display-reconciliation loop below
        // reopens bars once a display comes back, so only an explicit quit
        // should end the process.
        cx.set_quit_mode(QuitMode::Explicit);

        // Resolve the persisted theme before the first window opens, so the
        // very first frame is already in the right colors instead of easing
        // up from the black/white default.
        let config = config::load();
        let theme_catalog = ThemeCatalog::build(&config.themes);
        let initial_theme = theme_catalog
            .by_name(&config.theme)
            .or_else(|| theme_catalog.themes().first())
            .cloned();

        let mut settings = Settings::new();
        if let Some(theme) = &initial_theme {
            settings.current.background = theme.background;
            settings.current.text_color = theme.foreground;
            settings.target.background = theme.background;
            settings.target.text_color = theme.foreground;
        }

        cx.set_global(settings);
        cx.set_global(Animation::new(cx.global::<Settings>().current));
        cx.set_global(Toasts::default());
        cx.set_global(catalog);
        cx.set_global(theme_catalog);
        cx.set_global(config);

        // Re-applies the persisted theme to the desktop (wallpaper,
        // alacritty, niri, neovim) on every launch, so they stay in step even
        // if one of those files was reset or hand-edited since the shell last
        // ran.
        if let Some(theme) = &initial_theme {
            theme::targets::apply_all(theme);
        }

        // Show arriving notifications as compact toasts and keep the unread
        // glyph in step with the notification store.
        start_notification_toasts(cx);

        // Slide the focused output's bar out of the way while a niri window
        // there is fullscreen, before niri draws the window over the top layer.
        let fullscreen_rx = crate::niri::subscribe();
        cx.spawn(async move |cx| {
            while let Ok(fullscreen) = fullscreen_rx.recv().await {
                cx.update(|cx| set_fullscreen(cx, fullscreen));
            }
        })
        .detach();

        // Consume commands, moving the target appearance or mode.
        cx.spawn(async move |cx| {
            while let Ok(command) = command_rx.recv().await {
                cx.update(|cx| {
                    if apply_command(cx, command) {
                        start_animation(cx);
                    }
                });
            }
        })
        .detach();

        // Raise the low-battery glyph whenever the battery drops to the
        // threshold, and clear it again once the battery starts charging or
        // recovers. Desktops report `Battery::Absent`, which simply leaves the
        // glyph clear.
        let battery_rx = battery::subscribe();
        cx.spawn(async move |cx| {
            while let Ok(state) = battery_rx.recv().await {
                cx.update(|cx| set_glyph(cx, Glyph::BatteryLow, state.is_low()));
            }
        })
        .detach();

        // Raise the `wifi-down` glyph while a Wi-Fi device exists but is off
        // or joined to nothing; clear it once it reconnects or is turned
        // back on. Machines with no Wi-Fi hardware never see it.
        let wifi_rx = crate::network::subscribe();
        cx.spawn(async move |cx| {
            while let Ok(down) = wifi_rx.recv().await {
                cx.update(|cx| set_glyph(cx, Glyph::WifiDown, down));
            }
        })
        .detach();

        // Raise the `bluetooth-off` glyph while there is no adapter or it is
        // powered off; clear it once an adapter is powered back on. Machines
        // with no Bluetooth hardware never see it.
        let bluetooth_rx = crate::bluetooth::subscribe();
        cx.spawn(async move |cx| {
            while let Ok(down) = bluetooth_rx.recv().await {
                cx.update(|cx| set_glyph(cx, Glyph::BluetoothOff, down));
            }
        })
        .detach();

        // Raise a glyph for whichever peripheral's battery is low, so the
        // overview shows which device needs attention directly rather than a
        // single generic "some peripheral is low" icon. A peripheral the
        // shell has never successfully queried (receiver unplugged, device
        // asleep) reports no percent and never triggers its glyph.
        let peripheral_battery_rx = crate::peripheral_battery::subscribe();
        cx.spawn(async move |cx| {
            while let Ok(peripherals) = peripheral_battery_rx.recv().await {
                let is_low = |label: &str| {
                    peripherals.iter().any(|peripheral| {
                        peripheral.label == label
                            && peripheral.percent.is_some_and(|percent| percent <= battery::LOW_PERCENT)
                    })
                };
                let mouse_low = is_low("Mouse");
                let keyboard_low = is_low("Keyboard");
                cx.update(|cx| {
                    set_glyph(cx, Glyph::MouseBatteryLow, mouse_low);
                    set_glyph(cx, Glyph::KeyboardBatteryLow, keyboard_low);
                });
            }
        })
        .detach();

        // Reconcile open windows with active displays.
        cx.spawn(|cx: &mut gpui::AsyncApp| {
            let cx = cx.clone();
            async move {
                let mut active_displays: HashSet<DisplayId> = HashSet::new();

                loop {
                    cx.background_executor().timer(DISPLAY_POLL).await;

                    cx.update(|cx: &mut App| {
                        let current: HashSet<DisplayId> =
                            cx.displays().into_iter().map(|d| d.id()).collect();

                        for &display_id in current.difference(&active_displays) {
                            let _ = open_bar_window(cx, Some(display_id));
                        }

                        active_displays = current;
                    });
                }
            }
        })
        .detach();
    });
}

/// Shows or hides a detailed glyph. Glyphs only appear on the overview, so
/// this redraws the islands and leaves the compact size alone.
fn set_glyph(cx: &mut App, glyph: Glyph, active: bool) {
    {
        let settings = cx.global_mut::<Settings>();
        if settings.glyphs.is_active(glyph) == active {
            return;
        }

        if active {
            settings.glyphs.set(glyph);
        } else {
            settings.glyphs.clear(glyph);
        }
    }

    redraw_islands(cx);
}

/// Requests a redraw of every island without starting a size animation.
fn redraw_islands(cx: &mut App) {
    for handle in island_windows(cx) {
        let _ = handle.update(cx, |_island, _window, cx| cx.notify());
    }
}

/// Hides or reveals the bar on the output whose focused window is
/// fullscreen.
///
/// The reveal is its own animation channel, so it does not disturb the shared
/// island size: an overlay opened while fullscreen still expands normally from
/// the hidden bar.
fn set_fullscreen(cx: &mut App, fullscreen_output: Option<String>) {
    let hidden = fullscreen_output.is_some();
    let output_changed = {
        let settings = cx.global_mut::<Settings>();
        if settings.fullscreen_output == fullscreen_output {
            false
        } else {
            settings.fullscreen_output = fullscreen_output;
            true
        }
    };
    let reveal_changed = cx.global_mut::<Animation>().set_revealed(!hidden);

    // A different output can take over the fullscreen state without changing
    // the reveal target; the affected bars still need one frame to redraw.
    if output_changed || reveal_changed {
        start_animation(cx);
    }
}

/// Subscribes to notification changes and drives the toast queue.
fn start_notification_toasts(cx: &mut App) {
    let subscription = notifications::subscribe();
    let updates = subscription.receiver().clone();

    cx.spawn(async move |cx| {
        // Keep the subscription alive for as long as the app runs.
        let _subscription = subscription;

        while let Ok(update) = updates.recv().await {
            cx.update(|cx| handle_notification_update(cx, update));
        }
    })
    .detach();
}

/// Brings the toast queue and the unread glyph up to date after a change in
/// the notification store.
fn handle_notification_update(cx: &mut App, update: Update) {
    let snapshot = notifications::snapshot();
    let ids: HashSet<u32> = snapshot.notifications.iter().map(|n| n.id).collect();
    let viewing = cx.global::<Settings>().mode == IslandMode::Notifications;

    let unread = {
        let toasts = cx.global_mut::<Toasts>();

        // A notification dismissed or expired before its turn should not be
        // toasted later, and one that is dismissed while on screen should give
        // way to the next entry immediately.
        toasts
            .queue
            .retain(|notification| ids.contains(&notification.id));
        toasts.seen.retain(|id, _| ids.contains(id));
        if toasts
            .current
            .as_ref()
            .is_some_and(|current| !ids.contains(&current.id))
        {
            toasts.current = None;
        }

        match update {
            Update::Arrived => {
                // The snapshot is newest-first; queue oldest-first so a burst
                // is shown in arrival order. A replacement keeps its place and
                // refreshes the text instead of being queued twice.
                for notification in snapshot.notifications.iter().rev() {
                    if let Some(current) = toasts
                        .current
                        .as_mut()
                        .filter(|current| current.id == notification.id)
                    {
                        *current = notification.clone();
                    } else if let Some(queued) = toasts
                        .queue
                        .iter_mut()
                        .find(|queued| queued.id == notification.id)
                    {
                        *queued = notification.clone();
                    } else if toasts.seen.get(&notification.id) != Some(&notification.received) {
                        toasts.queue.push_back(notification.clone());
                    }

                    toasts.seen.insert(notification.id, notification.received);
                }

                // Nothing is unread while the user is already looking at the
                // notification center.
                if !viewing {
                    toasts.unread = true;
                }
            }
            Update::Closed => {
                if snapshot.notifications.is_empty() {
                    toasts.unread = false;
                }
            }
        }

        toasts.unread
    };

    set_glyph(cx, Glyph::Unread, unread);

    let (showing, queued) = {
        let toasts = cx.global::<Toasts>();
        (toasts.current.is_some(), !toasts.queue.is_empty())
    };
    if !showing {
        if queued {
            show_next_toast(cx);
        } else {
            hide_toast(cx);
        }
    }
}

/// Moves the queue forward: show the next summary, or return to the clock.
fn show_next_toast(cx: &mut App) {
    let (notification, generation) = {
        let toasts = cx.global_mut::<Toasts>();
        toasts.current = toasts.queue.pop_front();
        toasts.generation = toasts.generation.wrapping_add(1);
        (toasts.current.clone(), toasts.generation)
    };

    let Some(notification) = notification else {
        hide_toast(cx);
        return;
    };

    let summary = toast_summary(&notification);
    let width = px(toast_width(cx, &summary));
    {
        let settings = cx.global_mut::<Settings>();
        settings.toast = Some(Toast { summary, width });
        let target = settings.target_size();
        settings.target.size = target;
    }

    grow_surface(cx);
    start_animation(cx);
    schedule_toast_advance(cx, generation);
}

/// Removes the toast and lets the island contract back to the clock width.
fn hide_toast(cx: &mut App) {
    let had_toast = {
        let settings = cx.global_mut::<Settings>();
        let had_toast = settings.toast.take().is_some();
        let target = settings.target_size();
        settings.target.size = target;
        had_toast
    };

    if had_toast {
        start_animation(cx);
    }
}

/// Retires the current toast after [`TOAST_HOLD`]. The generation check makes
/// sure a timer from a superseded toast cannot advance the queue twice.
fn schedule_toast_advance(cx: &mut App, generation: u64) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(TOAST_HOLD).await;

        cx.update(|cx| {
            if cx.global::<Toasts>().generation != generation {
                return;
            }

            cx.global_mut::<Toasts>().current = None;
            if cx.global::<Toasts>().queue.is_empty() {
                hide_toast(cx);
            } else {
                show_next_toast(cx);
            }
        });
    })
    .detach();
}

/// Marks stored notifications as seen when the notification center opens.
fn mark_notifications_read(cx: &mut App) {
    cx.global_mut::<Toasts>().unread = false;
    set_glyph(cx, Glyph::Unread, false);
}

/// The single line shown in a toast: the summary, falling back to the body's
/// first words and then the application name.
fn toast_summary(notification: &Notification) -> String {
    let text = if notification.summary.trim().is_empty() {
        &notification.body
    } else {
        &notification.summary
    };
    let summary = text.split_whitespace().collect::<Vec<_>>().join(" ");

    if summary.is_empty() {
        notification.app_name.clone()
    } else {
        summary
    }
}

/// Width the summary actually occupies at the bar's font and text size, plus
/// horizontal breathing room. Measuring instead of estimating keeps the grown
/// island close to the text rather than leaving large empty margins.
fn toast_width(cx: &App, summary: &str) -> f32 {
    let text_system = cx.text_system();
    let font_id = text_system.resolve_font(&font(TEXT_FONT_FAMILY));
    let font_size = px(NORMAL_TEXT_SIZE);

    // The bar face is monospace and the summary is a single line, so summing
    // character advances matches what the renderer lays out.
    let text_width: f32 = summary
        .chars()
        .map(|ch| f32::from(text_system.layout_width(font_id, font_size, ch)))
        .sum();

    (text_width + TOAST_PADDING).min(TOAST_MAX_WIDTH)
}

/// Updates the target state in response to a command.
///
/// Returns whether the appearance or mode changed and therefore needs an
/// animation. Glyph changes only affect the overview content.
fn apply_command(cx: &mut App, command: Command) -> bool {
    match command {
        Command::Resize { width, height } => {
            // `resize` redefines the compact size, not the overlay's.
            if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
                eprintln!("gpui-shell: ignoring invalid size {width}x{height}");
                return false;
            }
            let new_size = Size::new(px(width), px(height));
            {
                let settings = cx.global_mut::<Settings>();
                settings.normal_size = new_size;
                let target = settings.target_size();
                settings.target.size = target;
            }
            grow_surface(cx);
            true
        }
        Command::Color { color } => {
            cx.global_mut::<Settings>().target.background = color;
            true
        }
        Command::TextColor { color } => {
            cx.global_mut::<Settings>().target.text_color = color;
            true
        }
        Command::Status { severity } => {
            {
                let settings = cx.global_mut::<Settings>();
                settings.severity = severity;
                // The dot claims room on the right of the clock; the animator
                // eases to the new target like any other resize.
                let target = settings.target_size();
                settings.target.size = target;
            }
            grow_surface(cx);
            true
        }
        Command::Glyph { action } => {
            {
                let settings = cx.global_mut::<Settings>();
                match action {
                    GlyphAction::Set { glyph } => settings.glyphs.set(glyph),
                    GlyphAction::Clear { glyph } => match glyph {
                        Some(glyph) => settings.glyphs.clear(glyph),
                        None => settings.glyphs.clear_all(),
                    },
                }
            }
            redraw_islands(cx);
            false
        }
        Command::Overview => {
            open_overlay(cx, IslandMode::Overview);
            true
        }
        Command::Launcher => {
            open_overlay(cx, IslandMode::Launcher);
            true
        }
        Command::Tray => {
            open_overlay(cx, IslandMode::Tray);
            true
        }
        Command::Notifications => {
            open_overlay(cx, IslandMode::Notifications);
            true
        }
        Command::Wifi => {
            open_overlay(cx, IslandMode::Wifi);
            true
        }
        Command::Bluetooth => {
            open_overlay(cx, IslandMode::Bluetooth);
            true
        }
        Command::Mixer => {
            open_overlay(cx, IslandMode::Mixer);
            true
        }
        Command::Settings => {
            open_overlay(cx, IslandMode::Settings);
            true
        }
        Command::Theme => {
            open_overlay(cx, IslandMode::ThemePicker);
            true
        }
        Command::Power => {
            open_overlay(cx, IslandMode::Power);
            true
        }
        Command::ThemeSet { name } => {
            // `apply_theme` starts its own animation, so the command loop
            // does not need to start a second one.
            apply_theme(cx, &name);
            false
        }
    }
}

/// Applies the theme named `name`: recolors the island, persists it as the
/// active theme, and runs every `theme::targets` integration (wallpaper,
/// alacritty, niri, neovim). A no-op, reported to stderr, if the catalog has
/// no theme with that name.
pub(crate) fn apply_theme(cx: &mut App, name: &str) {
    let Some(theme) = cx.global::<ThemeCatalog>().by_name(name).cloned() else {
        eprintln!("gpui-shell: no theme named {name:?}");
        return;
    };

    {
        let settings = cx.global_mut::<Settings>();
        settings.target.background = theme.background;
        settings.target.text_color = theme.foreground;
    }
    start_animation(cx);

    let mut config = cx.global::<ShellConfig>().clone();
    if config.theme != theme.name {
        config.theme = theme.name.clone();
        if let Err(err) = config::save(&config) {
            eprintln!("gpui-shell: couldn't save settings: {err}");
        }
        cx.set_global(config);
    }

    theme::targets::apply_all(&theme);
}

/// Switches to an overlay mode and expands the island.
///
/// Requesting the mode that is already open is a no-op, so repeated invocations
/// are predictable. Requesting the other overlay reuses the existing surface and
/// swaps its content.
fn open_overlay(cx: &mut App, mode: IslandMode) {
    if cx.global::<Settings>().mode == mode {
        return;
    }

    if mode == IslandMode::Notifications {
        mark_notifications_read(cx);
    }

    {
        let settings = cx.global_mut::<Settings>();
        settings.mode = mode;
        settings.overlay_mode = mode;
        settings.overlay_engaged = true;
        settings.overlay_size = settings.target_size();
        let target = settings.target_size();
        settings.target.size = target;
    }
    grow_surface(cx);

    // A dedicated surface with no output lets the compositor place the overlay
    // on the focused display - the same NULL-output trick fuzzel uses. Re-use
    // it if a previous close is still animating away.
    let window = overlay_window(cx).or_else(|| open_overlay_window(cx));
    if let Some(window) = window {
        window
            .update(cx, |island, _window, cx| match mode {
                IslandMode::Overview => island.prepare_overview(cx),
                IslandMode::Launcher => island.prepare_launcher(cx),
                IslandMode::Tray => island.prepare_tray(cx),
                IslandMode::Notifications => island.prepare_notifications(cx),
                IslandMode::Wifi => island.prepare_wifi(cx),
                IslandMode::Bluetooth => island.prepare_bluetooth(cx),
                IslandMode::Mixer => island.prepare_mixer(cx),
                IslandMode::Settings => island.prepare_settings(cx),
                IslandMode::ThemePicker => island.prepare_theme_picker(cx),
                IslandMode::Power => island.prepare_power(cx),
                IslandMode::Normal => {}
            })
            .ok();
    }
}

/// Opens an overlay panel from inside the app and animates the resize.
///
/// [`open_overlay`] only moves the target appearance; the command loop that
/// normally consumes commands starts the animation afterwards. The overview
/// hub bypasses that loop, so it needs both steps here.
pub(crate) fn open_panel(cx: &mut App, mode: IslandMode) {
    open_overlay(cx, mode);
    start_animation(cx);
}

/// Leaves overlay mode and eases back to the normal size.
///
/// Every exit path funnels through here - a successful launch or stop, Escape,
/// or a failed action - so the island can't be left expanded or holding the
/// keyboard. The transient overlay surface is removed by the animator once it
/// has contracted.
pub(crate) fn close_overlay(cx: &mut App) {
    if cx.global::<Settings>().mode == IslandMode::Normal {
        return;
    }

    {
        let settings = cx.global_mut::<Settings>();
        settings.mode = IslandMode::Normal;
        let target = settings.target_size();
        settings.target.size = target;
    }

    start_animation(cx);
}

/// Marks the shared animation as running and asks every island window to draw.
///
/// The redraw gets us into `Render`, where `request_animation_frame` can
/// legally be called (it is restricted to the draw phase); from then on each
/// rendered frame requests the next compositor frame until the animation
/// settles. That pacing is what bypasses gpui's 30 fps throttle for inactive
/// windows.
fn start_animation(cx: &mut App) {
    cx.global_mut::<Animation>().request();

    for handle in island_windows(cx) {
        // `on_next_frame` is safe outside the draw phase (unlike
        // `request_animation_frame`) and guarantees an unthrottled frame. The
        // render that follows schedules the rest of the animation from inside
        // `Render`.
        handle
            .update(cx, |_island, window, _cx| window.on_next_frame(|_, _| {}))
            .ok();
    }

    cx.refresh_windows();
}

/// Settles the surfaces once the shared animation reaches its target.
///
/// The overlay surface is kept large enough to hold the island while it
/// animates; this shrinks it back once the island has come to rest. A closing
/// overlay's transient surface is then removed entirely so the bar underneath
/// takes over.
pub(crate) fn finish_animation(cx: &mut App) {
    let (shrink, remove_overlay) = {
        let settings = cx.global_mut::<Settings>();
        let closing = settings.mode == IslandMode::Normal;
        if closing {
            // The closing animation has settled, so the bars own the
            // appearance again.
            settings.overlay_engaged = false;
            settings.overlay_mode = IslandMode::Normal;
        }
        let shrink = (settings.window_size != settings.target.size).then(|| {
            settings.window_size = settings.target.size;
            settings.target.size
        });
        (shrink, closing)
    };

    if remove_overlay {
        remove_overlay_window(cx);
    }
    if let Some(size) = shrink {
        resize_windows(cx, size);
    }
}

/// All open island windows: the per-display bars and, while open, the overlay.
fn island_windows(cx: &App) -> Vec<WindowHandle<Island>> {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Island>())
        .collect()
}

/// The transient overlay surface, if it exists.
fn overlay_window(cx: &App) -> Option<WindowHandle<Island>> {
    island_windows(cx).into_iter().find(|window| {
        window
            .read(cx)
            .map(|island| island.role() == IslandRole::Overlay)
            .unwrap_or(false)
    })
}

/// Removes the transient overlay surface once it is no longer needed.
fn remove_overlay_window(cx: &mut App) {
    if let Some(window) = overlay_window(cx) {
        window
            .update(cx, |_island, window, _cx| window.remove_window())
            .ok();
    }
}

/// Sizes the transparent surface for the island's upcoming animation.
fn grow_surface(cx: &mut App) {
    let (surface, changed) = {
        let settings = cx.global_mut::<Settings>();
        let surface = surface_size(settings.current.size, settings.target.size);
        let changed = surface != settings.window_size;
        settings.window_size = surface;
        (surface, changed)
    };
    if changed {
        resize_windows(cx, surface);
    }
}

/// Surface size big enough to hold the island as it eases from `current` to
/// `target`.
fn surface_size(current: Size<Pixels>, target: Size<Pixels>) -> Size<Pixels> {
    Size::new(
        px(f32::from(current.width).max(f32::from(target.width))),
        px(f32::from(current.height).max(f32::from(target.height))),
    )
}

/// Resizes each island surface for its role and requests a redraw.
fn resize_windows(cx: &mut App, size: Size<Pixels>) {
    let (normal_size, overlay_engaged) = {
        let settings = cx.global::<Settings>();
        (settings.normal_size_with_status(), settings.overlay_engaged)
    };

    for handle in island_windows(cx) {
        let role = handle.read(cx).map(|island| island.role()).ok();
        let target = match role {
            // The overlay surface follows the animated size.
            Some(IslandRole::Overlay) => size,
            // Bars stay compact while an overlay owns the shared appearance.
            Some(IslandRole::Bar) => {
                if overlay_engaged {
                    normal_size
                } else {
                    size
                }
            }
            None => continue,
        };

        handle
            .update(cx, move |_island, window, _cx| window.resize(target))
            .ok();
    }

    cx.refresh_windows();
}

fn open_bar_window(cx: &mut App, display_id: Option<DisplayId>) -> Option<WindowHandle<Island>> {
    let window_size = cx.global::<Settings>().window_size;

    cx.open_window(
        WindowOptions {
            display_id,
            window_bounds: Some(WindowBounds::Windowed(gpui::Bounds::new(
                point(px(0.0), px(0.0)),
                window_size,
            ))),
            kind: WindowKind::LayerShell(LayerShellOptions {
                layer: gpui::layer_shell::Layer::Top,
                anchor: Anchor::TOP,
                exclusive_zone: None,
                // The bar never competes for the keyboard.
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        },
        |_window, cx| cx.new(|cx| Island::new(IslandRole::Bar, display_id, cx)),
    )
    .ok()
}

/// Creates the transient overlay surface on the compositor's focused output.
///
/// Passing no output to the layer surface lets the compositor choose one; niri
/// resolves that to its active output, matching fuzzel's behaviour.
fn open_overlay_window(cx: &mut App) -> Option<WindowHandle<Island>> {
    let window_size = cx.global::<Settings>().window_size;

    cx.open_window(
        WindowOptions {
            display_id: None,
            window_bounds: Some(WindowBounds::Windowed(gpui::Bounds::new(
                point(px(0.0), px(0.0)),
                window_size,
            ))),
            kind: WindowKind::LayerShell(LayerShellOptions {
                layer: gpui::layer_shell::Layer::Overlay,
                anchor: Anchor::TOP,
                exclusive_zone: None,
                // Hold the keyboard even when focus-follows-mouse points at
                // another window, like fuzzel's exclusive mode.
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                ..Default::default()
            }),
            ..Default::default()
        },
        |_window, cx| cx.new(|cx| Island::new(IslandRole::Overlay, None, cx)),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use chrono::Local;

    use super::*;
    use crate::notifications::Urgency;

    #[test]
    fn toast_summary_is_a_single_line_with_fallbacks() {
        let mut notification = notification("  Build\n finished  ", "ignored");
        assert_eq!(toast_summary(&notification), "Build finished");

        notification.summary.clear();
        notification.body = "Line one\nline two".to_string();
        assert_eq!(toast_summary(&notification), "Line one line two");

        notification.body.clear();
        notification.app_name = "Mail".to_string();
        assert_eq!(toast_summary(&notification), "Mail");
    }

    fn notification(summary: &str, body: &str) -> Notification {
        Notification {
            id: 1,
            app_name: String::new(),
            summary: summary.to_string(),
            body: body.to_string(),
            urgency: Urgency::Normal,
            received: Local::now(),
        }
    }
}

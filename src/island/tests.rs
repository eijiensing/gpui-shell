use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use chrono::{Duration, Local, TimeZone};
use gpui::{
    AppContext, Context, Entity, IntoElement, Render, TestAppContext, Window, div, point,
    prelude::*, px, size,
};

use crate::appearance::Appearance;
use crate::launcher::Catalog;
use crate::notifications::{Notification, Urgency};

use super::notifications::{filter_notifications, relative_time};
use super::overview::{OverviewCommand, format_date, format_date_row, format_week};
use super::search::SearchState;
use super::{Island, IslandRole};

// The render regression test counts allocations on the current thread. A
// thread-local counter keeps tests that run in parallel, and allocations made
// by background executor threads, out of the measurement.
thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn record_allocation() {
    // `try_with` keeps TLS teardown from panicking inside the allocator.
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn allocations() -> usize {
    ALLOCATIONS.with(Cell::get)
}

#[test]
fn overview_commands_are_reachable_by_their_initial() {
    assert_eq!(
        OverviewCommand::from_initial('l'),
        Some(OverviewCommand::Launcher)
    );
    assert_eq!(
        OverviewCommand::from_initial('L'),
        Some(OverviewCommand::Launcher)
    );
    assert_eq!(
        OverviewCommand::from_initial('t'),
        Some(OverviewCommand::Tray)
    );
    assert_eq!(
        OverviewCommand::from_initial('n'),
        Some(OverviewCommand::Notifications)
    );
    assert_eq!(
        OverviewCommand::from_initial('w'),
        Some(OverviewCommand::Wifi)
    );
    assert_eq!(
        OverviewCommand::from_initial('b'),
        Some(OverviewCommand::Bluetooth)
    );
    assert_eq!(
        OverviewCommand::from_initial('v'),
        Some(OverviewCommand::Mixer)
    );
    assert_eq!(
        OverviewCommand::from_initial('x'),
        Some(OverviewCommand::Power)
    );
    assert_eq!(OverviewCommand::from_initial('z'), None);
}

#[test]
fn overview_date_uses_a_short_month_and_japanese_weekday() {
    let date = Local.with_ymd_and_hms(2026, 11, 6, 12, 0, 0).unwrap();
    assert_eq!(format_date(&date), "6 Nov 金");
}

#[test]
fn overview_date_row_uses_a_short_weekday_and_month() {
    let date = Local.with_ymd_and_hms(2026, 11, 6, 12, 0, 0).unwrap();
    assert_eq!(format_date_row(&date), "Fri 6 Nov");
}

#[test]
fn overview_week_uses_the_iso_week_number() {
    let date = Local.with_ymd_and_hms(2026, 11, 6, 12, 0, 0).unwrap();
    assert_eq!(format_week(&date), "wk 45");
}

#[test]
fn filter_matches_app_summary_and_body() {
    let list = vec![
        notification("Mail", "You have mail", ""),
        notification("Chat", "Hello", "from Alice"),
        notification("System", "Battery low", ""),
    ];

    assert_eq!(filter_notifications(&list, ""), vec![0, 1, 2]);
    assert_eq!(filter_notifications(&list, "MAIL"), vec![0]);
    assert_eq!(filter_notifications(&list, "alice"), vec![1]);
    assert_eq!(filter_notifications(&list, "battery"), vec![2]);
    assert!(filter_notifications(&list, "missing").is_empty());
}

#[test]
fn relative_time_uses_compact_units() {
    let now = Local.with_ymd_and_hms(2026, 10, 22, 12, 0, 0).unwrap();

    assert_eq!(relative_time(now, now), "now");
    assert_eq!(relative_time(now, now - Duration::seconds(30)), "now");
    assert_eq!(relative_time(now, now - Duration::seconds(60)), "1m");
    assert_eq!(relative_time(now, now - Duration::seconds(3600)), "1h");
    assert_eq!(relative_time(now, now - Duration::seconds(86400)), "1d");
    // Future timestamps clamp instead of producing negative output.
    assert_eq!(relative_time(now, now + Duration::seconds(60)), "now");
}

#[test]
fn search_selection_is_clamped_to_the_results() {
    let mut search = SearchState::new();
    search.refilter(vec![0, 1, 2]);

    search.move_selection(2);
    assert_eq!(search.selected, 2);
    search.move_selection(1);
    assert_eq!(search.selected, 2);
    search.move_selection(-10);
    assert_eq!(search.selected, 0);
}

#[test]
fn select_all_is_replaced_by_typing_or_backspace() {
    let mut search = SearchState::new();
    search.insert_text("fire");
    search.select_all = true;

    search.insert_text("x");
    assert_eq!(search.query, "x");
    assert!(!search.select_all);

    search.insert_text("abc");
    assert!(search.backspace());
    assert_eq!(search.query, "xab");

    search.select_all = true;
    assert!(search.backspace());
    assert_eq!(search.query, "");
}

#[derive(Clone, Copy)]
enum LauncherMode {
    /// The production launcher, which uses `uniform_list`.
    Virtualized,
    /// Every row at once, the shape a regression would take.
    Eager,
}

/// A view wrapper so the launcher element is drawn through the normal `Render`
/// path. Some GPUI elements (`track_focus`, `cx.listener`) expect a current
/// view id, which only exists while a view is being rendered.
struct LauncherTestView {
    island: Entity<Island>,
    mode: LauncherMode,
    count: usize,
}

impl Render for LauncherTestView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.mode {
            LauncherMode::Virtualized => cx.update_entity(&self.island.clone(), |island, cx| {
                island.render_launcher(1.0, Appearance::default(), cx)
            }),
            LauncherMode::Eager => {
                let catalog = cx.global::<Catalog>();
                let rows = (0..self.count).filter_map(|index| {
                    let entry = catalog.entry(index)?;
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap_1()
                            .w_full()
                            .h(px(48.0))
                            .px(px(10.0))
                            .flex_shrink_0()
                            .rounded_md()
                            .child(div().text_sm().child(entry.name.clone()))
                            .children(
                                entry
                                    .comment
                                    .clone()
                                    .map(|comment| div().text_xs().child(comment)),
                            )
                            .into_any_element(),
                    )
                });

                div()
                    .id("eager-launcher-results")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .h_full()
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element()
            }
        }
    }
}

fn draw_launcher_allocations(
    cx: &mut TestAppContext,
    island: &Entity<Island>,
    catalog_entries: usize,
    mode: LauncherMode,
) -> usize {
    cx.update(|cx| cx.set_global(Catalog::for_test(catalog_entries)));
    if matches!(mode, LauncherMode::Virtualized) {
        cx.update(|cx| {
            island.update(cx, |island, cx| island.prepare_launcher(cx));
        });
    }

    // Window creation is not part of the render cost being measured.
    let window = cx.add_empty_window();
    let before = allocations();
    window.draw(
        point(px(0.0), px(0.0)),
        size(px(420.0), px(600.0)),
        |_window, cx| {
            cx.new(|_| LauncherTestView {
                island: island.clone(),
                mode,
                count: catalog_entries,
            })
            .into_any_element()
        },
    );
    allocations() - before
}

#[gpui::test]
fn launcher_draw_cost_does_not_scale_with_catalog_size(cx: &mut TestAppContext) {
    let island = cx.new(|cx| Island::new_for_test(IslandRole::Overlay, None, cx));

    // Warm up text shaping and layout caches before measuring.
    let _ = draw_launcher_allocations(cx, &island, 40, LauncherMode::Virtualized);

    let large = draw_launcher_allocations(cx, &island, 1000, LauncherMode::Virtualized);
    let small = draw_launcher_allocations(cx, &island, 40, LauncherMode::Virtualized);
    let eager = draw_launcher_allocations(cx, &island, 1000, LauncherMode::Eager);

    // Both catalogs show the same ~10 rows, so a virtualized draw should
    // allocate a similar amount regardless of catalog size.
    assert!(
        large <= small + small / 2,
        "launcher draw scaled with catalog size (40 entries: {small} allocations, \
         1000 entries: {large} allocations); rows are probably being laid out eagerly"
    );

    // Guard against the counter silently measuring nothing: an eager draw of
    // the same 1000 rows must be substantially more expensive.
    assert!(
        eager > large * 4,
        "allocation counter is not sensitive enough to catch eager rendering \
         (virtualized: {large} allocations, eager: {eager} allocations)"
    );
}

fn notification(app_name: &str, summary: &str, body: &str) -> Notification {
    Notification {
        id: 0,
        app_name: app_name.to_string(),
        summary: summary.to_string(),
        body: body.to_string(),
        urgency: Urgency::Normal,
        received: Local::now(),
    }
}

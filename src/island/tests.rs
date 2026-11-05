use chrono::{Duration, Local, TimeZone};

use crate::notifications::{Notification, Urgency};

use super::notifications::{filter_notifications, relative_time};
use super::overview::OverviewCommand;
use super::search::SearchState;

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
    assert_eq!(OverviewCommand::from_initial('x'), None);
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

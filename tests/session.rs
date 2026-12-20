mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use codex_statusbar_rs::route::{
    Layout, PollIntervals, RouteValue, SOURCE_DESKTOP_ROUTE, SOURCE_FORCED, SOURCE_NONE,
    SOURCE_PINNED, SOURCE_SQLITE_FALLBACK, canonical_uuid, find_rollout_by_name,
    is_subagent_source, is_within, normalize_path, parse_route_value, same_path,
};
use codex_statusbar_rs::session::{SessionTracker, run_headless};
use common::{
    A, B, E, Fixture, G, GUARDIAN, SUFFIX, append, real, route, settle, turn_lines, two_sessions,
};

#[test]
fn route_value_accepts_object_and_bare_string_shapes() {
    let local = || RouteValue::Local(A.to_owned());
    assert_eq!(
        parse_route_value(&format!(r#"{{"route":"/local/{A}","row":{{}}}}"#)),
        local()
    );
    assert_eq!(
        parse_route_value(&format!(r#""/local/{}""#, A.to_uppercase())),
        local()
    );
    assert_eq!(
        parse_route_value(r#"{"route":"/remote/aaaaaaaa-1111-7111-8111-111111111111"}"#),
        RouteValue::Other
    );
    assert_eq!(parse_route_value(r#"{"route":"/new"}"#), RouteValue::Other);
    assert_eq!(parse_route_value(r#""/home""#), RouteValue::Other);
    assert_eq!(
        parse_route_value(r#"{"route":"/local/not-a-uuid"}"#),
        RouteValue::Other
    );
    assert_eq!(parse_route_value(r#"{"route":42}"#), RouteValue::Invalid);
    assert_eq!(parse_route_value("{"), RouteValue::Invalid);
    assert_eq!(parse_route_value("null"), RouteValue::Invalid);
    assert_eq!(
        canonical_uuid("AAAAAAAA-1111-7111-8111-111111111111").as_deref(),
        Some(A)
    );
    assert_eq!(canonical_uuid("aaaaaaaa111171118111111111111111"), None);
    assert_eq!(canonical_uuid(""), None);
}

#[test]
fn path_rules_reject_escapes_and_accept_verbatim_prefixes() {
    let sessions = Path::new(r"C:\Users\u\.codex\sessions");
    let inside = normalize_path(r"C:\Users\u\.codex\sessions\2026\12\20\rollout.jsonl").unwrap();
    assert!(is_within(&inside, sessions));
    assert!(is_within(
        &normalize_path(r"c:\USERS\u\.codex\sessions\2026\x.jsonl").unwrap(),
        sessions
    ));
    assert!(is_within(
        &normalize_path(r"\\?\C:\Users\u\.codex\sessions\2026\x.jsonl").unwrap(),
        sessions
    ));
    assert!(is_within(
        &normalize_path(r"C:\Users\u\.codex\sessions\2026\..\2026\x.jsonl").unwrap(),
        sessions
    ));
    assert!(!is_within(
        &normalize_path(r"C:\Users\u\.codex\sessions\..\other\x.jsonl").unwrap(),
        sessions
    ));
    assert!(!is_within(
        &normalize_path(r"C:\Users\u\.codex\sessions-other\x.jsonl").unwrap(),
        sessions
    ));
    assert!(!is_within(
        &normalize_path(r"C:\Users\u\.codex\sessions").unwrap(),
        sessions
    ));
    assert!(!is_within(
        &normalize_path(r"D:\x.jsonl").unwrap(),
        sessions
    ));
    assert_eq!(normalize_path(r"relative\x.jsonl"), None);
    assert_eq!(normalize_path(r"\..\..\x.jsonl"), None);
    assert!(same_path(
        &normalize_path(r"\\?\C:\Users\u\.codex\sessions\a.jsonl").unwrap(),
        &normalize_path(r"c:\users\u\.codex\SESSIONS\A.jsonl").unwrap()
    ));
    assert!(is_subagent_source(GUARDIAN));
    assert!(!is_subagent_source("vscode"));
    assert!(!is_subagent_source(""));
}

#[test]
fn follows_route_changes_without_new_messages() {
    let (fixture, log_a, log_b) = two_sessions("route-switch");
    let log_g = fixture.write_log(
        &format!("rollout-2026-12-20T12-00-00-{G}.jsonl"),
        G,
        "Codex Desktop",
        GUARDIAN,
        &[(9_000, 8_000, 8_000)],
    );
    fixture.add_thread(G, Some(&log_g), 17_000, GUARDIAN, 9_000);
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);

    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.output_tokens, 600);
    assert_eq!(tracker.active_path(), Some(real(&log_a).as_path()));

    append(&log_g, &turn_lines("turn-1", G, 12_000, 11_000, 3_000));
    fixture.set_route(&route(B));
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(B));
    assert_eq!(snapshot.output_tokens, 4_500);
    assert_eq!(tracker.active_path(), Some(real(&log_b).as_path()));

    append(&log_g, &turn_lines("turn-2", G, 15_000, 14_000, 3_000));
    fixture.set_route(&format!(r#"{{"route":"/local/{A}"}}"#));
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.output_tokens, 600);
    assert_eq!(snapshot.turn_id.as_deref(), Some("turn-0"));
    assert_eq!(tracker.active_path(), Some(real(&log_a).as_path()));
    assert!(!snapshot.waiting);
}

#[test]
fn non_session_route_waits_instead_of_falling_back() {
    let (fixture, _, _) = two_sessions("non-session");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    assert_eq!(settle(&mut tracker).thread_id.as_deref(), Some(A));

    for non_session in [r#""/new""#, r#""/home""#, r#"{"route":"/settings"}"#] {
        fixture.set_route(non_session);
        let snapshot = settle(&mut tracker);
        assert_eq!(snapshot.source, SOURCE_NONE);
        assert_eq!(snapshot.thread_id, None);
        assert!(snapshot.waiting);
        assert_eq!(snapshot.total_tokens, 0);
        assert_eq!(tracker.active_path(), None);
    }

    fixture.set_route(&route(A));
    assert_eq!(settle(&mut tracker).thread_id.as_deref(), Some(A));
}

#[test]
fn missing_route_falls_back_to_most_recent_main_session_only() {
    let (fixture, _, _) = two_sessions("fallback");
    let log_g = fixture.write_log(
        &format!("rollout-2026-12-20T12-00-00-{G}.jsonl"),
        G,
        "Codex Desktop",
        GUARDIAN,
        &[(9_000, 8_000, 8_000)],
    );
    fixture.add_thread(G, Some(&log_g), 17_000, GUARDIAN, 9_000);
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);

    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_SQLITE_FALLBACK);
    assert_eq!(snapshot.thread_id.as_deref(), Some(B));
    assert_eq!(snapshot.output_tokens, 4_500);

    fixture
        .state_writer()
        .execute(&format!("UPDATE threads SET archived = 1 WHERE id = '{B}'"))
        .unwrap();
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.output_tokens, 600);
    assert_ne!(snapshot.thread_id.as_deref(), Some(G));
}

#[test]
fn ambiguous_route_keeps_a_listed_target_otherwise_falls_back() {
    let (fixture, _, _) = two_sessions("ambiguous");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    assert_eq!(settle(&mut tracker).thread_id.as_deref(), Some(A));

    fixture.set_route_rows(&[
        ("electron-owner-atoms:one", &route(A)),
        ("electron-owner-atoms:two", &route(B)),
    ]);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert!(snapshot.warnings.iter().any(|w| w == "route-ambiguous"));

    fixture.set_route_rows(&[
        ("electron-owner-atoms:one", &route(B)),
        ("electron-owner-atoms:two", &route(E)),
    ]);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(B));
    assert_eq!(snapshot.source, SOURCE_SQLITE_FALLBACK);
    assert!(snapshot.warnings.iter().any(|w| w == "route-ambiguous"));

    fixture.set_route_rows(&[
        ("electron-owner-atoms:one", &route(A)),
        (
            "electron-owner-atoms:two",
            &format!(r#""/local/{}""#, A.to_uppercase()),
        ),
    ]);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert!(!snapshot.warnings.iter().any(|w| w == "route-ambiguous"));
}

#[test]
fn pinned_thread_overrides_route_until_unpinned() {
    let (fixture, _, _) = two_sessions("pin");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    assert_eq!(settle(&mut tracker).thread_id.as_deref(), Some(A));

    assert!(tracker.pin_current());
    assert_eq!(tracker.pinned_thread(), Some(A));
    fixture.set_route(&route(B));
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_PINNED);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.output_tokens, 600);

    let second = fixture.write_log(
        &format!("rollout-2026-12-20T12-00-00-{A}_{SUFFIX}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(7_000, 1_500, 900)],
    );
    fixture.set_rollout_path(A, Some(&second));
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_PINNED);
    assert_eq!(tracker.active_path(), Some(real(&second).as_path()));
    assert_eq!(snapshot.output_tokens, 1_500);

    tracker.set_pinned_thread(None);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert_eq!(snapshot.thread_id.as_deref(), Some(B));

    fixture.set_route(r#""/new""#);
    assert!(settle(&mut tracker).waiting);
    assert!(!tracker.pin_current());
    assert_eq!(tracker.pinned_thread(), None);

    tracker.set_pinned_thread(Some(E.to_uppercase()));
    fixture.set_route(&route(A));
    let snapshot = settle(&mut tracker);
    assert_eq!(tracker.pinned_thread(), Some(E));
    assert_eq!(snapshot.source, SOURCE_PINNED);
    assert_eq!(snapshot.thread_id.as_deref(), Some(E));
    assert!(snapshot.waiting);
    assert_eq!(tracker.active_path(), None);
}

#[test]
fn forced_thread_wins_and_relaxes_the_originator_rule() {
    let fixture = Fixture::new("forced");
    let log_g = fixture.write_log(
        &format!("rollout-{G}.jsonl"),
        G,
        "codex_exec",
        "\"exec\"",
        &[(9_000, 8_000, 8_000)],
    );
    let log_a = fixture.write_log(
        &format!("rollout-{A}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    fixture.add_thread(G, Some(&log_g), 17_000, "exec", 9_000);
    fixture.add_thread(A, Some(&log_a), 1_600, "vscode", 1_000);
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(Some(&G.to_uppercase()), PollIntervals::IMMEDIATE);

    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_FORCED);
    assert_eq!(snapshot.thread_id.as_deref(), Some(G));
    assert_eq!(snapshot.output_tokens, 8_000);
    assert_eq!(tracker.pinned_thread(), None);
}

#[test]
fn continuation_path_hot_switches_the_file() {
    let (fixture, first, _) = two_sessions("continuation");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    let snapshot = settle(&mut tracker);
    assert_eq!(tracker.active_path(), Some(real(&first).as_path()));
    assert_eq!(snapshot.output_tokens, 600);
    let generation = tracker.generation();

    let second = fixture.write_log(
        &format!("rollout-2026-12-20T11-00-00-{A}_{SUFFIX}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(20_000, 1_050, 450)],
    );
    assert_eq!(settle(&mut tracker).output_tokens, 600);
    fixture.set_rollout_path(A, Some(&second));
    append(&first, &turn_lines("turn-1", A, 50_000, 5_000, 4_400));
    let snapshot = settle(&mut tracker);
    assert_eq!(tracker.active_path(), Some(real(&second).as_path()));
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert_eq!(snapshot.output_tokens, 1_050);
    assert!(tracker.generation() > generation);
}

#[test]
fn waits_when_the_log_is_missing_then_loads_it() {
    let fixture = Fixture::new("waiting");
    let missing = fixture
        .layout
        .sessions
        .join("2026")
        .join("12")
        .join("20")
        .join(format!("rollout-{A}.jsonl"));
    fixture.add_thread(A, Some(&missing), 1_600, "vscode", 1_000);
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);

    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert!(snapshot.waiting);
    assert_eq!(snapshot.total_tokens, 0);
    assert!(snapshot.warnings.iter().any(|w| w == "rollout-missing"));
    assert_eq!(
        snapshot.status_text().as_deref(),
        Some("等待会话 aaaaaaaa… 的 token 数据")
    );

    let log = fixture.write_log(
        &format!("rollout-{A}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    let snapshot = settle(&mut tracker);
    assert!(!snapshot.waiting);
    assert_eq!(snapshot.total_tokens, 1_600);
    assert_eq!(tracker.active_path(), Some(real(&log).as_path()));
    assert!(snapshot.warnings.iter().all(|w| w != "rollout-missing"));
}

#[test]
fn tokens_used_is_a_total_only_baseline() {
    let fixture = Fixture::new("baseline");
    let mut text = common::session_meta(A, "Codex Desktop", "\"vscode\"");
    text.push('\n');
    text.push_str(r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-0"}}"#);
    text.push('\n');
    let log = fixture
        .layout
        .sessions
        .join("2026")
        .join("12")
        .join("20")
        .join(format!("rollout-{A}.jsonl"));
    fs::write(&log, text).unwrap();
    fixture.add_thread(A, Some(&log), 12_345, "vscode", 1_000);
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);

    let snapshot = settle(&mut tracker);
    assert!(snapshot.total_only);
    assert_eq!(snapshot.total_tokens, 12_345);
    assert_eq!(snapshot.baseline_source, "state-db");
    assert_eq!(snapshot.tps, None);
    assert_eq!(
        snapshot.capsule_variants()[0],
        "⚡ -- tok/s · 12.3K tok · Cache --"
    );
}

#[test]
fn verbatim_prefix_and_missing_database_path_are_handled() {
    let fixture = Fixture::new("verbatim");
    let log = fixture.write_log(
        &format!("rollout-2026-12-20T10-00-00-{A}_{SUFFIX}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    fixture.add_thread(A, Some(&log), 1_600, "vscode", 1_000);
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.output_tokens, 600);
    assert_eq!(tracker.active_path(), Some(real(&log).as_path()));
    let generation = tracker.generation();

    let verbatim = PathBuf::from(format!(r"\\?\{}", log.display()));
    fixture.set_rollout_path(A, Some(&verbatim));
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.output_tokens, 600);
    assert!(!snapshot.waiting);
    assert_eq!(tracker.generation(), generation);

    fixture.set_rollout_path(A, None);
    let snapshot = settle(&mut tracker);
    assert!(!snapshot.waiting);
    assert_eq!(snapshot.output_tokens, 600);
    assert_eq!(tracker.active_path(), Some(real(&log).as_path()));
    assert_eq!(
        find_rollout_by_name(&fixture.layout.sessions, A, true),
        Some(real(&log))
    );
    assert_eq!(
        find_rollout_by_name(&fixture.layout.sessions, SUFFIX, true),
        None
    );
}

#[test]
fn route_change_is_noticed_within_one_second() {
    let (fixture, _, _) = two_sessions("timing");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::default());
    assert_eq!(tracker.tick().unwrap().thread_id.as_deref(), Some(A));

    fixture.set_route(&route(B));
    let started = Instant::now();
    let mut events = Vec::new();
    while tracker.snapshot().thread_id.as_deref() != Some(B) {
        events.extend(tracker.tick());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "route change was not noticed"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(events.last().unwrap().source, SOURCE_DESKTOP_ROUTE);
}

#[test]
fn hidden_mode_slows_down_route_checks_with_an_injected_clock() {
    let (fixture, _, _) = two_sessions("hidden");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::default());
    let start = Instant::now();
    assert_eq!(
        tracker.tick_at(start).unwrap().thread_id.as_deref(),
        Some(A)
    );

    tracker.set_foreground(false);
    fixture.set_route(&route(B));
    tracker.tick_at(start + Duration::from_millis(100));
    tracker.tick_at(start + Duration::from_millis(1_900));
    assert_eq!(tracker.snapshot().thread_id.as_deref(), Some(A));
    tracker.tick_at(start + Duration::from_millis(2_100));
    assert_eq!(tracker.snapshot().thread_id.as_deref(), Some(B));

    tracker.set_foreground(true);
    fixture.set_route(&route(A));
    tracker.tick_at(start + Duration::from_millis(2_300));
    tracker.tick_at(start + Duration::from_millis(2_500));
    assert_eq!(tracker.snapshot().thread_id.as_deref(), Some(B));
    tracker.tick_at(start + Duration::from_millis(2_700));
    assert_eq!(tracker.snapshot().thread_id.as_deref(), Some(A));
}

#[test]
fn explicit_root_is_isolated_from_the_environment() {
    let (fixture, log_a, _) = two_sessions("isolated");
    fixture.set_route(&route(A));
    assert_eq!(
        settle(&mut fixture.tracker(None, PollIntervals::IMMEDIATE))
            .thread_id
            .as_deref(),
        Some(A)
    );

    let other = std::env::temp_dir().join(format!(
        "codex-statusbar-rs-session-{}-isolated-other",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&other);
    fs::create_dir_all(&other).unwrap();

    let mut tracker = SessionTracker::new(
        Layout::from_root(other.clone()),
        None,
        PollIntervals::IMMEDIATE,
    );
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_NONE);
    assert_eq!(snapshot.thread_id, None);
    assert_eq!(snapshot.total_tokens, 0);
    assert!(tracker.active_path().is_none());

    let layout = Layout::resolve(Some(&other));
    assert_eq!(layout.root, other);
    assert!(!layout.global_db.exists());
    assert!(!layout.sessions.join(log_a.file_name().unwrap()).exists());
    let _ = fs::remove_dir_all(&layout.root);
}

#[test]
fn headless_runner_reports_the_final_state() {
    let (fixture, _, _) = two_sessions("headless");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    let mut seen = Vec::new();
    let snapshot = run_headless(
        &mut tracker,
        Some(Duration::from_millis(300)),
        Duration::from_millis(50),
        |snapshot| seen.push(snapshot.thread_id.clone()),
    );
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.diagnostic_block().lines().count(), 21);
    assert!(!seen.is_empty());
}

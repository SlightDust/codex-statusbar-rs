mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use codex_statusbar_rs::metrics::MetricsSnapshot;
use codex_statusbar_rs::route::{
    PollIntervals, SOURCE_DESKTOP_ROUTE, SOURCE_FORCED, SOURCE_NONE, SOURCE_SQLITE_FALLBACK,
};
use codex_statusbar_rs::session::SessionTracker;
use codex_statusbar_rs::sqlite::{Connection, OpenMode};
use common::{
    A, B, E, Fixture, G, GUARDIAN, SUFFIX, append, append_raw, log_text, real, route, settle,
    thread_insert, turn_lines, two_sessions,
};

const MS: Duration = Duration::from_millis(1);

fn grace_intervals() -> PollIntervals {
    PollIntervals {
        route_grace: 1_500 * MS,
        ..PollIntervals::IMMEDIATE
    }
}

fn advance(tracker: &mut SessionTracker, at: Instant) -> MetricsSnapshot {
    tracker.tick_at(at);
    tracker.snapshot()
}

#[test]
fn untrusted_or_mismatched_logs_are_rejected() {
    let fixture = Fixture::new("untrusted");
    let sessions = fixture.layout.sessions.clone();
    let outside = fixture.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    let outside_log = outside.join(format!("rollout-{B}.jsonl"));
    fs::write(
        &outside_log,
        log_text(B, "Codex Desktop", "\"vscode\"", &[(1_000, 600, 600)]),
    )
    .unwrap();
    let link = sessions.join("link");
    let status = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .status()
        .expect("cmd.exe is required to create a junction");
    assert!(status.success(), "failed to create a junction for the test");
    let escaped = sessions
        .join("2026")
        .join("12")
        .join("20")
        .join("..")
        .join("..")
        .join("..")
        .join("..")
        .join("outside")
        .join(format!("rollout-{B}.jsonl"));
    let mismatched = fixture.write_log(
        &format!("rollout-{B}.jsonl"),
        E,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    let via_link = link.join(format!("rollout-{B}.jsonl"));
    let candidates = [
        outside_log.as_path(),
        via_link.as_path(),
        escaped.as_path(),
        mismatched.as_path(),
    ];
    for candidate in candidates {
        fixture
            .state_writer()
            .execute(&format!("DELETE FROM threads WHERE id = '{B}'"))
            .unwrap();
        fixture.add_thread(B, Some(candidate), 1_600, "vscode", 2_000);
        fixture.set_route(&route(B));
        let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
        let snapshot = settle(&mut tracker);
        assert_eq!(snapshot.thread_id.as_deref(), Some(B));
        assert!(snapshot.waiting, "an untrusted log must not be loaded");
        assert_eq!(tracker.active_path(), None);
        assert!(snapshot.warnings.iter().any(|w| w == "rollout-missing"));
    }

    let guardian = fixture.write_log(
        &format!("rollout-{G}.jsonl"),
        G,
        "Codex Desktop",
        GUARDIAN,
        &[(1_000, 600, 600)],
    );
    fixture.add_thread(G, Some(&guardian), 1_600, "vscode", 3_000);
    fixture.set_route(&route(G));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    let snapshot = settle(&mut tracker);
    assert!(snapshot.waiting);
    assert_eq!(tracker.active_path(), None);

    let mut tracker = fixture.tracker(Some(G), PollIntervals::IMMEDIATE);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_FORCED);
    assert_eq!(snapshot.thread_id.as_deref(), Some(G));
    assert_eq!(snapshot.output_tokens, 600);
}

#[test]
fn locked_databases_keep_the_last_valid_state() {
    let (fixture, log_a, _) = two_sessions("locked");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, grace_intervals());
    let start = Instant::now();
    assert_eq!(
        tracker.tick_at(start).unwrap().thread_id.as_deref(),
        Some(A)
    );

    let route_lock =
        Connection::open(&fixture.layout.global_db, OpenMode::ReadWriteCreate).unwrap();
    route_lock.execute("BEGIN EXCLUSIVE").unwrap();
    let snapshot = advance(&mut tracker, start + 100 * MS);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.output_tokens, 600);
    assert!(snapshot.warnings.iter().any(|w| w == "sqlite-busy"));
    assert_eq!(
        advance(&mut tracker, start + 1_400 * MS)
            .thread_id
            .as_deref(),
        Some(A)
    );
    route_lock.execute("ROLLBACK").unwrap();
    drop(route_lock);
    let snapshot = advance(&mut tracker, start + 1_600 * MS);
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert!(snapshot.warnings.iter().all(|w| w != "sqlite-busy"));

    let state_lock = fixture.state_writer();
    state_lock.execute("BEGIN EXCLUSIVE").unwrap();
    append(&log_a, &turn_lines("turn-1", A, 6_000, 1_500, 900));
    let snapshot = advance(&mut tracker, start + 1_800 * MS);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.output_tokens, 1_500);
    assert!(snapshot.warnings.iter().any(|w| w == "sqlite-busy"));
    state_lock.execute("ROLLBACK").unwrap();
    drop(state_lock);
    let snapshot = advance(&mut tracker, start + 2_000 * MS);
    assert_eq!(snapshot.output_tokens, 1_500);
    assert!(snapshot.warnings.iter().all(|w| w != "sqlite-busy"));
}

#[test]
fn transient_route_loss_keeps_the_last_target_for_a_grace_period() {
    let (fixture, _, _) = two_sessions("grace");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, grace_intervals());
    let start = Instant::now();
    assert_eq!(
        tracker.tick_at(start).unwrap().thread_id.as_deref(),
        Some(A)
    );

    fixture.set_route(r#""/new""#);
    for offset in [500, 1_000, 1_900] {
        assert_eq!(
            advance(&mut tracker, start + offset * MS)
                .thread_id
                .as_deref(),
            Some(A),
            "target dropped at +{offset} ms"
        );
    }
    let snapshot = advance(&mut tracker, start + 2_100 * MS);
    assert_eq!(snapshot.source, SOURCE_NONE);
    assert_eq!(snapshot.thread_id, None);
    assert!(snapshot.waiting);

    fixture.set_route(&route(B));
    assert_eq!(
        advance(&mut tracker, start + 2_200 * MS)
            .thread_id
            .as_deref(),
        Some(B)
    );
    fixture.set_route(r#""/new""#);
    for offset in [2_300, 3_700] {
        assert_eq!(
            advance(&mut tracker, start + offset * MS)
                .thread_id
                .as_deref(),
            Some(B),
            "the grace period must restart after a valid route at +{offset} ms"
        );
    }
    let snapshot = advance(&mut tracker, start + 3_900 * MS);
    assert_eq!(snapshot.thread_id, None);

    fixture.set_route(&route(A));
    assert_eq!(
        advance(&mut tracker, start + 4_000 * MS)
            .thread_id
            .as_deref(),
        Some(A)
    );
    fixture.set_route_rows(&[]);
    assert_eq!(
        advance(&mut tracker, start + 4_100 * MS)
            .thread_id
            .as_deref(),
        Some(A)
    );
    assert_eq!(
        advance(&mut tracker, start + 5_500 * MS)
            .thread_id
            .as_deref(),
        Some(A)
    );
    let snapshot = advance(&mut tracker, start + 5_700 * MS);
    assert_eq!(snapshot.source, SOURCE_SQLITE_FALLBACK);
    assert_eq!(snapshot.thread_id.as_deref(), Some(B));
}

#[test]
fn half_line_append_is_not_counted_until_complete() {
    let (fixture, log_a, _) = two_sessions("half-line");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    assert_eq!(settle(&mut tracker).output_tokens, 600);
    let generation = tracker.generation();

    let lines = turn_lines("turn-1", A, 6_000, 1_500, 900);
    let split = lines[1].len() / 2;
    append_raw(&log_a, &format!("{}\n", lines[0]));
    append_raw(&log_a, &lines[1][..split]);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.turn_id.as_deref(), Some("turn-1"));
    assert!(snapshot.streaming);
    assert_eq!(snapshot.output_tokens, 600);
    assert_eq!(tracker.generation(), generation);

    append_raw(&log_a, &format!("{}\n", &lines[1][split..]));
    for line in &lines[2..] {
        append_raw(&log_a, &format!("{line}\n"));
    }
    let snapshot = settle(&mut tracker);
    assert!(!snapshot.streaming);
    assert_eq!(snapshot.output_tokens, 1_500);
    assert_eq!(snapshot.total_tokens, 7_500);
    assert_eq!(tracker.generation(), generation);
}

#[test]
fn wal_only_writes_are_visible_to_the_reader() {
    let fixture = Fixture::new_wal("wal");
    let log_a = fixture.write_log(
        &format!("rollout-{A}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    let log_b = fixture.write_log(
        &format!("rollout-{B}.jsonl"),
        B,
        "Codex Desktop",
        "\"vscode\"",
        &[(5_000, 4_500, 4_500)],
    );
    fixture.add_thread(A, Some(&log_a), 1_600, "vscode", 1_000);
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    assert_eq!(settle(&mut tracker).thread_id.as_deref(), Some(A));

    let writer = fixture.state_writer();
    writer.execute("PRAGMA wal_autocheckpoint = 0").unwrap();
    writer
        .execute(&thread_insert(B, Some(&log_b), 9_500, "vscode", 2_000))
        .unwrap();
    let wal = fixture.layout.state_db.with_extension("sqlite-wal");
    assert!(wal.metadata().map_or(0, |meta| meta.len()) > 0);

    fixture.set_route(&route(B));
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(B));
    assert_eq!(tracker.active_path(), Some(real(&log_b).as_path()));
    assert_eq!(snapshot.output_tokens, 4_500);
    assert!(snapshot.warnings.iter().all(|w| !w.starts_with("sqlite")));
}

#[test]
fn diagnostics_never_leak_paths_or_titles() {
    let (fixture, _, _) = two_sessions("privacy");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    let snapshot = settle(&mut tracker);
    let block = snapshot.diagnostic_block();
    let rows = snapshot
        .detail_rows()
        .iter()
        .map(|(label, value)| format!("{label}: {value}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(block.contains("aaaaaaaa"));
    for text in [&block, &rows] {
        assert!(!text.contains(A));
        assert!(!text.contains(".jsonl"));
        assert!(!text.contains("TITLE-MARKER"));
        assert!(!text.contains(&fixture.root.display().to_string()));
        assert!(!text.contains('\\'));
        assert!(!text.contains("Codex Desktop"));
    }

    tracker.set_pinned_thread(Some(E.to_owned()));
    let snapshot = settle(&mut tracker);
    assert_eq!(
        snapshot.status_text().as_deref(),
        Some("等待会话 eeeeeeee… 的 token 数据")
    );
    let block = snapshot.diagnostic_block();
    assert!(block.contains("rollout-missing"));
    assert!(!block.contains(E));
}

#[test]
fn missing_state_columns_still_allow_route_following() {
    let fixture = Fixture::new("drift");
    let log_a = fixture.write_log(
        &format!("rollout-{A}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    let writer = fixture.state_writer();
    writer.execute("DROP TABLE threads").unwrap();
    writer
        .execute(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT NOT NULL, \
             tokens_used INTEGER NOT NULL DEFAULT 0, source TEXT NOT NULL)",
        )
        .unwrap();
    drop(writer);
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.source, SOURCE_DESKTOP_ROUTE);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(tracker.active_path(), Some(real(&log_a).as_path()));
    assert_eq!(snapshot.output_tokens, 600);
    assert_eq!(snapshot.baseline_source, "rollout-tail");
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w == "sqlite-prepare-failed")
    );

    fixture.set_route_rows(&[]);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert!(!snapshot.waiting);
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w == "sqlite-prepare-failed")
    );
}

#[test]
fn an_empty_or_missing_state_database_falls_back_to_name_search() {
    let fixture = Fixture::new("empty-state");
    let log_b = fixture.write_log(
        &format!("rollout-{B}.jsonl"),
        B,
        "Codex Desktop",
        "\"vscode\"",
        &[(5_000, 4_500, 4_500)],
    );
    let log_a = fixture.write_log(
        &format!("rollout-{A}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    fixture.set_route(&route(B));
    fs::remove_file(&fixture.layout.state_db).unwrap();
    fs::write(&fixture.layout.state_db, b"").unwrap();
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(B));
    assert_eq!(tracker.active_path(), Some(real(&log_b).as_path()));
    assert_eq!(snapshot.output_tokens, 4_500);
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w == "sqlite-prepare-failed")
    );

    fs::remove_file(&fixture.layout.state_db).unwrap();
    fixture.set_route(&route(A));
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(tracker.active_path(), Some(real(&log_a).as_path()));
    assert_eq!(snapshot.output_tokens, 600);
    assert!(snapshot.warnings.iter().any(|w| w == "state-db-missing"));
}

fn touch(path: &Path, before: Duration) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - before).unwrap();
}

#[test]
fn name_search_is_bounded_and_prefers_the_newest_continuation() {
    let fixture = Fixture::new("search");
    let listed = fixture
        .layout
        .sessions
        .join("2026")
        .join("12")
        .join("20")
        .join(format!("rollout-{A}.jsonl"));
    fixture.add_thread(A, Some(&listed), 1_600, "vscode", 1_000);
    fixture.set_route(&route(A));
    let intervals = PollIntervals {
        search: Duration::from_secs(1),
        ..PollIntervals::IMMEDIATE
    };
    let mut tracker = fixture.tracker(None, intervals);
    let snapshot = settle(&mut tracker);
    assert!(snapshot.waiting);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(tracker.active_path(), None);

    let started = Instant::now();
    let older = fixture.write_log(
        &format!("rollout-2026-12-20T10-00-00-{A}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    touch(&older, Duration::from_secs(3_600));
    let newest = fixture.write_log(
        &format!("rollout-2026-12-20T11-00-00-{A}_{SUFFIX}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(20_000, 1_050, 450)],
    );
    tracker.tick();
    assert_eq!(
        tracker.active_path(),
        None,
        "the sessions directory must not be rescanned on every poll"
    );

    let mut found = None;
    while found.is_none() {
        tracker.tick();
        found = tracker.active_path().map(Path::to_path_buf);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the name search was not retried"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(found, Some(real(&newest)));
    let snapshot = tracker.snapshot();
    assert_eq!(snapshot.output_tokens, 1_050);
    assert_eq!(snapshot.baseline_source, "rollout-tail");
}

#[test]
fn a_broken_database_path_keeps_the_current_log() {
    let (fixture, log_a, _) = two_sessions("broken-path");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    settle(&mut tracker);
    let generation = tracker.generation();

    let missing = fixture
        .layout
        .sessions
        .join("2026")
        .join("12")
        .join("20")
        .join(format!("rollout-{A}_{E}.jsonl"));
    fixture.set_rollout_path(A, Some(&missing));
    append(&log_a, &turn_lines("turn-1", A, 6_000, 1_500, 900));
    let snapshot = settle(&mut tracker);
    assert_eq!(tracker.active_path(), Some(real(&log_a).as_path()));
    assert!(!snapshot.waiting);
    assert_eq!(snapshot.output_tokens, 1_500);
    assert_eq!(tracker.generation(), generation);

    fixture
        .state_writer()
        .execute(&format!("DELETE FROM threads WHERE id = '{A}'"))
        .unwrap();
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.output_tokens, 1_500);
    assert_eq!(tracker.generation(), generation);
}

#[test]
fn a_rewritten_log_is_reinitialized_without_stale_numbers() {
    let (fixture, log_a, _) = two_sessions("rewritten");
    fixture.set_route(&route(A));
    let mut tracker = fixture.tracker(None, PollIntervals::IMMEDIATE);
    assert_eq!(settle(&mut tracker).output_tokens, 600);
    let generation = tracker.generation();

    fs::write(
        &log_a,
        log_text(A, "Codex Desktop", "\"vscode\"", &[(2_000, 300, 300)]),
    )
    .unwrap();
    let snapshot = settle(&mut tracker);
    assert_eq!(snapshot.thread_id.as_deref(), Some(A));
    assert_eq!(snapshot.output_tokens, 300);
    assert_eq!(snapshot.total_tokens, 2_300);
    assert_eq!(tracker.generation(), generation);
    assert!(snapshot.warnings.iter().all(|w| w != "rollout-unreadable"));
}

#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use codex_statusbar_rs::metrics::MetricsSnapshot;
use codex_statusbar_rs::route::{Layout, PollIntervals};
use codex_statusbar_rs::session::SessionTracker;
use codex_statusbar_rs::sqlite::{Connection, OpenMode};

pub const A: &str = "aaaaaaaa-1111-7111-8111-111111111111";
pub const B: &str = "bbbbbbbb-2222-7222-8222-222222222222";
pub const E: &str = "eeeeeeee-5555-7555-8555-555555555555";
pub const G: &str = "cccccccc-3333-7333-8333-333333333333";
pub const SUFFIX: &str = "dddddddd-4444-7444-8444-444444444444";
pub const GUARDIAN: &str = r#"{"subagent":{"other":"guardian"}}"#;
const OWNER: &str = "electron-owner-atoms:owner";

pub fn sql_text(path: Option<&Path>) -> String {
    path.map_or(String::new(), |path| {
        path.display().to_string().replace('\'', "''")
    })
}

pub struct Fixture {
    pub root: PathBuf,
    pub layout: Layout,
}

impl Fixture {
    pub fn new(name: &str) -> Self {
        Self::build(name, false)
    }

    pub fn new_wal(name: &str) -> Self {
        Self::build(name, true)
    }

    fn build(name: &str, wal: bool) -> Self {
        let root = std::env::temp_dir().join(format!(
            "codex-statusbar-rs-session-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let day = root.join("sessions").join("2026").join("12").join("20");
        fs::create_dir_all(&day).unwrap();
        let layout = Layout::from_root(root.clone());
        let state = Connection::open(&layout.state_db, OpenMode::ReadWriteCreate).unwrap();
        state
            .execute(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT NOT NULL, title TEXT, \
                 tokens_used INTEGER NOT NULL DEFAULT 0, source TEXT NOT NULL, originator TEXT, \
                 archived INTEGER NOT NULL DEFAULT 0, recency_at_ms INTEGER NOT NULL DEFAULT 0)",
            )
            .unwrap();
        if wal {
            state.execute("PRAGMA journal_mode=WAL").unwrap();
        }
        drop(state);
        Connection::open(&layout.global_db, OpenMode::ReadWriteCreate)
            .unwrap()
            .execute(
                "CREATE TABLE settings (scope TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, \
                 PRIMARY KEY (scope, key)) WITHOUT ROWID",
            )
            .unwrap();
        Self { root, layout }
    }

    pub fn tracker(&self, forced: Option<&str>, intervals: PollIntervals) -> SessionTracker {
        SessionTracker::new(self.layout.clone(), forced.map(str::to_owned), intervals)
    }

    pub fn state_writer(&self) -> Connection {
        Connection::open(&self.layout.state_db, OpenMode::ReadWriteCreate).unwrap()
    }

    pub fn write_log(
        &self,
        name: &str,
        thread_id: &str,
        originator: &str,
        source: &str,
        turns: &[(i64, i64, i64)],
    ) -> PathBuf {
        let path = self
            .layout
            .sessions
            .join("2026")
            .join("12")
            .join("20")
            .join(name);
        fs::write(&path, log_text(thread_id, originator, source, turns)).unwrap();
        path
    }

    pub fn add_thread(
        &self,
        thread_id: &str,
        rollout_path: Option<&Path>,
        tokens_used: i64,
        source: &str,
        recency: i64,
    ) {
        self.state_writer()
            .execute(&thread_insert(
                thread_id,
                rollout_path,
                tokens_used,
                source,
                recency,
            ))
            .unwrap();
    }

    pub fn set_rollout_path(&self, thread_id: &str, rollout_path: Option<&Path>) {
        self.state_writer()
            .execute(&format!(
                "UPDATE threads SET rollout_path = '{}' WHERE id = '{thread_id}'",
                sql_text(rollout_path)
            ))
            .unwrap();
    }

    pub fn set_route(&self, value: &str) {
        Connection::open(&self.layout.global_db, OpenMode::ReadWriteCreate)
            .unwrap()
            .execute(&format!(
                "INSERT OR REPLACE INTO settings (scope, key, value) VALUES ('{OWNER}', 'desktop-last-route-v1', '{value}')"
            ))
            .unwrap();
    }

    pub fn set_route_rows(&self, rows: &[(&str, &str)]) {
        let connection =
            Connection::open(&self.layout.global_db, OpenMode::ReadWriteCreate).unwrap();
        connection
            .execute("DELETE FROM settings WHERE key = 'desktop-last-route-v1'")
            .unwrap();
        for (scope, value) in rows {
            connection
                .execute(&format!(
                    "INSERT INTO settings (scope, key, value) VALUES ('{scope}', 'desktop-last-route-v1', '{value}')"
                ))
                .unwrap();
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub fn route(thread_id: &str) -> String {
    format!(r#""/local/{thread_id}""#)
}

pub fn thread_insert(
    thread_id: &str,
    rollout_path: Option<&Path>,
    tokens_used: i64,
    source: &str,
    recency: i64,
) -> String {
    format!(
        "INSERT INTO threads (id, rollout_path, title, tokens_used, source, originator, archived, recency_at_ms) \
         VALUES ('{thread_id}', '{}', 'TITLE-MARKER-{thread_id}', {tokens_used}, '{source}', 'Codex Desktop', 0, {recency})",
        sql_text(rollout_path)
    )
}

pub fn two_sessions(name: &str) -> (Fixture, PathBuf, PathBuf) {
    let fixture = Fixture::new(name);
    let log_a = fixture.write_log(
        &format!("rollout-2026-12-20T10-00-00-{A}.jsonl"),
        A,
        "Codex Desktop",
        "\"vscode\"",
        &[(1_000, 600, 600)],
    );
    let log_b = fixture.write_log(
        &format!("rollout-2026-12-20T11-00-00-{B}.jsonl"),
        B,
        "Codex Desktop",
        "\"vscode\"",
        &[(5_000, 4_500, 4_500)],
    );
    fixture.add_thread(A, Some(&log_a), 1_600, "vscode", 1_000);
    fixture.add_thread(B, Some(&log_b), 9_500, "vscode", 2_000);
    (fixture, log_a, log_b)
}

pub fn session_meta(thread_id: &str, originator: &str, source: &str) -> String {
    format!(
        r#"{{"type":"session_meta","payload":{{"id":"{thread_id}","originator":"{originator}","source":{source}}}}}"#
    )
}

fn usage(input: i64, output: i64) -> String {
    format!(
        r#"{{"input_tokens":{input},"cached_input_tokens":{},"output_tokens":{output},"total_tokens":{}}}"#,
        input / 2,
        input + output
    )
}

pub fn turn_lines(
    turn: &str,
    thread_id: &str,
    input: i64,
    cumulative_output: i64,
    turn_output: i64,
) -> Vec<String> {
    let cumulative = usage(input, cumulative_output);
    let response = usage(1_000, turn_output);
    vec![
        format!(r#"{{"type":"event_msg","payload":{{"type":"task_started","turn_id":"{turn}"}}}}"#),
        format!(
            r#"{{"type":"event_msg","payload":{{"type":"item_completed","thread_id":"{thread_id}","turn_id":"{turn}","item":{{"type":"Reasoning"}},"started_at_ms":1000,"completed_at_ms":3000}}}}"#
        ),
        format!(
            r#"{{"type":"token_usage_record","payload":{{"thread_id":"{thread_id}","turn_id":"{turn}","response_id":"resp-{turn}","usage":{response},"turn_token_usage":{cumulative},"thread_token_usage":{cumulative}}}}}"#
        ),
        format!(
            r#"{{"type":"event_msg","payload":{{"type":"task_complete","turn_id":"{turn}","duration_ms":9000,"time_to_first_token_ms":1200}}}}"#
        ),
    ]
}

pub fn log_text(
    thread_id: &str,
    originator: &str,
    source: &str,
    turns: &[(i64, i64, i64)],
) -> String {
    let mut lines = vec![session_meta(thread_id, originator, source)];
    for (index, (input, cumulative_output, turn_output)) in turns.iter().enumerate() {
        lines.extend(turn_lines(
            &format!("turn-{index}"),
            thread_id,
            *input,
            *cumulative_output,
            *turn_output,
        ));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

pub fn settle(tracker: &mut SessionTracker) -> MetricsSnapshot {
    for _ in 0..4 {
        tracker.tick();
    }
    tracker.snapshot()
}

pub fn append(path: &Path, lines: &[String]) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    for line in lines {
        file.write_all(line.as_bytes()).unwrap();
        file.write_all(b"\n").unwrap();
    }
}

pub fn append_raw(path: &Path, text: &str) {
    fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

pub fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap()
}

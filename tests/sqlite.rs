use std::fs;
use std::path::PathBuf;

use codex_statusbar_rs::sqlite::{Connection, OpenMode, SqliteError, api, libversion};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "codex-statusbar-rs-sqlite-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn system_winsqlite3_is_reachable() {
    assert!(api().is_ok());
    let version = libversion().unwrap();
    assert!(version.starts_with("3."), "unexpected version {version}");
}

#[test]
fn read_write_then_read_only_round_trip() {
    let dir = TempDir::new("roundtrip");
    let path = dir.file("state.sqlite");
    {
        let connection = Connection::open(&path, OpenMode::ReadWriteCreate).unwrap();
        connection
            .execute(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, tokens_used INTEGER NOT NULL DEFAULT 0)",
            )
            .unwrap();
        let insert = connection
            .prepare("INSERT INTO threads (id, rollout_path, tokens_used) VALUES (?1, ?2, 3)")
            .unwrap();
        insert.bind_text(1, "thread-一").unwrap();
        assert!(!insert.step().unwrap());
        insert.reset();
        insert.bind_text(1, "thread-2").unwrap();
        insert.bind_text(2, "C:\\logs\\rollout.jsonl").unwrap();
        assert!(!insert.step().unwrap());
    }

    let connection = Connection::open(&path, OpenMode::ReadOnly).unwrap();
    let query = connection
        .prepare("SELECT id, rollout_path, tokens_used FROM threads ORDER BY id")
        .unwrap();
    assert!(query.step().unwrap());
    assert_eq!(query.column_text(0).as_deref(), Some("thread-2"));
    assert_eq!(
        query.column_text(1).as_deref(),
        Some("C:\\logs\\rollout.jsonl")
    );
    assert_eq!(query.column_int64(2), 3);
    assert!(query.step().unwrap());
    assert_eq!(query.column_text(0).as_deref(), Some("thread-一"));
    assert_eq!(query.column_text(1), None);
    assert_eq!(query.column_int64(1), 0);
    assert!(!query.step().unwrap());

    let missing = connection
        .prepare("SELECT id FROM threads WHERE id = ?1")
        .unwrap();
    missing.bind_text(1, "nope").unwrap();
    assert!(!missing.step().unwrap());
}

#[test]
fn read_only_connection_refuses_writes() {
    let dir = TempDir::new("readonly");
    let path = dir.file("state.sqlite");
    {
        let connection = Connection::open(&path, OpenMode::ReadWriteCreate).unwrap();
        connection.execute("CREATE TABLE t (v INTEGER)").unwrap();
    }
    let connection = Connection::open(&path, OpenMode::ReadOnly).unwrap();
    let error = connection
        .execute("INSERT INTO t (v) VALUES (1)")
        .unwrap_err();
    assert_eq!(error, SqliteError::Step(8));
    assert_eq!(error.category(), "sqlite-query-failed");
}

#[test]
fn errors_are_reported_by_category() {
    let dir = TempDir::new("errors");
    let error = Connection::open(&dir.file("missing.sqlite"), OpenMode::ReadOnly).unwrap_err();
    assert_eq!(error.category(), "sqlite-open-failed");
    assert!(!error.is_busy());

    let connection =
        Connection::open(&dir.file("fresh.sqlite"), OpenMode::ReadWriteCreate).unwrap();
    assert_eq!(
        connection.prepare("SELECT nope FROM").unwrap_err(),
        SqliteError::Prepare(1)
    );
    assert_eq!(SqliteError::Step(5).category(), "sqlite-busy");
    assert!(SqliteError::Step(5 | 2 << 8).is_busy());
    assert_eq!(
        SqliteError::LibraryUnavailable.category(),
        "sqlite-unavailable"
    );
    assert_eq!(SqliteError::MissingSymbol.category(), "sqlite-unavailable");
}

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};

use crate::rollout::read_session_meta;
use crate::sqlite::{Connection, SqliteError, Statement};

pub const ROUTE_KEY: &str = "desktop-last-route-v1";
pub const SOURCE_NONE: &str = "none";
pub const SOURCE_FORCED: &str = "forced";
pub const SOURCE_PINNED: &str = "pinned";
pub const SOURCE_DESKTOP_ROUTE: &str = "desktop-route";
pub const SOURCE_SQLITE_FALLBACK: &str = "sqlite-fallback";
const RECENT_THREAD_LIMIT: usize = 8;
const MAX_SEARCH_ENTRIES: usize = 4096;
const MAX_SEARCH_DEPTH: usize = 8;
const SEARCH_BUDGET: Duration = Duration::from_millis(100);
const THREAD_COLUMNS: &str = "id, rollout_path, tokens_used, source, originator";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub root: PathBuf,
    pub sessions: PathBuf,
    pub state_db: PathBuf,
    pub global_db: PathBuf,
}

impl Layout {
    pub fn from_root(root: PathBuf) -> Self {
        Self {
            sessions: root.join("sessions"),
            state_db: root.join("state_5.sqlite"),
            global_db: root.join(".codex-global-state.sqlite"),
            root,
        }
    }

    pub fn resolve(explicit_root: Option<&Path>) -> Self {
        let root = explicit_root
            .map(Path::to_path_buf)
            .or_else(|| {
                std::env::var_os("CODEX_HOME")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| {
                std::env::var_os("USERPROFILE")
                    .map(PathBuf::from)
                    .unwrap_or_default()
                    .join(".codex")
            });
        Self::from_root(root)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollIntervals {
    pub route: Duration,
    pub route_hidden: Duration,
    pub record: Duration,
    pub record_hidden: Duration,
    pub search: Duration,
    pub route_grace: Duration,
}

impl Default for PollIntervals {
    fn default() -> Self {
        Self {
            route: Duration::from_millis(500),
            route_hidden: Duration::from_secs(2),
            record: Duration::from_millis(500),
            record_hidden: Duration::from_secs(2),
            search: Duration::from_secs(5),
            route_grace: Duration::from_millis(1500),
        }
    }
}

impl PollIntervals {
    pub const IMMEDIATE: Self = Self {
        route: Duration::ZERO,
        route_hidden: Duration::ZERO,
        record: Duration::ZERO,
        record_hidden: Duration::ZERO,
        search: Duration::ZERO,
        route_grace: Duration::ZERO,
    };
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadRecord {
    pub id: String,
    pub rollout_path: Option<String>,
    pub tokens_used: i64,
    pub source: Option<String>,
    pub originator: Option<String>,
}

impl ThreadRecord {
    fn from_row(statement: &Statement<'_>) -> Self {
        Self {
            id: statement.column_text(0).unwrap_or_default(),
            rollout_path: statement.column_text(1).filter(|path| !path.is_empty()),
            tokens_used: statement.column_int64(2),
            source: statement.column_text(3),
            originator: statement.column_text(4),
        }
    }

    pub fn is_subagent(&self) -> bool {
        is_subagent_source(self.source.as_deref().unwrap_or(""))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteValue {
    Local(String),
    Other,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteRead {
    Found(String),
    NonSession,
    NotFound,
    Ambiguous(Vec<String>),
    Failed(&'static str),
}

pub fn canonical_uuid(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return None;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let expected_dash = matches!(index, 8 | 13 | 18 | 23);
        let valid = if expected_dash {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        };
        if !valid {
            return None;
        }
    }
    Some(text.to_ascii_lowercase())
}

pub fn parse_route_value(value: &str) -> RouteValue {
    let Ok(json) = serde_json::from_str::<Value>(value) else {
        return RouteValue::Invalid;
    };
    let route = match &json {
        Value::String(route) => route.as_str(),
        Value::Object(fields) => match fields.get("route") {
            Some(Value::String(route)) => route.as_str(),
            _ => return RouteValue::Invalid,
        },
        _ => return RouteValue::Invalid,
    };
    match route.strip_prefix("/local/").and_then(canonical_uuid) {
        Some(thread_id) => RouteValue::Local(thread_id),
        None => RouteValue::Other,
    }
}

pub fn is_subagent_source(source: &str) -> bool {
    source.contains("subagent")
}

fn text_eq_ignore_case(left: &OsStr, right: &OsStr) -> bool {
    let left: Vec<u16> = left.encode_wide().collect();
    let right: Vec<u16> = right.encode_wide().collect();
    unsafe { CompareStringOrdinal(&left, &right, true) == CSTR_EQUAL }
}

fn components_eq(left: &[Component<'_>], right: &[Component<'_>]) -> bool {
    left.iter().zip(right).all(|(left, right)| {
        text_eq_ignore_case(OsStr::new(left.as_os_str()), OsStr::new(right.as_os_str()))
    })
}

pub fn same_path(left: &Path, right: &Path) -> bool {
    let left: Vec<Component<'_>> = left.components().collect();
    let right: Vec<Component<'_>> = right.components().collect();
    left.len() == right.len() && components_eq(&left, &right)
}

pub fn is_within(child: &Path, parent: &Path) -> bool {
    let child: Vec<Component<'_>> = child.components().collect();
    let parent: Vec<Component<'_>> = parent.components().collect();
    child.len() > parent.len() && components_eq(&child[..parent.len()], &parent)
}

pub fn normalize_path(raw: &str) -> Option<PathBuf> {
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let path = Path::new(raw);
    if !path.is_absolute() {
        return None;
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Some(normalized)
}

pub fn validate_rollout(
    sessions: &Path,
    path: &Path,
    thread_id: &str,
    require_desktop_root: bool,
) -> Option<PathBuf> {
    let sessions = fs::canonicalize(sessions).ok()?;
    let path = fs::canonicalize(path).ok()?;
    if !path.is_file() || !is_within(&path, &sessions) {
        return None;
    }
    let meta = read_session_meta(&path).ok()??;
    if !meta
        .id
        .as_deref()
        .is_some_and(|id| id.eq_ignore_ascii_case(thread_id))
    {
        return None;
    }
    if require_desktop_root && !meta.is_desktop_root() {
        return None;
    }
    Some(path)
}

pub fn rollout_name_matches(path: &Path, thread_id: &str) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if !name.to_ascii_lowercase().ends_with(".jsonl") {
        return false;
    }
    let thread_id = thread_id.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    name.contains(&format!("-{thread_id}.jsonl")) || name.contains(&format!("-{thread_id}_"))
}

pub fn find_rollout_by_name(
    sessions: &Path,
    thread_id: &str,
    require_desktop_root: bool,
) -> Option<PathBuf> {
    let deadline = Instant::now() + SEARCH_BUDGET;
    let mut visited = 0usize;
    let mut stack = vec![(sessions.to_path_buf(), 0usize)];
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    while let Some((directory, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_SEARCH_ENTRIES || Instant::now() > deadline {
                break;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                if depth < MAX_SEARCH_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !rollout_name_matches(&path, thread_id) {
                continue;
            }
            let Some(path) = validate_rollout(sessions, &path, thread_id, require_desktop_root)
            else {
                continue;
            };
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            if newest.as_ref().is_none_or(|(best, _)| modified > *best) {
                newest = Some((modified, path));
            }
        }
    }
    newest.map(|(_, path)| path)
}

pub fn read_route(connection: &Connection) -> Result<RouteRead, SqliteError> {
    let statement = connection.prepare(&format!(
        "SELECT scope, value FROM settings WHERE key = '{ROUTE_KEY}'"
    ))?;
    let mut locals: Vec<String> = Vec::new();
    let mut other = false;
    while statement.step()? {
        let Some(value) = statement.column_text(1) else {
            continue;
        };
        match parse_route_value(&value) {
            RouteValue::Local(thread_id) => {
                if !locals.contains(&thread_id) {
                    locals.push(thread_id);
                }
            }
            RouteValue::Other => other = true,
            RouteValue::Invalid => {}
        }
    }
    Ok(match locals.len() {
        1 => RouteRead::Found(locals.remove(0)),
        0 if other => RouteRead::NonSession,
        0 => RouteRead::NotFound,
        _ => RouteRead::Ambiguous(locals),
    })
}

pub fn read_thread(
    connection: &Connection,
    thread_id: &str,
) -> Result<Option<ThreadRecord>, SqliteError> {
    let statement = connection.prepare(&format!(
        "SELECT {THREAD_COLUMNS} FROM threads WHERE id = ?1"
    ))?;
    statement.bind_text(1, thread_id)?;
    Ok(if statement.step()? {
        Some(ThreadRecord::from_row(&statement))
    } else {
        None
    })
}

pub fn read_recent_threads(connection: &Connection) -> Result<Vec<ThreadRecord>, SqliteError> {
    let statement = connection.prepare(&format!(
        "SELECT {THREAD_COLUMNS} FROM threads WHERE archived = 0 AND source NOT LIKE '%subagent%' \
         ORDER BY recency_at_ms DESC LIMIT {RECENT_THREAD_LIMIT}"
    ))?;
    let mut records = Vec::new();
    while statement.step()? {
        records.push(ThreadRecord::from_row(&statement));
    }
    Ok(records)
}

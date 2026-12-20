use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::metrics::MetricsSnapshot;
use crate::rollout::{Poll, RolloutFile, RolloutStreamState};
use crate::route::{
    Layout, PollIntervals, RouteRead, SOURCE_DESKTOP_ROUTE, SOURCE_FORCED, SOURCE_NONE,
    SOURCE_PINNED, SOURCE_SQLITE_FALLBACK, ThreadRecord, canonical_uuid, find_rollout_by_name,
    normalize_path, read_recent_threads, read_route, read_thread, same_path, validate_rollout,
};
use crate::sqlite::{Connection, OpenMode};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    thread_id: String,
    source: &'static str,
}

struct ActiveSession {
    thread_id: String,
    source: &'static str,
    path: PathBuf,
    listed_path: PathBuf,
    file: RolloutFile,
    state: RolloutStreamState,
    tokens_used: i64,
    baseline: &'static str,
    rejected: bool,
    rejected_stamp: Option<(u64, Option<SystemTime>)>,
    rejected_retry_at: Option<Instant>,
}

const REJECTED_RETRY_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
struct Status {
    route: Option<&'static str>,
    state: Option<&'static str>,
    rollout: Option<&'static str>,
}

fn baseline_for(state: &mut RolloutStreamState, tokens_used: i64) -> &'static str {
    if state.has_rollout_usage() {
        "rollout-tail"
    } else if state.apply_state_database_baseline(tokens_used) {
        "state-db"
    } else {
        "none"
    }
}

fn due(now: Instant, last: Option<Instant>, interval: Duration) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= interval)
}

fn file_stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()))
}

pub struct SessionTracker {
    layout: Layout,
    intervals: PollIntervals,
    forced_thread: Option<String>,
    pinned: Option<String>,
    foreground: bool,
    target: Option<Target>,
    active: Option<ActiveSession>,
    last_route_check: Option<Instant>,
    last_record_check: Option<Instant>,
    last_search: Option<Instant>,
    unroute_since: Option<Instant>,
    status: Status,
    generation: u64,
    last_snapshot: Option<MetricsSnapshot>,
}

impl SessionTracker {
    pub fn new(layout: Layout, forced_thread: Option<String>, intervals: PollIntervals) -> Self {
        Self {
            layout,
            intervals,
            forced_thread: forced_thread
                .map(|thread_id| canonical_uuid(&thread_id).unwrap_or(thread_id)),
            pinned: None,
            foreground: true,
            target: None,
            active: None,
            last_route_check: None,
            last_record_check: None,
            last_search: None,
            unroute_since: None,
            status: Status::default(),
            generation: 0,
            last_snapshot: None,
        }
    }

    pub fn set_foreground(&mut self, foreground: bool) {
        self.foreground = foreground;
    }

    pub fn pinned_thread(&self) -> Option<&str> {
        self.pinned.as_deref()
    }

    pub fn set_pinned_thread(&mut self, thread_id: Option<String>) {
        self.pinned = thread_id
            .filter(|thread_id| !thread_id.is_empty())
            .map(|thread_id| canonical_uuid(&thread_id).unwrap_or(thread_id));
        self.last_route_check = None;
    }

    pub fn pin_current(&mut self) -> bool {
        let Some(thread_id) = self.target.as_ref().map(|target| target.thread_id.clone()) else {
            return false;
        };
        self.set_pinned_thread(Some(thread_id));
        true
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.active.as_ref().map(|active| active.path.as_path())
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn route_interval(&self) -> Duration {
        if self.foreground {
            self.intervals.route
        } else {
            self.intervals.route_hidden
        }
    }

    fn record_interval(&self) -> Duration {
        if self.foreground {
            self.intervals.record
        } else {
            self.intervals.record_hidden
        }
    }

    pub fn tick(&mut self) -> Option<MetricsSnapshot> {
        self.tick_at(Instant::now())
    }

    pub fn tick_at(&mut self, now: Instant) -> Option<MetricsSnapshot> {
        if due(now, self.last_route_check, self.route_interval()) {
            self.last_route_check = Some(now);
            self.refresh_target(now);
        }
        self.refresh_active(now);
        self.poll_rollout(now);
        let snapshot = self.snapshot();
        if self.last_snapshot.as_ref() == Some(&snapshot) {
            return None;
        }
        self.last_snapshot = Some(snapshot.clone());
        Some(snapshot)
    }

    fn set_target(&mut self, thread_id: String, source: &'static str) -> bool {
        if let Some(target) = self.target.as_mut()
            && target.thread_id == thread_id
        {
            target.source = source;
            return false;
        }
        self.target = Some(Target { thread_id, source });
        self.active = None;
        self.last_record_check = None;
        self.status.rollout = None;
        self.generation += 1;
        true
    }

    fn clear_target(&mut self) {
        if self.target.take().is_some() {
            self.active = None;
            self.status.rollout = None;
            self.generation += 1;
        }
    }

    fn refresh_target(&mut self, now: Instant) {
        let bypass = self
            .forced_thread
            .clone()
            .map(|thread_id| (thread_id, SOURCE_FORCED))
            .or_else(|| {
                self.pinned
                    .clone()
                    .map(|thread_id| (thread_id, SOURCE_PINNED))
            });
        if let Some((thread_id, source)) = bypass {
            self.status.route = None;
            self.set_target(thread_id, source);
            return;
        }
        let route = self.read_route();
        match route {
            RouteRead::Found(thread_id) => {
                self.unroute_since = None;
                self.set_target(thread_id, SOURCE_DESKTOP_ROUTE);
            }
            RouteRead::Ambiguous(candidates) => {
                let still_listed = self
                    .target
                    .as_ref()
                    .is_some_and(|target| candidates.contains(&target.thread_id));
                if !still_listed {
                    self.without_route(now, RouteRead::Ambiguous(candidates));
                }
            }
            route => self.without_route(now, route),
        }
    }

    fn without_route(&mut self, now: Instant, route: RouteRead) {
        let since = *self.unroute_since.get_or_insert(now);
        if now.saturating_duration_since(since) < self.intervals.route_grace {
            return;
        }
        match route {
            RouteRead::NonSession => self.clear_target(),
            RouteRead::NotFound | RouteRead::Ambiguous(_) | RouteRead::Failed(_) => {
                self.refresh_fallback(now)
            }
            RouteRead::Found(_) => {}
        }
    }

    fn refresh_fallback(&mut self, now: Instant) {
        let Some(recent) = self.read_recent() else {
            return;
        };
        let found = recent.into_iter().find_map(|record| {
            self.resolve_rollout(&record, false)
                .map(|path| (record, path))
        });
        let Some((record, path)) = found else {
            let was_fallback = self
                .target
                .as_ref()
                .is_some_and(|target| target.source == SOURCE_SQLITE_FALLBACK);
            if was_fallback {
                self.clear_target();
            }
            return;
        };
        let unchanged = self
            .target
            .as_ref()
            .is_some_and(|target| target.thread_id == record.id);
        self.set_target(record.id.clone(), SOURCE_SQLITE_FALLBACK);
        if !unchanged && let Some(target) = self.target.clone() {
            self.last_record_check = Some(now);
            self.load(&target, path, record.tokens_used);
        }
    }

    fn read_route(&mut self) -> RouteRead {
        self.status.route = None;
        if !self.layout.global_db.exists() {
            return RouteRead::NotFound;
        }
        let connection = match Connection::open(&self.layout.global_db, OpenMode::ReadOnly) {
            Ok(connection) => connection,
            Err(error) => {
                self.status.route = Some(error.category());
                return RouteRead::Failed(error.category());
            }
        };
        match read_route(&connection) {
            Ok(route) => {
                if matches!(route, RouteRead::Ambiguous(_)) {
                    self.status.route = Some("route-ambiguous");
                }
                route
            }
            Err(error) => {
                self.status.route = Some(error.category());
                RouteRead::Failed(error.category())
            }
        }
    }

    fn read_recent(&mut self) -> Option<Vec<ThreadRecord>> {
        self.status.state = None;
        let connection = self.open_state_db()?;
        match read_recent_threads(&connection) {
            Ok(records) => Some(records),
            Err(error) => {
                self.status.state = Some(error.category());
                None
            }
        }
    }

    fn read_record(&mut self, thread_id: &str) -> Option<ThreadRecord> {
        self.status.state = None;
        let connection = self.open_state_db()?;
        match read_thread(&connection, thread_id) {
            Ok(record) => record,
            Err(error) => {
                self.status.state = Some(error.category());
                None
            }
        }
    }

    fn open_state_db(&mut self) -> Option<Connection> {
        match Connection::open(&self.layout.state_db, OpenMode::ReadOnly) {
            Ok(connection) => Some(connection),
            Err(error) => {
                self.status.state = Some(if self.layout.state_db.exists() {
                    error.category()
                } else {
                    "state-db-missing"
                });
                None
            }
        }
    }

    fn resolve_rollout(&self, record: &ThreadRecord, forced: bool) -> Option<PathBuf> {
        if !forced && record.is_subagent() {
            return None;
        }
        let path = normalize_path(record.rollout_path.as_deref()?)?;
        validate_rollout(&self.layout.sessions, &path, &record.id, !forced)
    }

    fn search_rollout(&mut self, thread_id: &str, forced: bool) -> Option<PathBuf> {
        if self
            .last_search
            .is_some_and(|last| last.elapsed() < self.intervals.search)
        {
            return None;
        }
        self.last_search = Some(Instant::now());
        find_rollout_by_name(&self.layout.sessions, thread_id, !forced)
    }

    fn refresh_active(&mut self, now: Instant) {
        let Some(target) = self.target.clone() else {
            self.active = None;
            return;
        };
        if let Some(active) = &mut self.active {
            if active.thread_id == target.thread_id {
                active.source = target.source;
                if due(now, self.last_record_check, self.record_interval()) {
                    self.last_record_check = Some(now);
                    self.refresh_record(&target);
                }
                return;
            }
            self.active = None;
            self.last_record_check = None;
        }
        if due(now, self.last_record_check, self.record_interval()) {
            self.last_record_check = Some(now);
            self.load_target(&target);
        }
    }

    fn refresh_record(&mut self, target: &Target) {
        let forced = target.source == SOURCE_FORCED;
        let Some(record) = self.read_record(&target.thread_id) else {
            return;
        };
        if !forced && record.is_subagent() {
            return;
        }
        let Some(candidate) = record.rollout_path.as_deref().and_then(normalize_path) else {
            return;
        };
        let listed = self
            .active
            .as_ref()
            .is_some_and(|active| same_path(&active.listed_path, &candidate));
        if listed {
            if let Some(active) = &mut self.active {
                active.tokens_used = record.tokens_used;
            }
            return;
        }
        let Some(path) = self.resolve_rollout(&record, forced) else {
            return;
        };
        let same_file = self
            .active
            .as_ref()
            .is_some_and(|active| same_path(&active.path, &path));
        if same_file {
            if let Some(active) = &mut self.active {
                active.listed_path = candidate;
                active.tokens_used = record.tokens_used;
            }
            return;
        }
        self.load(target, path, record.tokens_used);
    }

    fn load_target(&mut self, target: &Target) {
        let forced = target.source == SOURCE_FORCED;
        let record = self.read_record(&target.thread_id);
        let from_record = record
            .as_ref()
            .filter(|record| forced || !record.is_subagent())
            .and_then(|record| self.resolve_rollout(record, forced));
        let path = from_record.or_else(|| self.search_rollout(&target.thread_id, forced));
        let Some(path) = path else {
            self.status.rollout = Some("rollout-missing");
            return;
        };
        self.load(
            target,
            path,
            record.as_ref().map_or(0, |record| record.tokens_used),
        );
    }

    fn load(&mut self, target: &Target, path: PathBuf, tokens_used: i64) {
        self.active = None;
        self.generation += 1;
        let mut state = RolloutStreamState::new();
        let Ok(mut file) = RolloutFile::open(&path) else {
            self.status.rollout = Some("rollout-unreadable");
            return;
        };
        if file.initialize(&mut state).is_err() {
            self.status.rollout = Some("rollout-unreadable");
            return;
        }
        let require_desktop_root = target.source != SOURCE_FORCED;
        if validate_rollout(
            &self.layout.sessions,
            &path,
            &target.thread_id,
            require_desktop_root,
        )
        .is_none()
        {
            self.status.rollout = Some("rollout-untrusted");
            return;
        }
        let baseline = baseline_for(&mut state, tokens_used);
        self.status.rollout = file.tail_was_extended.then_some("tail-window-extended");
        self.active = Some(ActiveSession {
            thread_id: target.thread_id.clone(),
            source: target.source,
            listed_path: path.clone(),
            path,
            file,
            state,
            tokens_used,
            baseline,
            rejected: false,
            rejected_stamp: None,
            rejected_retry_at: None,
        });
    }

    fn poll_rollout(&mut self, now: Instant) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let require_desktop_root = active.source != SOURCE_FORCED;
        if active.rejected {
            let Some(stamp) = file_stamp(&active.path) else {
                self.status.rollout = Some("rollout-untrusted");
                return;
            };
            let changed = active.rejected_stamp.as_ref() != Some(&stamp);
            if !changed && !due(now, active.rejected_retry_at, REJECTED_RETRY_INTERVAL) {
                self.status.rollout = Some("rollout-untrusted");
                return;
            }
            active.rejected_stamp = Some(stamp);
            active.rejected_retry_at = Some(now);
            if validate_rollout(
                &self.layout.sessions,
                &active.path,
                &active.thread_id,
                require_desktop_root,
            )
            .is_none()
            {
                self.status.rollout = Some("rollout-untrusted");
                return;
            }
            match active.file.initialize(&mut active.state) {
                Ok(()) => {
                    if validate_rollout(
                        &self.layout.sessions,
                        &active.path,
                        &active.thread_id,
                        require_desktop_root,
                    )
                    .is_none()
                    {
                        active.state.reset();
                        active.baseline = "none";
                        active.rejected_stamp = file_stamp(&active.path);
                        active.rejected_retry_at = Some(now);
                        self.status.rollout = Some("rollout-untrusted");
                        return;
                    }
                    active.rejected = false;
                    active.rejected_stamp = None;
                    active.rejected_retry_at = None;
                    active.baseline = baseline_for(&mut active.state, active.tokens_used);
                    self.status.rollout = active
                        .file
                        .tail_was_extended
                        .then_some("tail-window-extended");
                }
                Err(_) => self.status.rollout = Some("rollout-unreadable"),
            }
            return;
        }
        let mut outcome = active.file.poll(&mut active.state);
        if matches!(&outcome, Ok(Poll::NeedsReinitialize)) {
            if validate_rollout(
                &self.layout.sessions,
                &active.path,
                &active.thread_id,
                require_desktop_root,
            )
            .is_none()
            {
                active.rejected = true;
                active.rejected_stamp = file_stamp(&active.path);
                active.rejected_retry_at = Some(now);
                active.state.reset();
                active.baseline = "none";
                self.status.rollout = Some("rollout-untrusted");
                return;
            }
            outcome = active
                .file
                .initialize(&mut active.state)
                .map(|()| Poll::Updated);
            if outcome.is_ok()
                && validate_rollout(
                    &self.layout.sessions,
                    &active.path,
                    &active.thread_id,
                    require_desktop_root,
                )
                .is_none()
            {
                active.rejected = true;
                active.rejected_stamp = file_stamp(&active.path);
                active.rejected_retry_at = Some(now);
                active.state.reset();
                active.baseline = "none";
                self.status.rollout = Some("rollout-untrusted");
                return;
            }
            if outcome.is_ok() {
                active.baseline = baseline_for(&mut active.state, active.tokens_used);
            }
            if outcome.is_ok() && active.file.tail_was_extended {
                self.status.rollout = Some("tail-window-extended");
            }
        }
        match outcome {
            Ok(_) => {
                if self.status.rollout == Some("rollout-unreadable") {
                    self.status.rollout = None;
                }
            }
            Err(_) => self.status.rollout = Some("rollout-unreadable"),
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if active.state.has_rollout_usage() {
            active.baseline = "rollout-tail";
        } else if active.baseline == "none" {
            active.baseline = baseline_for(&mut active.state, active.tokens_used);
        }
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        let mut snapshot = match (&self.target, &self.active) {
            (Some(target), Some(active)) if active.rejected => MetricsSnapshot {
                thread_id: Some(target.thread_id.clone()),
                source: target.source,
                generation: self.generation,
                ..MetricsSnapshot::waiting(target.source)
            },
            (Some(target), Some(active)) => {
                let tracker = &active.state.tracker;
                MetricsSnapshot {
                    thread_id: Some(target.thread_id.clone()),
                    source: target.source,
                    turn_id: tracker.turn_id().map(str::to_owned),
                    streaming: tracker.is_streaming(),
                    tps_state: tracker.state_description(),
                    input_tokens: active.state.input_tokens(),
                    cached_input_tokens: active.state.cached_input_tokens(),
                    output_tokens: active.state.output_tokens(),
                    total_tokens: active.state.total_tokens(),
                    total_only: active.baseline == "state-db" && !active.state.has_rollout_usage(),
                    tps: tracker.display_tps(),
                    tps_held: tracker.is_held(),
                    last_turn_tps: tracker.last_turn_tps(),
                    ttft_ms: tracker.ttft_ms(),
                    ttft_stale: tracker.ttft_is_stale(),
                    merged_model_elapsed_ms: tracker.merged_model_elapsed_ms(),
                    turn_output_tokens: tracker.turn_output_tokens(),
                    model_intervals: tracker.model_intervals().to_vec(),
                    carrier: active.state.carrier().as_str(),
                    dedup_ignored: active.state.duplicate_usage_readings_ignored()
                        + tracker.duplicate_response_samples_ignored(),
                    baseline_source: active.baseline,
                    rollout_offset: active.file.offset(),
                    waiting: false,
                    generation: self.generation,
                    warnings: active.state.warning_list(),
                }
            }
            (Some(target), None) => MetricsSnapshot {
                thread_id: Some(target.thread_id.clone()),
                source: target.source,
                generation: self.generation,
                ..MetricsSnapshot::waiting(target.source)
            },
            (None, _) => MetricsSnapshot {
                generation: self.generation,
                ..MetricsSnapshot::waiting(SOURCE_NONE)
            },
        };
        snapshot.warnings.extend(
            [self.status.route, self.status.state, self.status.rollout]
                .into_iter()
                .flatten()
                .map(str::to_owned),
        );
        snapshot
    }
}

pub fn run_headless(
    tracker: &mut SessionTracker,
    duration: Option<Duration>,
    tick: Duration,
    mut on_change: impl FnMut(&MetricsSnapshot),
) -> MetricsSnapshot {
    let deadline = duration.map(|duration| Instant::now() + duration);
    loop {
        if let Some(snapshot) = tracker.tick() {
            on_change(&snapshot);
        }
        let Some(deadline) = deadline else {
            std::thread::sleep(tick);
            continue;
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        std::thread::sleep(tick.min(remaining));
    }
    tracker.snapshot()
}

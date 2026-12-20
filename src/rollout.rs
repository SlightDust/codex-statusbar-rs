use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{DeserializeOwned, MapAccess, Visitor};
use serde_json::error::Category;

use crate::metrics::{TokenUsage, TpsTracker, TurnEnd};

pub const TAIL_READ_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_TAIL_WINDOW_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
const CHUNK_BYTES: usize = 64 * 1024;
const HEAD_IDENTITY_BYTES: usize = 4096;
const TAIL_IDENTITY_BYTES: u64 = 64;
const IDENTITY_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const META_LINE_LIMIT: usize = 16 * 1024 * 1024;

fn lenient_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct StringVisitor;

    impl<'de> Visitor<'de> for StringVisitor {
        type Value = Option<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a string or null")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
            Ok(Some(value))
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
            Ok(Some(value.to_owned()))
        }

        fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
    }

    deserializer.deserialize_option(StringVisitor)
}

fn lenient_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct I64Visitor;

    impl<'de> Visitor<'de> for I64Visitor {
        type Value = Option<i64>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("an integer or null")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
            Ok(Some(value))
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
            Ok(Some(value.min(i64::MAX as u64) as i64))
        }

        fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
            Ok(value.is_finite().then_some(value as i64))
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
            Ok(value.parse().ok())
        }
    }

    deserializer.deserialize_option(I64Visitor)
}

fn lenient_object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    struct ObjectVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T> Visitor<'de> for ObjectVisitor<T>
    where
        T: DeserializeOwned + Default,
    {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("an object or null")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(T::default())
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(T::default())
        }

        fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
            Ok(T::default())
        }

        fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
            Ok(T::default())
        }

        fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
            Ok(T::default())
        }

        fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
            Ok(T::default())
        }

        fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
            Ok(T::default())
        }

        fn visit_string<E>(self, _value: String) -> Result<Self::Value, E> {
            Ok(T::default())
        }

        fn visit_seq<A>(self, _seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            Ok(T::default())
        }

        fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_any(ObjectVisitor(std::marker::PhantomData))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TopLevel {
    #[serde(rename = "type", deserialize_with = "lenient_string")]
    kind: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SessionMeta {
    #[serde(deserialize_with = "lenient_string")]
    id: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    originator: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SessionMetaRecord {
    payload: SessionMeta,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ItemHeader {
    #[serde(rename = "type", deserialize_with = "lenient_string")]
    kind: Option<String>,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(default)]
struct UsageBody {
    #[serde(deserialize_with = "lenient_i64")]
    input_tokens: Option<i64>,
    #[serde(deserialize_with = "lenient_i64")]
    cached_input_tokens: Option<i64>,
    #[serde(deserialize_with = "lenient_i64")]
    output_tokens: Option<i64>,
    #[serde(deserialize_with = "lenient_i64")]
    total_tokens: Option<i64>,
    #[serde(deserialize_with = "lenient_i64")]
    reasoning_output_tokens: Option<i64>,
}

impl UsageBody {
    fn is_object(self) -> bool {
        self.input_tokens.is_some()
            || self.cached_input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.total_tokens.is_some()
            || self.reasoning_output_tokens.is_some()
    }
}

impl From<UsageBody> for TokenUsage {
    fn from(body: UsageBody) -> Self {
        Self {
            input_tokens: body.input_tokens,
            cached_input_tokens: body.cached_input_tokens,
            output_tokens: body.output_tokens,
            total_tokens: body.total_tokens,
            reasoning_output_tokens: body.reasoning_output_tokens,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TokenCountInfo {
    #[serde(deserialize_with = "lenient_object")]
    total_token_usage: UsageBody,
    #[serde(deserialize_with = "lenient_object")]
    last_token_usage: UsageBody,
    #[serde(deserialize_with = "lenient_i64")]
    model_context_window: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EventPayload {
    #[serde(rename = "type", deserialize_with = "lenient_string")]
    kind: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    turn_id: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    thread_id: Option<String>,
    #[serde(deserialize_with = "lenient_i64")]
    duration_ms: Option<i64>,
    #[serde(deserialize_with = "lenient_i64")]
    time_to_first_token_ms: Option<i64>,
    #[serde(deserialize_with = "lenient_i64")]
    started_at_ms: Option<i64>,
    #[serde(deserialize_with = "lenient_i64")]
    completed_at_ms: Option<i64>,
    #[serde(deserialize_with = "lenient_object")]
    item: ItemHeader,
    #[serde(deserialize_with = "lenient_object")]
    info: TokenCountInfo,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EventMsgRecord {
    payload: EventPayload,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TokenUsagePayload {
    #[serde(deserialize_with = "lenient_string")]
    turn_id: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    thread_id: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    response_id: Option<String>,
    #[serde(deserialize_with = "lenient_object")]
    usage: UsageBody,
    #[serde(deserialize_with = "lenient_object")]
    turn_token_usage: UsageBody,
    #[serde(deserialize_with = "lenient_object")]
    thread_token_usage: UsageBody,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TokenUsageRecord {
    payload: TokenUsagePayload,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SessionMetaHead {
    #[serde(deserialize_with = "lenient_string")]
    id: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    originator: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    thread_source: Option<String>,
    #[serde(rename = "source", deserialize_with = "lenient_subagent_source")]
    subagent_source: bool,
    #[serde(rename = "parent_thread_id", deserialize_with = "lenient_present")]
    parent_thread: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SessionMetaHeadRecord {
    payload: SessionMetaHead,
}

fn lenient_present<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct PresentVisitor;

    impl<'de> Visitor<'de> for PresentVisitor {
        type Value = bool;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("any present value")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }

        fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
            Ok(true)
        }

        fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
            Ok(true)
        }

        fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
            Ok(true)
        }

        fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
            Ok(true)
        }

        fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
            Ok(true)
        }

        fn visit_string<E>(self, _value: String) -> Result<Self::Value, E> {
            Ok(true)
        }

        fn visit_map<A>(self, _map: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            Ok(true)
        }

        fn visit_seq<A>(self, _seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            Ok(true)
        }
    }

    deserializer.deserialize_option(PresentVisitor)
}

fn lenient_subagent_source<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct SubagentVisitor;

    impl<'de> Visitor<'de> for SubagentVisitor {
        type Value = bool;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a source value or null")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            let mut subagent = false;
            while let Some(key) = map.next_key::<String>()? {
                if key == "subagent" {
                    subagent = true;
                }
                map.next_value::<serde::de::IgnoredAny>()?;
            }
            Ok(subagent)
        }

        fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_string<E>(self, _value: String) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_seq<A>(self, _seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            Ok(false)
        }
    }

    deserializer.deserialize_option(SubagentVisitor)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMetaInfo {
    pub id: Option<String>,
    pub originator: Option<String>,
    pub subagent: bool,
}

impl SessionMetaInfo {
    pub fn is_desktop_root(&self) -> bool {
        self.originator
            .as_deref()
            .is_some_and(|originator| originator.eq_ignore_ascii_case("Codex Desktop"))
            && !self.subagent
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Carrier {
    #[default]
    None,
    TokenUsageRecord,
    TokenCount,
    Both,
}

impl Carrier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::TokenUsageRecord => "token_usage_record",
            Self::TokenCount => "token_count",
            Self::Both => "token_usage_record+token_count",
        }
    }
}

#[derive(Debug, Default)]
pub struct RolloutStreamState {
    pub tracker: TpsTracker,
    session_meta_seen: bool,
    session_meta_id: Option<String>,
    session_meta_originator: Option<String>,
    total_tokens: i64,
    input_tokens: i64,
    cached_input_tokens: i64,
    output_tokens: i64,
    reasoning_output_tokens: i64,
    has_cumulative_usage: bool,
    has_output_baseline: bool,
    has_rollout_usage: bool,
    carrier: Carrier,
    duplicate_usage_readings_ignored: u64,
    context_window_tokens: i64,
    context_used_tokens: i64,
    current_turn_id: Option<String>,
    line_count: u64,
    foreign_thread_records: u64,
    unknown_records: u64,
    oversized_lines: u64,
    warnings: BTreeMap<&'static str, u64>,
}

fn is_model_output_item(item_type: &str) -> bool {
    item_type.eq_ignore_ascii_case("Reasoning") || item_type.eq_ignore_ascii_case("AgentMessage")
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn trim_record(line: &[u8]) -> &[u8] {
    let line = line.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(line);
    let start = line
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(line.len());
    let end = line
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map_or(start, |end| end + 1);
    &line[start..end]
}

impl RolloutStreamState {
    pub fn new() -> Self {
        Self::default()
    }

    fn note(&mut self, warning: &'static str) {
        *self.warnings.entry(warning).or_insert(0) += 1;
    }

    pub fn observe_line(&mut self, line: &[u8]) {
        let line = trim_record(line);
        if line.is_empty() {
            return;
        }
        self.line_count += 1;
        let kind = match serde_json::from_slice::<TopLevel>(line) {
            Ok(top) => top.kind,
            Err(error) => {
                self.note(match error.classify() {
                    Category::Data => "missing-record-type",
                    _ => "malformed-json",
                });
                return;
            }
        };
        match non_empty(kind.as_deref()) {
            Some("session_meta") => self.observe_session_meta(line),
            Some("token_usage_record") => self.observe_token_usage_record(line),
            Some("event_msg") => self.observe_event_message(line),
            Some("turn_context" | "response_item" | "world_state" | "compacted") => {}
            Some(_) => self.unknown_records += 1,
            None => self.note("missing-record-type"),
        }
    }

    fn observe_session_meta(&mut self, line: &[u8]) {
        let Ok(record) = serde_json::from_slice::<SessionMetaRecord>(line) else {
            self.note("malformed-json");
            return;
        };
        self.session_meta_seen = true;
        if record.payload.id.is_some() {
            self.session_meta_id = record.payload.id;
        }
        if record.payload.originator.is_some() {
            self.session_meta_originator = record.payload.originator;
        }
    }

    fn is_foreign_thread(&self, thread_id: Option<&str>) -> bool {
        matches!(
            (non_empty(thread_id), self.session_meta_id.as_deref()),
            (Some(thread_id), Some(session)) if !thread_id.eq_ignore_ascii_case(session)
        )
    }

    fn align_turn(&mut self, turn_id: Option<&str>) {
        let Some(turn_id) = non_empty(turn_id) else {
            return;
        };
        if self.current_turn_id.as_deref() != Some(turn_id) {
            self.current_turn_id = Some(turn_id.to_owned());
            self.tracker.begin_turn(
                Some(turn_id),
                false,
                self.output_tokens,
                self.has_output_baseline,
            );
        } else if self.tracker.turn_id().is_none() {
            self.tracker.begin_turn(
                Some(turn_id),
                false,
                self.output_tokens,
                self.has_output_baseline,
            );
        }
    }

    fn observe_token_usage_record(&mut self, line: &[u8]) {
        let Ok(record) = serde_json::from_slice::<TokenUsageRecord>(line) else {
            self.note("malformed-json");
            return;
        };
        let payload = record.payload;
        if self.is_foreign_thread(payload.thread_id.as_deref()) {
            self.foreign_thread_records += 1;
            return;
        }
        self.align_turn(payload.turn_id.as_deref());
        let thread_usage: TokenUsage = payload.thread_token_usage.into();
        if !thread_usage.is_empty() {
            self.apply_cumulative_usage(thread_usage, Carrier::TokenUsageRecord);
        }
        let turn_usage: TokenUsage = payload.turn_token_usage.into();
        if !turn_usage.is_same_reading(thread_usage) {
            self.tracker.observe_turn_usage_output(turn_usage.output());
        }
        if payload.usage.is_object() {
            let usage: TokenUsage = payload.usage.into();
            self.context_used_tokens = usage.request_size();
            self.tracker
                .observe_response_output(payload.response_id.as_deref(), usage);
        }
        self.tracker.refresh_measurement();
    }

    fn observe_event_message(&mut self, line: &[u8]) {
        let Ok(record) = serde_json::from_slice::<EventMsgRecord>(line) else {
            self.note("malformed-json");
            return;
        };
        let payload = record.payload;
        let Some(kind) = non_empty(payload.kind.as_deref()) else {
            self.note("event_msg:missing-payload-type");
            return;
        };
        match kind {
            "task_started" => {
                self.current_turn_id = non_empty(payload.turn_id.as_deref()).map(str::to_owned);
                self.tracker.begin_turn(
                    non_empty(payload.turn_id.as_deref()),
                    true,
                    self.output_tokens,
                    self.has_output_baseline,
                );
            }
            "task_complete" => {
                if let Some(turn_id) = non_empty(payload.turn_id.as_deref()) {
                    self.current_turn_id = Some(turn_id.to_owned());
                }
                self.tracker.mark_streaming(false);
                self.tracker
                    .complete_turn(payload.duration_ms, payload.time_to_first_token_ms);
            }
            "token_count" => self.observe_token_count(payload.info),
            "item_completed" => self.observe_item_completed(payload),
            "turn_aborted" => {
                self.tracker.mark_streaming(false);
                self.tracker.abort_turn();
            }
            "thread_settings_applied" | "agent_message" => {}
            _ => self.unknown_records += 1,
        }
    }

    fn observe_token_count(&mut self, info: TokenCountInfo) {
        let total: TokenUsage = info.total_token_usage.into();
        if info.total_token_usage.is_object() {
            self.apply_cumulative_usage(total, Carrier::TokenCount);
        }
        if let Some(window) = info.model_context_window.filter(|window| *window > 0) {
            self.context_window_tokens = window;
        }
        if info.last_token_usage.is_object() {
            let last: TokenUsage = info.last_token_usage.into();
            self.context_used_tokens = last.request_size();
            self.tracker.observe_response_output(None, last);
        }
        self.tracker.refresh_measurement();
    }

    fn observe_item_completed(&mut self, payload: EventPayload) {
        if self.is_foreign_thread(payload.thread_id.as_deref()) {
            self.foreign_thread_records += 1;
            return;
        }
        self.align_turn(payload.turn_id.as_deref());
        let Some(item_type) = non_empty(payload.item.kind.as_deref()) else {
            self.note("item_completed:missing-item-type");
            return;
        };
        if !is_model_output_item(item_type) {
            self.tracker.note_activity_after_measurement();
            return;
        }
        self.tracker.observe_model_output_item(
            payload.started_at_ms.unwrap_or(0),
            payload.completed_at_ms.unwrap_or(0),
        );
        self.tracker.refresh_measurement();
    }

    fn apply_cumulative_usage(&mut self, usage: TokenUsage, carrier: Carrier) {
        if usage.is_empty() {
            return;
        }
        let same_reading = self.has_output_baseline
            && usage.total() == self.total_tokens
            && usage.input() == self.input_tokens
            && usage.cached() == self.cached_input_tokens
            && usage.output() == self.output_tokens;
        if same_reading {
            self.duplicate_usage_readings_ignored += 1;
            return;
        }
        if self.carrier == Carrier::None {
            self.carrier = carrier;
        } else if self.carrier != carrier {
            self.carrier = Carrier::Both;
        }
        self.total_tokens = usage.total();
        self.input_tokens = usage.input();
        self.cached_input_tokens = usage.cached();
        self.output_tokens = usage.output();
        self.reasoning_output_tokens = usage.reasoning();
        self.has_cumulative_usage = true;
        self.has_output_baseline = true;
        self.has_rollout_usage = true;
        self.tracker
            .observe_thread_cumulative_output(usage.output(), true);
    }

    pub fn reset(&mut self) {
        self.tracker.reset();
        self.total_tokens = 0;
        self.input_tokens = 0;
        self.cached_input_tokens = 0;
        self.output_tokens = 0;
        self.reasoning_output_tokens = 0;
        self.has_cumulative_usage = false;
        self.has_output_baseline = false;
        self.has_rollout_usage = false;
        self.carrier = Carrier::None;
        self.duplicate_usage_readings_ignored = 0;
        self.context_window_tokens = 0;
        self.context_used_tokens = 0;
        self.current_turn_id = None;
        self.line_count = 0;
        self.foreign_thread_records = 0;
        self.unknown_records = 0;
        self.oversized_lines = 0;
        self.warnings.clear();
    }

    pub fn apply_state_database_baseline(&mut self, tokens_used: i64) -> bool {
        if tokens_used <= 0 || self.has_rollout_usage {
            return false;
        }
        self.total_tokens = tokens_used;
        self.input_tokens = tokens_used;
        self.cached_input_tokens = 0;
        self.output_tokens = 0;
        self.has_cumulative_usage = true;
        true
    }

    pub fn session_meta_seen(&self) -> bool {
        self.session_meta_seen
    }

    pub fn session_meta_id(&self) -> Option<&str> {
        self.session_meta_id.as_deref()
    }

    pub fn session_meta_originator(&self) -> Option<&str> {
        self.session_meta_originator.as_deref()
    }

    pub fn total_tokens(&self) -> i64 {
        self.total_tokens
    }

    pub fn input_tokens(&self) -> i64 {
        self.input_tokens
    }

    pub fn cached_input_tokens(&self) -> i64 {
        self.cached_input_tokens
    }

    pub fn output_tokens(&self) -> i64 {
        self.output_tokens
    }

    pub fn reasoning_output_tokens(&self) -> i64 {
        self.reasoning_output_tokens
    }

    pub fn has_cumulative_usage(&self) -> bool {
        self.has_cumulative_usage
    }

    pub fn has_output_baseline(&self) -> bool {
        self.has_output_baseline
    }

    pub fn has_rollout_usage(&self) -> bool {
        self.has_rollout_usage
    }

    pub fn carrier(&self) -> Carrier {
        self.carrier
    }

    pub fn duplicate_usage_readings_ignored(&self) -> u64 {
        self.duplicate_usage_readings_ignored
    }

    pub fn context_window_tokens(&self) -> i64 {
        self.context_window_tokens
    }

    pub fn context_used_tokens(&self) -> i64 {
        self.context_used_tokens
    }

    pub fn current_turn_id(&self) -> Option<&str> {
        self.current_turn_id.as_deref()
    }

    pub fn line_count(&self) -> u64 {
        self.line_count
    }

    pub fn foreign_thread_records(&self) -> u64 {
        self.foreign_thread_records
    }

    pub fn unknown_records(&self) -> u64 {
        self.unknown_records
    }

    pub fn warning_list(&self) -> Vec<String> {
        let mut warnings: Vec<String> = self
            .warnings
            .iter()
            .map(|(warning, count)| {
                if *count > 1 {
                    format!("{warning} x{count}")
                } else {
                    (*warning).to_owned()
                }
            })
            .collect();
        if self.oversized_lines > 0 {
            warnings.push(format!("oversized-line x{}", self.oversized_lines));
        }
        warnings
    }

    pub fn note_oversized_line(&mut self) {
        self.oversized_lines += 1;
    }
}

#[derive(Default)]
struct LineBuffer {
    pending: Vec<u8>,
    skipping: bool,
}

impl LineBuffer {
    fn reset(&mut self, skip_first_line: bool) {
        self.pending.clear();
        self.skipping = skip_first_line;
    }

    fn is_pending_empty(&self) -> bool {
        self.pending.is_empty()
    }

    fn is_skipping(&self) -> bool {
        self.skipping
    }

    fn take_pending(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }

    fn feed(
        &mut self,
        mut data: &[u8],
        on_line: &mut dyn FnMut(&[u8]),
        on_oversized: &mut dyn FnMut(),
    ) {
        while !data.is_empty() {
            if self.skipping {
                match data.iter().position(|byte| *byte == b'\n') {
                    Some(newline) => {
                        self.skipping = false;
                        data = &data[newline + 1..];
                    }
                    None => return,
                }
                continue;
            }
            match data.iter().position(|byte| *byte == b'\n') {
                Some(newline) => {
                    if self.pending.is_empty() {
                        on_line(&data[..newline]);
                    } else {
                        self.pending.extend_from_slice(&data[..newline]);
                        let line = std::mem::take(&mut self.pending);
                        on_line(&line);
                    }
                    data = &data[newline + 1..];
                }
                None => {
                    if self.pending.len() + data.len() > MAX_LINE_BYTES {
                        self.pending.clear();
                        self.skipping = true;
                        on_oversized();
                    } else {
                        self.pending.extend_from_slice(data);
                    }
                    return;
                }
            }
        }
    }
}

fn is_complete_record(line: &[u8]) -> bool {
    let line = trim_record(line);
    if line.is_empty() || line[0] != b'{' {
        return false;
    }
    let mut stream = serde_json::Deserializer::from_slice(line).into_iter::<TopLevel>();
    match stream.next() {
        Some(Ok(_)) => stream.byte_offset() == line.len(),
        _ => false,
    }
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

fn head_identity(file: &mut File) -> io::Result<u64> {
    file.seek(SeekFrom::Start(0))?;
    let mut buffer = [0u8; HEAD_IDENTITY_BYTES];
    let mut read = 0usize;
    while read < buffer.len() {
        let count = file.read(&mut buffer[read..])?;
        if count == 0 {
            break;
        }
        read += count;
        if buffer[..read].contains(&b'\n') {
            break;
        }
    }
    let newline = buffer[..read].iter().position(|byte| *byte == b'\n');
    let head = &buffer[..newline.unwrap_or(read)];
    Ok(hash_bytes(head))
}

fn tail_identity(file: &mut File, end: u64) -> io::Result<u64> {
    file.seek(SeekFrom::Start(end.saturating_sub(TAIL_IDENTITY_BYTES)))?;
    let mut buffer = [0u8; TAIL_IDENTITY_BYTES as usize];
    let mut read = 0usize;
    while read < buffer.len() {
        let count = file.read(&mut buffer[read..])?;
        if count == 0 {
            break;
        }
        read += count;
    }
    Ok(hash_bytes(&buffer[..read]))
}

fn read_first_line(file: &mut File, limit: usize) -> io::Result<Option<Vec<u8>>> {
    file.seek(SeekFrom::Start(0))?;
    let mut line = Vec::new();
    let mut buffer = [0u8; CHUNK_BYTES];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        if let Some(newline) = buffer[..count].iter().position(|byte| *byte == b'\n') {
            line.extend_from_slice(&buffer[..newline]);
            return Ok(Some(line));
        }
        if line.len() + count > limit {
            return Ok(None);
        }
        line.extend_from_slice(&buffer[..count]);
    }
    Ok((!line.is_empty()).then_some(line))
}

pub fn read_session_meta(path: &Path) -> io::Result<Option<SessionMetaInfo>> {
    let mut file = File::open(path)?;
    let Some(line) = read_first_line(&mut file, META_LINE_LIMIT)? else {
        return Ok(None);
    };
    let line = trim_record(&line);
    let kind = serde_json::from_slice::<TopLevel>(line)
        .ok()
        .and_then(|top| top.kind)
        .unwrap_or_default();
    if kind != "session_meta" {
        return Ok(None);
    }
    let Ok(record) = serde_json::from_slice::<SessionMetaHeadRecord>(line) else {
        return Ok(None);
    };
    Ok(Some(SessionMetaInfo {
        id: record.payload.id,
        originator: record.payload.originator,
        subagent: record.payload.subagent_source,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    Unchanged,
    Updated,
    NeedsReinitialize,
}

pub struct RolloutFile {
    path: PathBuf,
    offset: u64,
    length: u64,
    head_identity: u64,
    tail_identity: u64,
    last_identity_check: Option<Instant>,
    identity_check_interval: Duration,
    skip_leading_newline: bool,
    lines: LineBuffer,
    buffer: Vec<u8>,
    pub tail_window_bytes: u64,
    pub tail_was_extended: bool,
}

impl RolloutFile {
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let mut file = File::open(&path)?;
        let length = file.metadata()?.len();
        let head_identity = head_identity(&mut file)?;
        Ok(Self {
            path,
            offset: 0,
            length,
            head_identity,
            tail_identity: 0,
            last_identity_check: None,
            identity_check_interval: IDENTITY_CHECK_INTERVAL,
            skip_leading_newline: false,
            lines: LineBuffer::default(),
            buffer: vec![0; CHUNK_BYTES],
            tail_window_bytes: 0,
            tail_was_extended: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn length(&self) -> u64 {
        self.length
    }

    pub fn set_identity_check_interval(&mut self, interval: Duration) {
        self.identity_check_interval = interval;
    }

    pub fn initialize(&mut self, state: &mut RolloutStreamState) -> io::Result<()> {
        let mut file = File::open(&self.path)?;
        let length = file.metadata()?.len();
        self.length = length;
        self.head_identity = head_identity(&mut file)?;
        self.last_identity_check = Some(Instant::now());
        let mut window = length.min(TAIL_READ_BYTES);
        loop {
            state.reset();
            let start = length - window;
            self.offset = start;
            self.skip_leading_newline = false;
            self.lines.reset(start > 0);
            file.seek(SeekFrom::Start(start))?;
            self.pump(&mut file, length, state)?;
            self.finish_tail(state);
            self.offset = length;
            self.tail_window_bytes = window;
            self.tail_was_extended = window > TAIL_READ_BYTES;
            if state.has_cumulative_usage()
                || start == 0
                || window >= MAX_TAIL_WINDOW_BYTES
                || window >= length
            {
                break;
            }
            window = length.min(window * 2);
        }
        self.tail_identity = tail_identity(&mut file, length)?;
        Ok(())
    }

    pub fn poll(&mut self, state: &mut RolloutStreamState) -> io::Result<Poll> {
        let mut file = File::open(&self.path)?;
        let length = file.metadata()?.len();
        if length < self.offset {
            return Ok(Poll::NeedsReinitialize);
        }
        let now = Instant::now();
        if length == self.offset {
            let overdue = self
                .last_identity_check
                .is_none_or(|last| now.duration_since(last) >= self.identity_check_interval);
            if !overdue {
                return Ok(Poll::Unchanged);
            }
            self.last_identity_check = Some(now);
            if head_identity(&mut file)? != self.head_identity
                || tail_identity(&mut file, self.offset)? != self.tail_identity
            {
                return Ok(Poll::NeedsReinitialize);
            }
            return Ok(Poll::Unchanged);
        }
        if tail_identity(&mut file, self.offset)? != self.tail_identity
            || head_identity(&mut file)? != self.head_identity
        {
            return Ok(Poll::NeedsReinitialize);
        }
        self.last_identity_check = Some(now);
        if length - self.offset > MAX_LINE_BYTES as u64 {
            return Ok(Poll::NeedsReinitialize);
        }
        self.length = length;
        file.seek(SeekFrom::Start(self.offset))?;
        self.pump(&mut file, length, state)?;
        self.finish_tail(state);
        self.offset = length;
        self.tail_identity = tail_identity(&mut file, length)?;
        Ok(Poll::Updated)
    }

    fn pump(
        &mut self,
        file: &mut File,
        end: u64,
        state: &mut RolloutStreamState,
    ) -> io::Result<()> {
        let mut skip_newline = std::mem::take(&mut self.skip_leading_newline);
        let mut position = file.stream_position()?;
        while position < end {
            let want = (end - position).min(CHUNK_BYTES as u64) as usize;
            let count = file.read(&mut self.buffer[..want])?;
            if count == 0 {
                break;
            }
            position += count as u64;
            let mut chunk: &[u8] = &self.buffer[..count];
            if skip_newline {
                if chunk[0] == b'\n' {
                    chunk = &chunk[1..];
                }
                skip_newline = false;
            }
            let mut oversized = 0u64;
            {
                let mut on_line = |line: &[u8]| state.observe_line(line);
                let mut on_oversized = || oversized += 1;
                self.lines.feed(chunk, &mut on_line, &mut on_oversized);
            }
            for _ in 0..oversized {
                state.note_oversized_line();
            }
        }
        Ok(())
    }

    fn finish_tail(&mut self, state: &mut RolloutStreamState) {
        if self.lines.is_skipping() || self.lines.is_pending_empty() {
            return;
        }
        if !is_complete_record(&self.lines.pending) {
            return;
        }
        let line = self.lines.take_pending();
        state.observe_line(&line);
        self.skip_leading_newline = true;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnReport {
    pub turn_id: Option<String>,
    pub state: &'static str,
    pub output_tokens: i64,
    pub elapsed_ms: i64,
    pub raw_tps: Option<f64>,
    pub tps: Option<f64>,
    pub ttft_ms: Option<f64>,
}

impl TurnReport {
    fn capture(tracker: &TpsTracker, state: &'static str) -> Self {
        Self {
            turn_id: tracker.turn_id().map(str::to_owned),
            state,
            output_tokens: tracker.turn_output_tokens(),
            elapsed_ms: tracker.merged_model_elapsed_ms(),
            raw_tps: tracker.raw_last_sample(),
            tps: tracker.display_tps(),
            ttft_ms: tracker.ttft_ms(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReplaySummary {
    pub turns: Vec<TurnReport>,
    pub input_tokens: i64,
    pub cached_input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub lines: u64,
    pub duplicate_usage_readings: u64,
    pub duplicate_response_samples: u64,
    pub foreign_thread_records: u64,
    pub unknown_records: u64,
    pub warnings: Vec<String>,
    pub tps: Option<f64>,
}

fn trim_zeros(value: &str) -> &str {
    if value.contains('.') {
        value.trim_end_matches('0').trim_end_matches('.')
    } else {
        value
    }
}

pub fn replay(path: &Path, out: &mut dyn Write) -> io::Result<ReplaySummary> {
    let mut file = File::open(path)?;
    let mut state = RolloutStreamState::new();
    let mut lines = LineBuffer::default();
    let mut buffer = vec![0u8; CHUNK_BYTES];
    let mut turns: Vec<TurnReport> = Vec::new();
    let mut oversized = 0u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let mut on_line = |line: &[u8]| observe_turn_aware(&mut state, line, &mut turns);
        let mut on_oversized = || oversized += 1;
        lines.feed(&buffer[..count], &mut on_line, &mut on_oversized);
    }
    if !lines.is_skipping() && !lines.is_pending_empty() && is_complete_record(&lines.pending) {
        let line = lines.take_pending();
        observe_turn_aware(&mut state, &line, &mut turns);
    }
    if state.tracker.turn_id().is_some() && state.tracker.is_streaming() {
        turns.push(TurnReport::capture(&state.tracker, "streaming"));
    }
    for _ in 0..oversized {
        state.note_oversized_line();
    }
    for turn in &turns {
        let ttft = turn
            .ttft_ms
            .map(|ttft| trim_zeros(&crate::metrics::fmt_fixed(ttft, 2)).to_owned())
            .unwrap_or_else(|| String::from("--"));
        writeln!(
            out,
            "turn={} state={} output={} model_ms={} raw_tps={} tps={} ttft_ms={}",
            crate::metrics::short_id(turn.turn_id.as_deref(), 8),
            turn.state,
            turn.output_tokens,
            turn.elapsed_ms,
            crate::metrics::fmt_tps_float(turn.raw_tps),
            crate::metrics::fmt_tps(turn.tps, false),
            ttft
        )?;
    }
    let summary = ReplaySummary {
        turns,
        input_tokens: state.input_tokens(),
        cached_input_tokens: state.cached_input_tokens(),
        output_tokens: state.output_tokens(),
        total_tokens: state.total_tokens(),
        lines: state.line_count(),
        duplicate_usage_readings: state.duplicate_usage_readings_ignored(),
        duplicate_response_samples: state.tracker.duplicate_response_samples_ignored(),
        foreign_thread_records: state.foreign_thread_records(),
        unknown_records: state.unknown_records(),
        warnings: state.warning_list(),
        tps: state.tracker.display_tps(),
    };
    writeln!(
        out,
        "cumulative input={} cached={} output={} total={} cache={}",
        summary.input_tokens,
        summary.cached_input_tokens,
        summary.output_tokens,
        summary.total_tokens,
        crate::metrics::fmt_cache_percent(summary.input_tokens, summary.cached_input_tokens)
    )?;
    writeln!(
        out,
        "records lines={} duplicate_usage={} duplicate_responses={} foreign_thread={} unknown={}",
        summary.lines,
        summary.duplicate_usage_readings,
        summary.duplicate_response_samples,
        summary.foreign_thread_records,
        summary.unknown_records
    )?;
    let warnings_text = if summary.warnings.is_empty() {
        String::from("none")
    } else {
        summary.warnings.join(", ")
    };
    writeln!(out, "warnings={warnings_text}")?;
    Ok(summary)
}

fn observe_turn_aware(state: &mut RolloutStreamState, line: &[u8], turns: &mut Vec<TurnReport>) {
    let before = state
        .tracker
        .turn_id()
        .is_some()
        .then(|| state.tracker.clone());
    state.observe_line(line);
    let Some(before) = before else {
        return;
    };
    let Some(before_turn) = before.turn_id() else {
        return;
    };
    if state.tracker.turn_id() != Some(before_turn) {
        if before.is_streaming() {
            turns.push(TurnReport::capture(&before, "superseded"));
        }
    } else if before.is_streaming() && !state.tracker.is_streaming() {
        let turn_state = if state.tracker.last_end() == Some(TurnEnd::Aborted) {
            "aborted"
        } else {
            "completed"
        };
        turns.push(TurnReport::capture(&state.tracker, turn_state));
    }
}

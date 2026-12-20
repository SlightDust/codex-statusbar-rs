use std::collections::{HashMap, HashSet};

pub const SMOOTHING_ALPHA: f64 = 0.35;
pub const MAX_ITEM_DURATION_MS: i64 = 600_000;
pub const IMPLAUSIBLE_TPS: f64 = 100_000.0;
pub const SEPARATOR: &str = " · ";
pub const WAITING_CAPSULE_TEXT: &str = "⚡ -- tok/s · -- tok · Cache --";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TokenUsage {
    pub input_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub reasoning_output_tokens: Option<i64>,
}

impl TokenUsage {
    pub fn new(input_tokens: i64, cached_input_tokens: i64, output_tokens: i64) -> Self {
        Self {
            input_tokens: Some(input_tokens),
            cached_input_tokens: Some(cached_input_tokens),
            output_tokens: Some(output_tokens),
            total_tokens: Some(input_tokens.saturating_add(output_tokens)),
            reasoning_output_tokens: None,
        }
    }

    pub fn input(self) -> i64 {
        self.input_tokens.unwrap_or(0)
    }

    pub fn cached(self) -> i64 {
        self.cached_input_tokens.unwrap_or(0)
    }

    pub fn output(self) -> i64 {
        self.output_tokens.unwrap_or(0)
    }

    pub fn total(self) -> i64 {
        self.total_tokens.unwrap_or(0)
    }

    pub fn reasoning(self) -> i64 {
        self.reasoning_output_tokens.unwrap_or(0)
    }

    pub fn request_size(self) -> i64 {
        if self.total() > 0 {
            self.total()
        } else if self.input() > 0 {
            self.input()
        } else {
            self.output()
        }
    }

    pub fn is_empty(self) -> bool {
        self.total() <= 0 && self.input() <= 0 && self.output() <= 0
    }

    pub fn is_same_reading(self, other: TokenUsage) -> bool {
        (self.input(), self.cached(), self.output(), self.total())
            == (other.input(), other.cached(), other.output(), other.total())
    }
}

pub fn is_usable_tps(tps: f64) -> bool {
    tps.is_finite() && tps > 0.0
}

fn increment_digits(digits: &mut Vec<u8>) {
    for digit in digits.iter_mut().rev() {
        if *digit == b'9' {
            *digit = b'0';
        } else {
            *digit += 1;
            return;
        }
    }
    digits.insert(0, b'1');
}

pub fn fmt_fixed(value: f64, decimals: usize) -> String {
    if !value.is_finite() {
        return String::from("--");
    }
    let negative = value.is_sign_negative();
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or(("0", "0"));
    let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let keep = point + decimals as i32;
    if keep <= 0 {
        let round_up = keep == 0 && digits.first().is_some_and(|digit| *digit >= b'5');
        return if !round_up {
            zero_with_decimals(decimals)
        } else if decimals == 0 {
            String::from("1")
        } else {
            format!("0.{}1", "0".repeat(decimals - 1))
        };
    }
    let end = (keep as usize).min(digits.len());
    let mut kept = digits[..end].to_vec();
    if end < digits.len() && digits[end] >= b'5' {
        increment_digits(&mut kept);
    }
    let integer_digits = kept.len() as i32 + point - end as i32;
    let mut text = String::new();
    if integer_digits <= 0 {
        text.push_str("0.");
        text.push_str(&"0".repeat((-integer_digits) as usize));
        text.extend(kept.iter().map(|digit| *digit as char));
        let fraction = kept.len();
        text.push_str(&"0".repeat(decimals.saturating_sub(fraction)));
    } else if integer_digits as usize >= kept.len() {
        text.extend(kept.iter().map(|digit| *digit as char));
        text.push_str(&"0".repeat(integer_digits as usize - kept.len()));
        if decimals > 0 {
            text.push('.');
            text.push_str(&"0".repeat(decimals));
        }
    } else {
        text.extend(
            kept[..integer_digits as usize]
                .iter()
                .map(|digit| *digit as char),
        );
        text.push('.');
        text.extend(
            kept[integer_digits as usize..]
                .iter()
                .map(|digit| *digit as char),
        );
        text.push_str(&"0".repeat(decimals - (kept.len() - integer_digits as usize)));
    }
    if negative && kept.iter().any(|digit| *digit != b'0') {
        text.insert(0, '-');
    }
    text
}

fn zero_with_decimals(decimals: usize) -> String {
    if decimals == 0 {
        String::from("0")
    } else {
        format!("0.{}", "0".repeat(decimals))
    }
}

pub fn fmt_thousands(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        text.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

pub fn compact_tokens(value: i64) -> String {
    let magnitude = value.unsigned_abs();
    if magnitude >= 1_000_000 {
        format!("{}M", fmt_fixed(magnitude as f64 / 1_000_000.0, 1))
    } else if magnitude >= 1_000 {
        format!("{}K", fmt_fixed(magnitude as f64 / 1_000.0, 1))
    } else {
        value.to_string()
    }
}

pub fn cache_hit_percent(input_tokens: i64, cached_input_tokens: i64) -> Option<f64> {
    if input_tokens <= 0 {
        None
    } else {
        Some(cached_input_tokens as f64 * 100.0 / input_tokens as f64)
    }
}

pub fn fmt_cache_percent(input_tokens: i64, cached_input_tokens: i64) -> String {
    match cache_hit_percent(input_tokens, cached_input_tokens) {
        Some(percent) => format!("{}%", fmt_fixed(percent, 2)),
        None => String::from("--"),
    }
}

pub fn fmt_cache_percent_compact(input_tokens: i64, cached_input_tokens: i64) -> String {
    match cache_hit_percent(input_tokens, cached_input_tokens) {
        Some(percent) => format!("{}%", fmt_fixed(percent, 0)),
        None => String::from("--"),
    }
}

pub fn fmt_tps(tps: Option<f64>, held: bool) -> String {
    match tps.filter(|value| is_usable_tps(*value)) {
        Some(value) if held => format!("~{}", fmt_fixed(value, 0)),
        Some(value) => fmt_fixed(value, 0),
        None => String::from("--"),
    }
}

pub fn fmt_tps_float(tps: Option<f64>) -> String {
    match tps.filter(|value| is_usable_tps(*value)) {
        Some(value) => fmt_fixed(value, 1),
        None => String::from("--"),
    }
}

pub fn fmt_ttft_seconds(ttft_ms: Option<f64>, stale: bool) -> Option<String> {
    let ttft_ms = ttft_ms?;
    if !ttft_ms.is_finite() || ttft_ms < 0.0 {
        return None;
    }
    Some(format!(
        "{}{}s",
        if stale { "~" } else { "" },
        fmt_fixed(ttft_ms / 1000.0, 2)
    ))
}

pub fn short_id(id: Option<&str>, length: usize) -> String {
    match id {
        Some(id) if !id.is_empty() => id.chars().take(length).collect(),
        _ => String::from("--"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    Completed,
    Aborted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SeenResponse {
    Id(String),
    Count,
}

#[derive(Clone, Debug)]
pub struct TpsTracker {
    turn_id: Option<String>,
    turn_items_complete: bool,
    streaming: bool,
    intervals: Vec<(i64, i64)>,
    elapsed_ms: i64,
    first_item_start_ms: Option<i64>,
    last_item_end_ms: Option<i64>,
    output_from_responses: i64,
    output_from_thread_delta: i64,
    output_from_turn_usage: i64,
    thread_output_at_turn_start: i64,
    has_thread_output_baseline: bool,
    seen_response_ids: HashSet<String>,
    response_by_value: HashMap<(i64, i64, i64, i64), SeenResponse>,
    ema: Option<f64>,
    last_fold_generation_ms: i64,
    last_fold_output_tokens: i64,
    activity_after_measurement: bool,
    raw_last_sample: Option<f64>,
    sample_count: u32,
    duplicate_response_samples_ignored: u64,
    smoothed_tps: Option<f64>,
    last_turn_tps: Option<f64>,
    ttft_ms: Option<f64>,
    ttft_stale: bool,
    last_end: Option<TurnEnd>,
    last_turn_duration_ms: Option<i64>,
}

impl Default for TpsTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl TpsTracker {
    pub fn new() -> Self {
        Self {
            turn_id: None,
            turn_items_complete: false,
            streaming: false,
            intervals: Vec::new(),
            elapsed_ms: 0,
            first_item_start_ms: None,
            last_item_end_ms: None,
            output_from_responses: 0,
            output_from_thread_delta: 0,
            output_from_turn_usage: 0,
            thread_output_at_turn_start: 0,
            has_thread_output_baseline: false,
            seen_response_ids: HashSet::new(),
            response_by_value: HashMap::new(),
            ema: None,
            last_fold_generation_ms: -1,
            last_fold_output_tokens: -1,
            activity_after_measurement: false,
            raw_last_sample: None,
            sample_count: 0,
            duplicate_response_samples_ignored: 0,
            smoothed_tps: None,
            last_turn_tps: None,
            ttft_ms: None,
            ttft_stale: false,
            last_end: None,
            last_turn_duration_ms: None,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn begin_turn(
        &mut self,
        turn_id: Option<&str>,
        items_complete: bool,
        thread_cumulative_output: i64,
        has_cumulative: bool,
    ) {
        if self.turn_id.as_deref() == turn_id && self.turn_items_complete == items_complete {
            return;
        }
        self.turn_id = turn_id.map(str::to_owned);
        self.turn_items_complete = items_complete;
        self.intervals.clear();
        self.elapsed_ms = 0;
        self.first_item_start_ms = None;
        self.last_item_end_ms = None;
        self.output_from_responses = 0;
        self.output_from_thread_delta = 0;
        self.output_from_turn_usage = 0;
        self.seen_response_ids.clear();
        self.response_by_value.clear();
        self.thread_output_at_turn_start = thread_cumulative_output;
        self.has_thread_output_baseline = has_cumulative;
        self.last_fold_generation_ms = -1;
        self.last_fold_output_tokens = -1;
        self.activity_after_measurement = false;
        self.ema = None;
        self.smoothed_tps = None;
        self.last_end = None;
        self.streaming = true;
        self.ttft_stale = self.ttft_ms.is_some();
    }

    pub fn mark_streaming(&mut self, streaming: bool) {
        self.streaming = streaming;
    }

    pub fn complete_turn(&mut self, duration_ms: Option<i64>, ttft_ms: Option<i64>) {
        self.refresh_measurement();
        if let Some(duration_ms) = duration_ms.filter(|duration| *duration > 0) {
            self.last_turn_duration_ms = Some(duration_ms);
        }
        if let Some(ttft_ms) = ttft_ms {
            self.ttft_ms = Some(ttft_ms as f64);
            self.ttft_stale = false;
        }
        self.streaming = false;
        self.last_turn_tps = self.smoothed_tps;
        self.last_end = Some(TurnEnd::Completed);
    }

    pub fn abort_turn(&mut self) {
        self.streaming = false;
        self.last_turn_tps = self.smoothed_tps;
        self.last_end = Some(TurnEnd::Aborted);
    }

    pub fn observe_model_output_item(&mut self, start_ms: i64, complete_ms: i64) {
        let duration = complete_ms.saturating_sub(start_ms);
        if duration > 0 && duration <= MAX_ITEM_DURATION_MS {
            self.add_interval(start_ms, complete_ms);
        }
        if start_ms > 0 {
            self.first_item_start_ms = Some(match self.first_item_start_ms {
                Some(first) => first.min(start_ms),
                None => start_ms,
            });
        }
        if complete_ms > 0 {
            self.last_item_end_ms = Some(match self.last_item_end_ms {
                Some(last) => last.max(complete_ms),
                None => complete_ms,
            });
        }
    }

    fn add_interval(&mut self, start: i64, end: i64) {
        let mut low = self
            .intervals
            .partition_point(|(interval_start, _)| *interval_start <= start);
        let mut high = low;
        let mut merged_start = start;
        let mut merged_end = end;
        while low > 0 && self.intervals[low - 1].1 >= merged_start {
            low -= 1;
            self.elapsed_ms -= self.intervals[low].1 - self.intervals[low].0;
            merged_start = merged_start.min(self.intervals[low].0);
            merged_end = merged_end.max(self.intervals[low].1);
        }
        while high < self.intervals.len() && self.intervals[high].0 <= merged_end {
            self.elapsed_ms -= self.intervals[high].1 - self.intervals[high].0;
            merged_end = merged_end.max(self.intervals[high].1);
            high += 1;
        }
        self.intervals
            .splice(low..high, [(merged_start, merged_end)]);
        self.elapsed_ms += merged_end - merged_start;
    }

    pub fn observe_turn_usage_output(&mut self, output_tokens: i64) {
        self.output_from_turn_usage = self.output_from_turn_usage.max(output_tokens);
    }

    pub fn observe_thread_cumulative_output(
        &mut self,
        thread_output_tokens: i64,
        has_cumulative: bool,
    ) {
        if !has_cumulative {
            return;
        }
        if !self.has_thread_output_baseline {
            self.thread_output_at_turn_start = thread_output_tokens;
            self.has_thread_output_baseline = true;
        }
        self.output_from_thread_delta =
            (thread_output_tokens - self.thread_output_at_turn_start).max(0);
    }

    pub fn observe_response_output(
        &mut self,
        response_id: Option<&str>,
        usage: TokenUsage,
    ) -> bool {
        let output_tokens = usage.output();
        if output_tokens <= 0 {
            return false;
        }
        let key = (usage.input(), usage.cached(), output_tokens, usage.total());
        let response_id = response_id.filter(|id| !id.is_empty());
        let duplicate = match response_id {
            Some(id) => {
                self.seen_response_ids.contains(id)
                    || matches!(self.response_by_value.get(&key), Some(SeenResponse::Count))
            }
            None => self.response_by_value.contains_key(&key),
        };
        if duplicate {
            self.duplicate_response_samples_ignored += 1;
            return false;
        }
        match response_id {
            Some(id) => {
                self.seen_response_ids.insert(id.to_owned());
                self.response_by_value
                    .insert(key, SeenResponse::Id(id.to_owned()));
            }
            None => {
                self.response_by_value.insert(key, SeenResponse::Count);
            }
        }
        self.output_from_responses += output_tokens;
        true
    }

    pub fn note_activity_after_measurement(&mut self) {
        self.activity_after_measurement = true;
    }

    pub fn refresh_measurement(&mut self) {
        let elapsed = self.elapsed_ms;
        if !self.turn_items_complete || elapsed <= 0 {
            return;
        }
        let output = self.turn_output_tokens();
        if output <= 0 {
            return;
        }
        if elapsed == self.last_fold_generation_ms && output == self.last_fold_output_tokens {
            return;
        }
        let sample = 1000.0 * output as f64 / elapsed as f64;
        if !is_usable_tps(sample) || sample > IMPLAUSIBLE_TPS {
            return;
        }
        self.last_fold_generation_ms = elapsed;
        self.last_fold_output_tokens = output;
        self.activity_after_measurement = false;
        self.raw_last_sample = Some(sample);
        self.sample_count += 1;
        let ema = match self.ema {
            Some(previous) => SMOOTHING_ALPHA * sample + (1.0 - SMOOTHING_ALPHA) * previous,
            None => sample,
        };
        self.ema = Some(ema);
        self.smoothed_tps = Some(ema);
    }

    pub fn turn_id(&self) -> Option<&str> {
        self.turn_id.as_deref()
    }

    pub fn turn_items_complete(&self) -> bool {
        self.turn_items_complete
    }

    pub fn is_streaming(&self) -> bool {
        self.streaming
    }

    pub fn merged_model_elapsed_ms(&self) -> i64 {
        self.elapsed_ms
    }

    pub fn first_item_start_ms(&self) -> Option<i64> {
        self.first_item_start_ms
    }

    pub fn last_item_end_ms(&self) -> Option<i64> {
        self.last_item_end_ms
    }

    pub fn turn_output_tokens(&self) -> i64 {
        let exact = self
            .output_from_responses
            .max(self.output_from_thread_delta);
        if exact > 0 {
            exact
        } else {
            self.output_from_turn_usage
        }
    }

    pub fn model_intervals(&self) -> &[(i64, i64)] {
        &self.intervals
    }

    pub fn raw_last_sample(&self) -> Option<f64> {
        self.raw_last_sample
    }

    pub fn sample_count(&self) -> u32 {
        self.sample_count
    }

    pub fn smoothed_tps(&self) -> Option<f64> {
        self.smoothed_tps
    }

    pub fn last_turn_tps(&self) -> Option<f64> {
        self.last_turn_tps
    }

    pub fn ttft_ms(&self) -> Option<f64> {
        self.ttft_ms
    }

    pub fn ttft_is_stale(&self) -> bool {
        self.ttft_stale
    }

    pub fn last_end(&self) -> Option<TurnEnd> {
        self.last_end
    }

    pub fn last_turn_duration_ms(&self) -> Option<i64> {
        self.last_turn_duration_ms
    }

    pub fn duplicate_response_samples_ignored(&self) -> u64 {
        self.duplicate_response_samples_ignored
    }

    pub fn is_held(&self) -> bool {
        self.streaming
            && self.smoothed_tps.is_some()
            && (self.activity_after_measurement || self.elapsed_ms > self.last_fold_generation_ms)
    }

    pub fn display_tps(&self) -> Option<f64> {
        if self.streaming {
            self.smoothed_tps
        } else {
            self.smoothed_tps.or(self.last_turn_tps)
        }
    }

    pub fn state_description(&self) -> &'static str {
        if self.streaming {
            if self.smoothed_tps.is_some() {
                "generating"
            } else {
                "waiting"
            }
        } else if self.last_end == Some(TurnEnd::Aborted) {
            "aborted"
        } else if self.smoothed_tps.is_none() && self.last_turn_tps.is_none() {
            "idle"
        } else {
            "completed"
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MetricsSnapshot {
    pub thread_id: Option<String>,
    pub source: &'static str,
    pub turn_id: Option<String>,
    pub streaming: bool,
    pub tps_state: &'static str,
    pub input_tokens: i64,
    pub cached_input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub total_only: bool,
    pub tps: Option<f64>,
    pub tps_held: bool,
    pub last_turn_tps: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub ttft_stale: bool,
    pub merged_model_elapsed_ms: i64,
    pub turn_output_tokens: i64,
    pub model_intervals: Vec<(i64, i64)>,
    pub carrier: &'static str,
    pub dedup_ignored: u64,
    pub baseline_source: &'static str,
    pub rollout_offset: u64,
    pub waiting: bool,
    pub generation: u64,
    pub warnings: Vec<String>,
}

impl MetricsSnapshot {
    pub fn waiting(source: &'static str) -> Self {
        Self {
            thread_id: None,
            source,
            turn_id: None,
            streaming: false,
            tps_state: "idle",
            input_tokens: 0,
            cached_input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            total_only: false,
            tps: None,
            tps_held: false,
            last_turn_tps: None,
            ttft_ms: None,
            ttft_stale: false,
            merged_model_elapsed_ms: 0,
            turn_output_tokens: 0,
            model_intervals: Vec::new(),
            carrier: "none",
            dedup_ignored: 0,
            baseline_source: "none",
            rollout_offset: 0,
            waiting: true,
            generation: 0,
            warnings: Vec::new(),
        }
    }

    pub fn status_text(&self) -> Option<String> {
        if !self.waiting {
            return None;
        }
        Some(match &self.thread_id {
            Some(thread_id) => format!("等待会话 {}… 的 token 数据", short_id(Some(thread_id), 8)),
            None if self.source == "none" => String::from("正在寻找当前 Codex 会话…"),
            None => String::from("等待当前会话…"),
        })
    }

    pub fn has_usage(&self) -> bool {
        self.total_tokens > 0 || self.input_tokens > 0 || self.output_tokens > 0
    }

    pub fn display_total(&self) -> i64 {
        if self.total_only {
            self.total_tokens
        } else {
            self.input_tokens.saturating_add(self.output_tokens)
        }
    }

    pub fn capsule_variants(&self) -> [String; 4] {
        let tps = fmt_tps(self.tps, self.tps_held);
        let latency = fmt_ttft_seconds(self.ttft_ms, self.ttft_stale);
        let leading = latency
            .as_deref()
            .map(|value| format!("{SEPARATOR}TTFT {value}"))
            .unwrap_or_default();
        let bare = latency
            .as_deref()
            .map(|value| format!("{SEPARATOR}{value}"))
            .unwrap_or_default();
        let tokens = if self.has_usage() {
            compact_tokens(self.display_total())
        } else {
            String::from("--")
        };
        let cache = if self.has_usage() && !self.total_only {
            fmt_cache_percent_compact(self.input_tokens, self.cached_input_tokens)
        } else {
            String::from("--")
        };
        [
            format!("⚡ {tps} tok/s{leading}{SEPARATOR}{tokens} tok{SEPARATOR}Cache {cache}"),
            format!("⚡ {tps} t/s{bare}{SEPARATOR}{tokens}{SEPARATOR}{cache}"),
            if latency.is_none() {
                format!("{tps} t/s{SEPARATOR}{tokens}{SEPARATOR}{cache}")
            } else {
                format!("{tps} t/s{leading}")
            },
            format!("{tokens}{SEPARATOR}{cache}"),
        ]
    }

    pub fn capsule_text(&self) -> String {
        self.capsule_variants()[0].clone()
    }

    pub fn detail_rows(&self) -> Vec<(&'static str, String)> {
        let tps = fmt_tps(self.tps, self.tps_held);
        let ttft = fmt_ttft_seconds(self.ttft_ms, self.ttft_stale);
        let mut rows = Vec::new();
        rows.push((
            "输出速度",
            match &ttft {
                Some(latency) => format!("{tps} tok/s{SEPARATOR}TTFT {latency}"),
                None => format!("{tps} tok/s"),
            },
        ));
        if self.has_usage() {
            rows.push(("总 Token", fmt_thousands(self.display_total())));
            if self.total_only {
                rows.push(("用量", String::from("仅状态库累计总数")));
            } else {
                rows.push(("输入", fmt_thousands(self.input_tokens)));
                rows.push(("输出", fmt_thousands(self.output_tokens)));
                rows.push(("缓存命中", fmt_thousands(self.cached_input_tokens)));
                rows.push((
                    "缓存命中率",
                    fmt_cache_percent(self.input_tokens, self.cached_input_tokens),
                ));
                rows.push((
                    "缓存未命中",
                    fmt_thousands((self.input_tokens - self.cached_input_tokens).max(0)),
                ));
            }
        }
        rows.push((
            "本轮输出",
            format!(
                "{} token / {} ms",
                self.turn_output_tokens, self.merged_model_elapsed_ms
            ),
        ));
        rows.push(("会话", short_id(self.thread_id.as_deref(), 8)));
        rows.push(("来源", self.source.to_owned()));
        rows.push(("状态", self.tps_state.to_owned()));
        rows.push(("基线", self.baseline_source.to_owned()));
        rows
    }

    pub fn diagnostic_block(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        let mut row = |label: &str, value: &str| {
            lines.push(format!("{}{}", format_args!("{:<21}", label), value));
        };
        row("Active thread source:", self.source);
        row("Current thread:", &short_id(self.thread_id.as_deref(), 8));
        row("Turn:", &short_id(self.turn_id.as_deref(), 8));
        row("Streaming:", if self.streaming { "true" } else { "false" });
        row("TPS state:", self.tps_state);
        row(
            "Input:",
            &if self.total_only {
                String::from("--")
            } else {
                self.input_tokens.to_string()
            },
        );
        row(
            "Cached:",
            &if self.total_only {
                String::from("--")
            } else {
                self.cached_input_tokens.to_string()
            },
        );
        row(
            "Output:",
            &if self.total_only {
                String::from("--")
            } else {
                self.output_tokens.to_string()
            },
        );
        row("Total:", &self.display_total().to_string());
        row(
            "Cache hit:",
            &if self.total_only {
                String::from("--")
            } else {
                fmt_cache_percent(self.input_tokens, self.cached_input_tokens)
            },
        );
        row(
            "Merged model elapsed ms:",
            &self.merged_model_elapsed_ms.to_string(),
        );
        row("Turn output tokens:", &self.turn_output_tokens.to_string());
        let intervals = if self.model_intervals.is_empty() {
            String::from("none")
        } else {
            self.model_intervals
                .iter()
                .take(12)
                .map(|(start, end)| format!("[{start},{end}]"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        row("Model intervals:", &intervals);
        row("Current realtime TPS:", &fmt_tps_float(self.tps));
        row("Last completed TPS:", &fmt_tps_float(self.last_turn_tps));
        row(
            "TTFT ms:",
            &match self.ttft_ms {
                Some(ttft) if self.ttft_stale => format!("{} (last turn)", fmt_fixed(ttft, 0)),
                Some(ttft) => fmt_fixed(ttft, 0),
                None => String::from("--"),
            },
        );
        row("Carrier:", self.carrier);
        row(
            "Dedup:",
            &if self.dedup_ignored > 0 {
                format!(
                    "{} usage record(s) ignored as duplicate",
                    self.dedup_ignored
                )
            } else {
                String::from("none")
            },
        );
        row("Rollout offset:", &self.rollout_offset.to_string());
        row("Baseline source:", self.baseline_source);
        row(
            "Warnings:",
            &if self.warnings.is_empty() {
                String::from("none")
            } else {
                self.warnings.join(", ")
            },
        );
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: Option<f64>, expected: f64) -> bool {
        match actual {
            Some(value) => (value - expected).abs() < 1e-9,
            None => false,
        }
    }

    #[test]
    fn fmt_fixed_rounds_half_away_from_zero_on_shortest_digits() {
        assert_eq!(fmt_fixed(2.866, 2), "2.87");
        assert_eq!(fmt_fixed(1.2, 2), "1.20");
        assert_eq!(fmt_fixed(92.72727272727273, 2), "92.73");
        assert_eq!(fmt_fixed(0.5, 0), "1");
        assert_eq!(fmt_fixed(2.5, 0), "3");
        assert_eq!(fmt_fixed(146.49999999999997, 0), "146");
        assert_eq!(fmt_fixed(1.25, 1), "1.3");
        assert_eq!(fmt_fixed(1.005, 2), "1.01");
        assert_eq!(fmt_fixed(999.6, 0), "1000");
        assert_eq!(fmt_fixed(0.06, 1), "0.1");
        assert_eq!(fmt_fixed(0.04, 0), "0");
        assert_eq!(fmt_fixed(-0.4, 0), "0");
        assert_eq!(fmt_fixed(-2.5, 0), "-3");
        assert_eq!(fmt_fixed(0.0, 2), "0.00");
        assert_eq!(fmt_fixed(f64::NAN, 0), "--");
    }

    #[test]
    fn token_formats_match_reference() {
        assert_eq!(compact_tokens(843), "843");
        assert_eq!(compact_tokens(999), "999");
        assert_eq!(compact_tokens(1_000), "1.0K");
        assert_eq!(compact_tokens(12_400), "12.4K");
        assert_eq!(compact_tokens(221_700), "221.7K");
        assert_eq!(compact_tokens(999_999), "1000.0K");
        assert_eq!(compact_tokens(1_000_000), "1.0M");
        assert_eq!(compact_tokens(5_699_084), "5.7M");
        assert_eq!(fmt_thousands(5_699_084), "5,699,084");
        assert_eq!(fmt_thousands(-1234), "-1,234");
    }

    #[test]
    fn cache_and_tps_formats_match_reference() {
        assert_eq!(cache_hit_percent(0, 0), None);
        assert_eq!(fmt_cache_percent_compact(0, 0), "--");
        assert_eq!(fmt_cache_percent_compact(1_000, 1_000), "100%");
        assert_eq!(fmt_cache_percent(220_000, 204_000), "92.73%");
        assert_eq!(fmt_cache_percent_compact(220_000, 204_000), "93%");
        assert_eq!(fmt_tps(None, false), "--");
        assert!(!is_usable_tps(0.0));
        assert!(!is_usable_tps(-5.0));
        assert!(!is_usable_tps(f64::INFINITY));
        assert!(!is_usable_tps(f64::NAN));
        assert_eq!(fmt_tps(Some(192.4), true), "~192");
        assert_eq!(fmt_tps(Some(0.0), false), "--");
        assert_eq!(fmt_tps_float(Some(2333.76)), "2333.8");
        assert_eq!(fmt_tps_float(None), "--");
        assert_eq!(
            fmt_ttft_seconds(Some(2866.0), false).as_deref(),
            Some("2.87s")
        );
        assert_eq!(
            fmt_ttft_seconds(Some(900.0), true).as_deref(),
            Some("~0.90s")
        );
        assert_eq!(fmt_ttft_seconds(None, false), None);
        assert_eq!(fmt_ttft_seconds(Some(-1.0), false), None);
        assert_eq!(short_id(Some("01a2937a-0591"), 8), "01a2937a");
        assert_eq!(short_id(None, 8), "--");
    }

    fn usage_snapshot() -> MetricsSnapshot {
        MetricsSnapshot {
            tps: Some(192.0),
            input_tokens: 2_400_000,
            output_tokens: 0,
            total_tokens: 2_400_000,
            cached_input_tokens: 2_280_000,
            ..MetricsSnapshot::waiting("desktop-route")
        }
    }

    #[test]
    fn capsule_variants_match_reference() {
        let variants = usage_snapshot().capsule_variants();
        assert_eq!(variants[0], "⚡ 192 tok/s · 2.4M tok · Cache 95%");
        assert_eq!(variants[1], "⚡ 192 t/s · 2.4M · 95%");
        assert_eq!(variants[2], "192 t/s · 2.4M · 95%");
        assert_eq!(variants[3], "2.4M · 95%");

        let mut snapshot = usage_snapshot();
        snapshot.ttft_ms = Some(2866.0);
        let variants = snapshot.capsule_variants();
        assert!(variants[0].contains("TTFT 2.87s"));
        assert_eq!(
            variants[0],
            "⚡ 192 tok/s · TTFT 2.87s · 2.4M tok · Cache 95%"
        );
        assert_eq!(variants[1], "⚡ 192 t/s · 2.87s · 2.4M · 95%");
        assert_eq!(variants[2], "192 t/s · TTFT 2.87s");
        assert_eq!(variants[3], "2.4M · 95%");

        snapshot.ttft_stale = true;
        assert_eq!(
            snapshot.capsule_variants()[0],
            "⚡ 192 tok/s · TTFT ~2.87s · 2.4M tok · Cache 95%"
        );
    }

    #[test]
    fn waiting_capsule_has_four_levels() {
        let variants = MetricsSnapshot::waiting("none").capsule_variants();
        assert_eq!(
            variants,
            [
                "⚡ -- tok/s · -- tok · Cache --",
                "⚡ -- t/s · -- · --",
                "-- t/s · -- · --",
                "-- · --",
            ]
        );
        assert_eq!(variants[0], WAITING_CAPSULE_TEXT);
    }

    #[test]
    fn total_only_baseline_shows_no_cache_rate() {
        let mut snapshot = MetricsSnapshot::waiting("sqlite-fallback");
        snapshot.total_only = true;
        snapshot.total_tokens = 12_345;
        snapshot.baseline_source = "state-db";
        let variants = snapshot.capsule_variants();
        assert_eq!(variants[0], "⚡ -- tok/s · 12.3K tok · Cache --");
        assert_eq!(snapshot.display_total(), 12_345);
        assert!(
            snapshot
                .detail_rows()
                .iter()
                .any(|(label, _)| *label == "用量")
        );
    }

    #[test]
    fn total_only_diagnostic_hides_unknown_breakdown() {
        let mut snapshot = MetricsSnapshot::waiting("sqlite-fallback");
        snapshot.total_only = true;
        snapshot.input_tokens = 12_345;
        snapshot.cached_input_tokens = 0;
        snapshot.output_tokens = 0;
        snapshot.total_tokens = 12_345;
        snapshot.baseline_source = "state-db";
        let block = snapshot.diagnostic_block();
        assert!(block.contains("\nInput:               --\n"));
        assert!(block.contains("\nCached:              --\n"));
        assert!(block.contains("\nOutput:              --\n"));
        assert!(block.contains("\nTotal:               12345\n"));
        assert!(block.contains("\nCache hit:           --\n"));

        let known_zero = MetricsSnapshot::waiting("desktop-route");
        let block = known_zero.diagnostic_block();
        assert!(block.contains("\nInput:               0\n"));
        assert!(block.contains("\nCached:              0\n"));
        assert!(block.contains("\nOutput:              0\n"));
        assert!(block.contains("\nTotal:               0\n"));
    }

    #[test]
    fn intervals_merge_when_touching_or_overlapping() {
        let mut tracker = TpsTracker::new();
        tracker.begin_turn(Some("turn-union"), true, 0, false);
        tracker.observe_model_output_item(0, 5_000);
        tracker.observe_model_output_item(4_000, 10_000);
        assert_eq!(tracker.merged_model_elapsed_ms(), 10_000);
        assert_eq!(tracker.model_intervals(), &[(0, 10_000)]);
        tracker.observe_model_output_item(20_000, 25_000);
        tracker.observe_model_output_item(10_000, 20_000);
        assert_eq!(tracker.merged_model_elapsed_ms(), 25_000);
        assert_eq!(tracker.model_intervals(), &[(0, 25_000)]);
        tracker.observe_model_output_item(-5_000, 0);
        assert_eq!(tracker.model_intervals(), &[(-5_000, 25_000)]);
    }

    #[test]
    fn implausible_items_are_dropped_whole() {
        let mut tracker = TpsTracker::new();
        tracker.begin_turn(Some("turn"), true, 0, false);
        tracker.observe_model_output_item(1_000, 900);
        tracker.observe_model_output_item(0, MAX_ITEM_DURATION_MS + 1);
        assert_eq!(tracker.merged_model_elapsed_ms(), 0);
        assert!(tracker.model_intervals().is_empty());
        assert_eq!(tracker.last_item_end_ms(), Some(MAX_ITEM_DURATION_MS + 1));
    }

    #[test]
    fn identical_reading_does_not_resmooth() {
        let mut tracker = TpsTracker::new();
        tracker.begin_turn(Some("turn"), true, 0, false);
        tracker.observe_model_output_item(0, 4_000);
        tracker.observe_response_output(Some("resp-1"), TokenUsage::new(1_000, 900, 500));
        tracker.refresh_measurement();
        tracker.refresh_measurement();
        assert_eq!(tracker.sample_count(), 1);
        assert!(close(tracker.smoothed_tps(), 125.0));
        assert!(close(tracker.raw_last_sample(), 125.0));

        tracker.observe_model_output_item(5_000, 8_000);
        assert!(tracker.is_held());
        tracker.observe_response_output(Some("resp-2"), TokenUsage::new(2_000, 1_800, 500));
        tracker.refresh_measurement();
        assert_eq!(tracker.sample_count(), 2);
        assert_eq!(tracker.merged_model_elapsed_ms(), 7_000);
        assert!(close(
            tracker.smoothed_tps(),
            0.35 * (1_000_000.0 / 7_000.0) + 0.65 * 125.0
        ));
        assert!(!tracker.is_held());
        tracker.note_activity_after_measurement();
        assert!(tracker.is_held());
    }

    #[test]
    fn response_dedup_prefers_response_id_then_value_key() {
        let mut tracker = TpsTracker::new();
        tracker.begin_turn(Some("turn"), true, 0, false);
        let usage = TokenUsage::new(10_000, 9_000, 500);
        assert!(tracker.observe_response_output(Some("resp-a"), usage));
        assert!(!tracker.observe_response_output(Some("resp-a"), usage));
        assert!(!tracker.observe_response_output(None, usage));
        assert!(tracker.observe_response_output(Some("resp-b"), usage));
        assert!(!tracker.observe_response_output(None, usage));
        let other = TokenUsage::new(20_000, 18_000, 700);
        assert!(tracker.observe_response_output(None, other));
        assert!(!tracker.observe_response_output(None, other));
        assert!(tracker.observe_response_output(None, TokenUsage::new(30_000, 27_000, 900)));
        assert!(
            !tracker.observe_response_output(Some("resp-c"), TokenUsage::new(30_000, 27_000, 900))
        );
        assert_eq!(tracker.turn_output_tokens(), 2_600);
        assert_eq!(tracker.duplicate_response_samples_ignored(), 5);
    }

    #[test]
    fn turn_output_takes_the_larger_trusted_source() {
        let mut tracker = TpsTracker::new();
        tracker.begin_turn(Some("turn-1"), true, 0, false);
        tracker.observe_thread_cumulative_output(1_400, true);
        assert_eq!(tracker.turn_output_tokens(), 0);
        tracker.observe_response_output(Some("resp"), TokenUsage::new(0, 0, 1_400));
        assert_eq!(tracker.turn_output_tokens(), 1_400);

        tracker.begin_turn(Some("turn-2"), true, 1_400, true);
        tracker.observe_thread_cumulative_output(1_700, true);
        assert_eq!(tracker.turn_output_tokens(), 300);
        tracker.observe_turn_usage_output(9_000);
        assert_eq!(tracker.turn_output_tokens(), 300);

        tracker.begin_turn(Some("turn-3"), true, 1_700, true);
        tracker.observe_turn_usage_output(800);
        assert_eq!(tracker.turn_output_tokens(), 800);
    }

    #[test]
    fn ttft_carries_into_the_next_turn_marked_stale() {
        let mut tracker = TpsTracker::new();
        tracker.begin_turn(Some("turn-1"), true, 0, false);
        tracker.complete_turn(Some(20_000), Some(1_200));
        assert_eq!(tracker.ttft_ms(), Some(1_200.0));
        assert!(!tracker.ttft_is_stale());
        assert!(close(
            tracker.last_turn_duration_ms().map(|ms| ms as f64),
            20_000.0
        ));

        tracker.begin_turn(Some("turn-2"), true, 0, false);
        assert_eq!(tracker.ttft_ms(), Some(1_200.0));
        assert!(tracker.ttft_is_stale());
        tracker.complete_turn(Some(9_000), Some(900));
        assert!(!tracker.ttft_is_stale());
    }

    #[test]
    fn abort_keeps_reading_without_fabricating_completion() {
        let mut tracker = TpsTracker::new();
        tracker.begin_turn(Some("turn"), true, 0, false);
        tracker.observe_model_output_item(0, 2_000);
        tracker.observe_response_output(Some("resp"), TokenUsage::new(1_000, 800, 600));
        tracker.refresh_measurement();
        tracker.mark_streaming(false);
        tracker.abort_turn();
        assert!(!tracker.is_streaming());
        assert!(close(tracker.display_tps(), 300.0));
        assert_eq!(tracker.ttft_ms(), None);
        assert_eq!(tracker.last_turn_duration_ms(), None);
        assert_eq!(tracker.state_description(), "aborted");

        tracker.begin_turn(Some("next"), true, 0, false);
        assert_eq!(tracker.display_tps(), None);
        assert_eq!(tracker.state_description(), "waiting");
    }

    #[test]
    fn diagnostic_block_keeps_reference_labels() {
        let mut snapshot = usage_snapshot();
        snapshot.thread_id = Some("11111111-1111-7111-8111-111111111111".to_owned());
        snapshot.turn_id = Some("bbbb0000-0000-7000-8000-000000000002".to_owned());
        snapshot.ttft_ms = Some(900.0);
        snapshot.dedup_ignored = 24;
        let block = snapshot.diagnostic_block();
        assert!(block.contains("Active thread source:desktop-route\n"));
        assert!(block.contains("\nTPS state:           idle\n"));
        assert!(block.contains("\nTotal:               2400000\n"));
        assert!(block.contains("\nCache hit:           95.00%\n"));
        assert!(block.contains("\nTTFT ms:             900\n"));
        assert!(block.contains("\nDedup:               24 usage record(s) ignored as duplicate\n"));
        assert!(block.trim_end().ends_with("Warnings:            none"));
        assert!(block.lines().all(|line| line.len() >= 21));
    }
}

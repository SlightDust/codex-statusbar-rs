use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use codex_statusbar_rs::rollout::{MAX_LINE_BYTES, Poll, RolloutFile, RolloutStreamState};

const SESSION: &str = "11111111-1111-7111-8111-111111111111";
const META: &str = r#"{"type":"session_meta","payload":{"id":"11111111-1111-7111-8111-111111111111","originator":"Codex Desktop"}}"#;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("codex-statusbar-rs-{}-{name}", std::process::id()));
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

fn started(turn: &str) -> String {
    format!(r#"{{"type":"event_msg","payload":{{"type":"task_started","turn_id":"{turn}"}}}}"#)
}

fn completed(turn: &str) -> String {
    format!(
        r#"{{"type":"event_msg","payload":{{"type":"task_complete","turn_id":"{turn}","duration_ms":9000,"time_to_first_token_ms":1200}}}}"#
    )
}

fn item(turn: &str, item_type: &str, start: i64, end: i64) -> String {
    format!(
        r#"{{"type":"event_msg","payload":{{"type":"item_completed","thread_id":"{SESSION}","turn_id":"{turn}","item":{{"type":"{item_type}"}},"started_at_ms":{start},"completed_at_ms":{end}}}}}"#
    )
}

fn usage_body(input: i64, cached: i64, output: i64) -> String {
    format!(
        r#"{{"input_tokens":{input},"cached_input_tokens":{cached},"output_tokens":{output},"total_tokens":{}}}"#,
        input + output
    )
}

fn record(
    turn: &str,
    response: &str,
    cumulative_input: i64,
    cumulative_output: i64,
    turn_output: i64,
) -> String {
    let cumulative = usage_body(cumulative_input, cumulative_input / 2, cumulative_output);
    let response_usage = usage_body(1_000, 500, turn_output);
    format!(
        r#"{{"type":"token_usage_record","payload":{{"thread_id":"{SESSION}","turn_id":"{turn}","response_id":"{response}","usage":{response_usage},"turn_token_usage":{cumulative},"thread_token_usage":{cumulative}}}}}"#
    )
}

fn turn_lines(
    turn: &str,
    base: i64,
    cumulative_input: i64,
    cumulative_output: i64,
    turn_output: i64,
) -> Vec<String> {
    vec![
        started(turn),
        item(turn, "Reasoning", base, base + 2_000),
        record(
            turn,
            &format!("resp-{turn}"),
            cumulative_input,
            cumulative_output,
            turn_output,
        ),
        completed(turn),
    ]
}

fn turn_a() -> Vec<String> {
    turn_lines("turn-a", 1_000, 1_000, 600, 600)
}

fn turn_b() -> Vec<String> {
    turn_lines("turn-b", 5_000, 2_000, 1_050, 450)
}

fn join(lines: &[String]) -> String {
    let mut text = String::new();
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    text
}

fn append(path: &PathBuf, text: &str) {
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn open_initialized(path: &PathBuf, state: &mut RolloutStreamState) -> RolloutFile {
    let mut file = RolloutFile::open(path).unwrap();
    file.initialize(state).unwrap();
    file
}

#[test]
fn initialize_reads_the_tail_and_poll_follows_appends() {
    let dir = TempDir::new("tail");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);
    assert_eq!(state.tracker.turn_id(), Some("turn-a"));
    assert_eq!(state.output_tokens(), 600);
    assert_eq!(state.tracker.turn_output_tokens(), 600);
    assert_eq!(state.line_count(), 5);
    assert!(!file.tail_was_extended);
    assert_eq!(file.tail_window_bytes, file.length());
    assert_eq!(file.offset(), file.length());
    assert!(state.warning_list().is_empty());
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Unchanged);

    append(&path, &join(&turn_b()));
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.tracker.turn_id(), Some("turn-b"));
    assert_eq!(state.output_tokens(), 1_050);
    assert_eq!(state.tracker.turn_output_tokens(), 450);
    assert_eq!(state.tracker.merged_model_elapsed_ms(), 2_000);
    assert_eq!(state.line_count(), 9);
    assert_eq!(file.offset(), file.length());
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Unchanged);
}

#[test]
fn partial_line_waits_for_its_newline() {
    let dir = TempDir::new("partial");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);

    let line = record("turn-b", "resp-turn-b", 2_000, 1_050, 450);
    let (head, tail) = line.split_at(line.len() / 2);
    append(&path, head);
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.tracker.turn_id(), Some("turn-a"));
    assert_eq!(state.line_count(), 5);
    assert_eq!(file.offset(), file.length());
    assert!(state.warning_list().is_empty());

    append(&path, &format!("{tail}\n"));
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.tracker.turn_id(), Some("turn-b"));
    assert_eq!(state.output_tokens(), 1_050);
    assert_eq!(state.tracker.turn_output_tokens(), 450);
    assert_eq!(state.line_count(), 6);
    assert_eq!(state.duplicate_usage_readings_ignored(), 0);
    assert_eq!(state.tracker.duplicate_response_samples_ignored(), 0);
    assert!(state.warning_list().is_empty());
}

#[test]
fn partial_line_across_many_polls_is_reassembled_once() {
    let dir = TempDir::new("partial-many");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);

    let line = format!("{}\n", started("turn-c"));
    for piece in line.as_bytes().chunks(7) {
        append(&path, std::str::from_utf8(piece).unwrap());
        assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    }
    assert_eq!(state.tracker.turn_id(), Some("turn-c"));
    assert_eq!(state.line_count(), 6);
    assert!(state.warning_list().is_empty());
}

#[test]
fn complete_line_without_newline_is_applied_exactly_once() {
    let dir = TempDir::new("no-newline");
    let path = dir.file("rollout.jsonl");
    fs::write(
        &path,
        format!(
            "{}{}",
            join(&[META.to_owned()]),
            record("turn-x", "resp-x", 1_000, 600, 600)
        ),
    )
    .unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);
    assert_eq!(state.line_count(), 2);
    assert_eq!(state.tracker.turn_id(), Some("turn-x"));
    assert_eq!(state.output_tokens(), 600);
    assert_eq!(file.offset(), file.length());

    append(&path, &format!("\n{}", join(&[started("turn-y")])));
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.line_count(), 3);
    assert_eq!(state.tracker.turn_id(), Some("turn-y"));
    assert_eq!(state.duplicate_usage_readings_ignored(), 0);
    assert_eq!(state.tracker.duplicate_response_samples_ignored(), 0);
    assert!(state.warning_list().is_empty());
}

#[test]
fn truncation_requests_reinitialize() {
    let dir = TempDir::new("truncate");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);
    fs::write(&path, format!("{}\n", join(&[META.to_owned()]))).unwrap();
    assert_eq!(file.poll(&mut state).unwrap(), Poll::NeedsReinitialize);
    file.initialize(&mut state).unwrap();
    assert_eq!(state.line_count(), 1);
    assert_eq!(state.tracker.turn_id(), None);
    assert_eq!(state.total_tokens(), 0);
}

#[test]
fn replacement_with_same_length_requests_reinitialize() {
    let dir = TempDir::new("replace");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);
    let before = fs::read(&path).unwrap();
    let replaced = String::from_utf8(before)
        .unwrap()
        .replace("11111111", "33333333");
    assert_eq!(replaced.len() as u64, file.length());
    fs::write(&path, replaced).unwrap();

    assert_eq!(file.poll(&mut state).unwrap(), Poll::Unchanged);
    file.set_identity_check_interval(Duration::ZERO);
    assert_eq!(file.poll(&mut state).unwrap(), Poll::NeedsReinitialize);
}

#[test]
fn in_place_rewrite_with_the_same_head_requests_reinitialize() {
    let dir = TempDir::new("rewrite");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);
    assert_eq!(state.output_tokens(), 600);

    let mut rewritten = vec![META.to_owned()];
    rewritten.extend(turn_lines("turn-c", 2_000, 1_200, 300, 300));
    let rewritten = join(&rewritten);
    assert!(rewritten.len() as u64 >= file.length());
    fs::write(&path, &rewritten).unwrap();

    file.set_identity_check_interval(Duration::ZERO);
    assert_eq!(file.poll(&mut state).unwrap(), Poll::NeedsReinitialize);
    file.initialize(&mut state).unwrap();
    assert_eq!(state.tracker.turn_id(), Some("turn-c"));
    assert_eq!(state.output_tokens(), 300);

    file.set_identity_check_interval(Duration::from_secs(5));
    append(
        &path,
        &join(&turn_lines("turn-b", 5_000, 2_000, 1_350, 450)),
    );
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.output_tokens(), 1_350);

    let mut later = rewritten.clone();
    later.push_str(&join(&turn_lines("turn-b", 5_000, 2_000, 1_350, 450)));
    let replaced = later.replace("\"turn-c\"", "\"turn-e\"");
    assert_ne!(replaced, later);
    fs::write(
        &path,
        format!(
            "{replaced}{}",
            join(&turn_lines("turn-d", 6_000, 2_000, 1_800, 450))
        ),
    )
    .unwrap();
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.output_tokens(), 1_800);
}

#[test]
fn tail_window_skips_the_first_partial_line() {
    let dir = TempDir::new("window-skip");
    let path = dir.file("rollout.jsonl");
    let padding = format!(
        r#"{{"type":"response_item","payload":{{"output":"{}"}}}}"#,
        "x".repeat(4 * 1024 * 1024 + 100)
    );
    let mut lines = vec![padding, META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let file = open_initialized(&path, &mut state);
    assert_eq!(state.line_count(), 5);
    assert_eq!(state.tracker.turn_id(), Some("turn-a"));
    assert_eq!(state.output_tokens(), 600);
    assert!(state.warning_list().is_empty());
    assert!(!file.tail_was_extended);
    assert_eq!(file.tail_window_bytes, 4 * 1024 * 1024);
}

#[test]
fn tail_window_grows_until_cumulative_usage_is_found() {
    let dir = TempDir::new("window-grow");
    let path = dir.file("rollout.jsonl");
    let filler = format!(
        r#"{{"type":"turn_context","payload":{{"summary":"{}"}}}}"#,
        "x".repeat(1024 * 1024)
    );
    let mut lines = vec![
        META.to_owned(),
        record("turn-a", "resp-turn-a", 1_000, 600, 600),
    ];
    for _ in 0..5 {
        lines.push(filler.clone());
    }
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);
    assert!(state.has_cumulative_usage());
    assert_eq!(state.output_tokens(), 600);
    assert!(file.tail_was_extended);
    assert_eq!(file.tail_window_bytes, file.length());
    assert_eq!(state.line_count(), 7);
    assert!(state.warning_list().is_empty());

    append(&path, &join(&turn_b()));
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.tracker.turn_id(), Some("turn-b"));
    assert_eq!(state.output_tokens(), 1_050);
}

#[test]
fn oversized_unterminated_line_is_skipped() {
    let dir = TempDir::new("oversized");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);

    let first = MAX_LINE_BYTES * 3 / 4;
    append(&path, &"x".repeat(first));
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert!(state.warning_list().is_empty());
    assert_eq!(state.tracker.turn_id(), Some("turn-a"));

    append(&path, &"x".repeat(first));
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.warning_list(), ["oversized-line x1"]);
    assert_eq!(file.offset(), file.length());

    append(&path, &format!("\n{}", join(&turn_b())));
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Updated);
    assert_eq!(state.tracker.turn_id(), Some("turn-b"));
    assert_eq!(state.line_count(), 9);
    assert_eq!(state.output_tokens(), 1_050);
    assert_eq!(state.warning_list(), ["oversized-line x1"]);
}

#[test]
fn multibyte_text_across_chunk_boundaries_stays_intact() {
    let dir = TempDir::new("utf8");
    let path = dir.file("rollout.jsonl");
    let text = "中".repeat(30_000);
    let big = format!(
        r#"{{"type":"event_msg","payload":{{"type":"agent_message","message":"{text}"}}}}"#
    );
    let mut lines = vec![big, META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    open_initialized(&path, &mut state);
    assert_eq!(state.line_count(), 6);
    assert_eq!(state.unknown_records(), 0);
    assert_eq!(state.output_tokens(), 600);
    assert!(state.warning_list().is_empty());
}

#[test]
fn empty_file_waits_for_content() {
    let dir = TempDir::new("empty");
    let path = dir.file("rollout.jsonl");
    fs::write(&path, "").unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);
    assert_eq!(state.line_count(), 0);
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Unchanged);

    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    append(&path, &join(&lines));
    assert_eq!(file.poll(&mut state).unwrap(), Poll::NeedsReinitialize);
    file.initialize(&mut state).unwrap();
    assert_eq!(state.tracker.turn_id(), Some("turn-a"));
    assert_eq!(state.line_count(), 5);
    assert_eq!(file.poll(&mut state).unwrap(), Poll::Unchanged);
}

#[test]
fn unreadable_file_is_an_error_and_keeps_the_last_state() {
    let dir = TempDir::new("missing");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let mut state = RolloutStreamState::new();
    let mut file = open_initialized(&path, &mut state);
    fs::remove_file(&path).unwrap();
    assert!(file.poll(&mut state).is_err());
    assert_eq!(state.tracker.turn_id(), Some("turn-a"));
    assert_eq!(state.output_tokens(), 600);
}

#[test]
fn session_meta_is_read_from_the_first_line_only() {
    let dir = TempDir::new("meta");
    let path = dir.file("rollout.jsonl");
    let mut lines = vec![META.to_owned()];
    lines.extend(turn_a());
    fs::write(&path, join(&lines)).unwrap();

    let meta = codex_statusbar_rs::rollout::read_session_meta(&path)
        .unwrap()
        .unwrap();
    assert_eq!(meta.id.as_deref(), Some(SESSION));
    assert_eq!(meta.originator.as_deref(), Some("Codex Desktop"));
    assert!(!meta.subagent);
    assert!(meta.is_desktop_root());

    let subagent = dir.file("subagent.jsonl");
    fs::write(
        &subagent,
        format!(r#"{{"type":"session_meta","payload":{{"id":"{SESSION}","originator":"Codex Desktop","source":{{"subagent":{{"other":"guardian"}}}},"thread_source":"guardian_review","parent_thread_id":"{SESSION}"}}}}"#),
    )
    .unwrap();
    let meta = codex_statusbar_rs::rollout::read_session_meta(&subagent)
        .unwrap()
        .unwrap();
    assert!(meta.subagent);
    assert!(!meta.is_desktop_root());

    let cli = dir.file("cli.jsonl");
    fs::write(&cli, format!(r#"{{"type":"session_meta","payload":{{"id":"{SESSION}","originator":"codex_exec","source":"exec"}}}}"#)).unwrap();
    assert!(
        !codex_statusbar_rs::rollout::read_session_meta(&cli)
            .unwrap()
            .unwrap()
            .is_desktop_root()
    );

    let not_meta = dir.file("late.jsonl");
    fs::write(&not_meta, join(&turn_a())).unwrap();
    assert_eq!(
        codex_statusbar_rs::rollout::read_session_meta(&not_meta).unwrap(),
        None
    );

    let partial = dir.file("partial.jsonl");
    fs::write(&partial, &META[..META.len() / 2]).unwrap();
    assert_eq!(
        codex_statusbar_rs::rollout::read_session_meta(&partial).unwrap(),
        None
    );
}

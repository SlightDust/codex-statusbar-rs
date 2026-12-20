use std::path::{Path, PathBuf};

use codex_statusbar_rs::metrics::cache_hit_percent;
use codex_statusbar_rs::rollout::{self, RolloutStreamState};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .expect("fixture is UTF-8")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

fn observe(state: &mut RolloutStreamState, lines: &[String]) {
    for line in lines {
        state.observe_line(line.as_bytes());
    }
}

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|value| (value - expected).abs() < 1e-9)
}

#[test]
fn modern_fixture_first_turn() {
    let lines = lines(&fixture("fixture-modern.jsonl"));
    let end_of_turn_a = lines
        .iter()
        .position(|line| line.contains("task_complete"))
        .expect("turn a completes");
    let mut state = RolloutStreamState::new();
    observe(&mut state, &lines[..=end_of_turn_a]);

    assert!(close(state.tracker.smoothed_tps(), 200.0));
    assert!(close(state.tracker.last_turn_tps(), 200.0));
    assert_eq!(state.tracker.merged_model_elapsed_ms(), 7_000);
    assert_eq!(
        state.tracker.model_intervals(),
        &[(1_000, 5_000), (10_000, 13_000)]
    );
    assert_eq!(state.tracker.turn_output_tokens(), 1_400);
    assert_eq!(state.tracker.sample_count(), 1);
    assert_eq!(state.tracker.ttft_ms(), Some(1_200.0));
    assert!(!state.tracker.is_held());
    assert_eq!(state.total_tokens(), 101_400);
}

#[test]
fn modern_fixture_whole_file() {
    let lines = lines(&fixture("fixture-modern.jsonl"));
    let mut state = RolloutStreamState::new();
    observe(&mut state, &lines);

    assert!(close(state.tracker.smoothed_tps(), 100.0));
    assert!(close(state.tracker.last_turn_tps(), 100.0));
    assert!(close(state.tracker.display_tps(), 100.0));
    assert_eq!(state.tracker.state_description(), "completed");
    assert_eq!(state.tracker.merged_model_elapsed_ms(), 3_000);
    assert_eq!(state.tracker.turn_output_tokens(), 300);
    assert_eq!(state.tracker.ttft_ms(), Some(900.0));
    assert_eq!(state.input_tokens(), 220_000);
    assert_eq!(state.cached_input_tokens(), 204_000);
    assert_eq!(state.output_tokens(), 1_700);
    assert_eq!(state.total_tokens(), 221_700);
    assert_ne!(
        state.total_tokens(),
        state.input_tokens() + state.cached_input_tokens() + state.output_tokens()
    );
    assert_eq!(state.input_tokens() - state.cached_input_tokens(), 16_000);
    assert!(
        (cache_hit_percent(state.input_tokens(), state.cached_input_tokens()).unwrap()
            - 92.72727272727273)
            .abs()
            < 1e-9
    );
    assert!(state.warning_list().is_empty());
    assert_eq!(state.line_count(), 13);
    assert_eq!(state.session_meta_originator(), Some("Codex Desktop"));
}

#[test]
fn legacy_fixture_cumulative_usage() {
    let lines = lines(&fixture("fixture-legacy.jsonl"));
    let mut state = RolloutStreamState::new();
    observe(&mut state, &lines);

    assert_eq!(state.input_tokens(), 5_646_305);
    assert_eq!(state.cached_input_tokens(), 5_526_656);
    assert_eq!(state.output_tokens(), 52_779);
    assert_eq!(state.total_tokens(), 5_699_084);
    assert_eq!(state.input_tokens() - state.cached_input_tokens(), 119_649);
    assert_eq!(state.context_window_tokens(), 950_000);
    assert_eq!(state.tracker.display_tps(), None);
    assert_eq!(state.tracker.state_description(), "idle");
    assert!(state.warning_list().is_empty());
}

#[test]
fn replay_prints_per_turn_values() {
    let mut output = Vec::new();
    let summary = rollout::replay(&fixture("fixture-modern.jsonl"), &mut output).unwrap();
    let text = String::from_utf8(output).unwrap();
    assert_eq!(
        text,
        concat!(
            "turn=aaaa0000 state=completed output=1400 model_ms=7000 raw_tps=200.0 tps=200 ttft_ms=1200\n",
            "turn=bbbb0000 state=completed output=300 model_ms=3000 raw_tps=100.0 tps=100 ttft_ms=900\n",
            "cumulative input=220000 cached=204000 output=1700 total=221700 cache=92.73%\n",
            "records lines=13 duplicate_usage=0 duplicate_responses=0 foreign_thread=0 unknown=0\n",
            "warnings=none\n"
        )
    );
    assert_eq!(summary.turns.len(), 2);
    assert_eq!(summary.turns[0].elapsed_ms, 7_000);
    assert_eq!(summary.turns[1].output_tokens, 300);
    assert!(summary.warnings.is_empty());
}

#[test]
fn replay_legacy_fixture_has_no_turns() {
    let mut output = Vec::new();
    let summary = rollout::replay(&fixture("fixture-legacy.jsonl"), &mut output).unwrap();
    let text = String::from_utf8(output).unwrap();
    assert_eq!(
        text,
        concat!(
            "cumulative input=5646305 cached=5526656 output=52779 total=5699084 cache=97.88%\n",
            "records lines=2 duplicate_usage=0 duplicate_responses=0 foreign_thread=0 unknown=0\n",
            "warnings=none\n"
        )
    );
    assert!(summary.turns.is_empty());
    assert_eq!(summary.tps, None);
}

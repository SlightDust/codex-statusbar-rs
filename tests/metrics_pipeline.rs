use codex_statusbar_rs::rollout::{Carrier, RolloutStreamState};

fn usage_body(input: i64, cached: i64, output: i64) -> String {
    format!(
        concat!(
            r#"{{"input_tokens":{input},"cached_input_tokens":{cached},"cache_write_input_tokens":0,"#,
            r#""output_tokens":{output},"reasoning_output_tokens":0,"total_tokens":{total}}}"#
        ),
        input = input,
        cached = cached,
        output = output,
        total = input + output
    )
}

fn task_started(turn_id: &str) -> String {
    format!(r#"{{"type":"event_msg","payload":{{"type":"task_started","turn_id":"{turn_id}"}}}}"#)
}

fn task_complete(turn_id: &str) -> String {
    format!(
        r#"{{"type":"event_msg","payload":{{"type":"task_complete","turn_id":"{turn_id}","duration_ms":30000,"time_to_first_token_ms":1500}}}}"#
    )
}

fn turn_aborted(turn_id: &str) -> String {
    format!(r#"{{"type":"event_msg","payload":{{"type":"turn_aborted","turn_id":"{turn_id}"}}}}"#)
}

fn item_completed(turn_id: &str, item_type: &str, start: i64, end: i64) -> String {
    item_completed_for_thread("t", turn_id, item_type, start, end)
}

fn item_completed_for_thread(
    thread_id: &str,
    turn_id: &str,
    item_type: &str,
    start: i64,
    end: i64,
) -> String {
    format!(
        r#"{{"type":"event_msg","payload":{{"type":"item_completed","thread_id":"{thread_id}","turn_id":"{turn_id}","item":{{"type":"{item_type}","id":"{item_type}-{start}"}},"started_at_ms":{start},"completed_at_ms":{end}}}}}"#
    )
}

fn usage_record(input: i64, cached: i64, output: i64) -> String {
    usage_record_with_key(
        input,
        cached,
        output,
        "turn-dedup",
        &format!("resp-{input}-{output}"),
    )
}

fn usage_record_with_key(
    input: i64,
    cached: i64,
    output: i64,
    turn_id: &str,
    response_id: &str,
) -> String {
    let usage = usage_body(input, cached, output);
    format!(
        r#"{{"type":"token_usage_record","payload":{{"thread_id":"t","turn_id":"{turn_id}","response_id":"{response_id}","usage":{usage},"turn_token_usage":{usage},"thread_token_usage":{usage}}}}}"#
    )
}

fn token_count(input: i64, cached: i64, output: i64) -> String {
    let usage = usage_body(input, cached, output);
    format!(
        r#"{{"type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{usage},"last_token_usage":{usage},"model_context_window":950000}}}}}}"#
    )
}

fn observe(state: &mut RolloutStreamState, records: &[String]) {
    for record in records {
        state.observe_line(record.as_bytes());
    }
}

fn total_of(records: &[String]) -> i64 {
    let mut state = RolloutStreamState::new();
    observe(&mut state, records);
    state.total_tokens()
}

fn feed_turn(
    state: &mut RolloutStreamState,
    turn_id: &str,
    items: &[(&str, i64, i64)],
    output_tokens: i64,
) {
    observe(state, &[task_started(turn_id)]);
    for (item_type, start, end) in items {
        observe(state, &[item_completed(turn_id, item_type, *start, *end)]);
    }
    observe(
        state,
        &[
            usage_record_with_key(
                1_000 + output_tokens,
                900,
                output_tokens,
                turn_id,
                &format!("resp-{turn_id}"),
            ),
            task_complete(turn_id),
        ],
    );
}

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|value| (value - expected).abs() < 1e-9)
}

#[test]
fn repeated_identical_readings_are_not_counted_twice() {
    let reading = token_count(10_000, 8_000, 500);
    assert_eq!(
        total_of(&[reading.clone(), reading.clone(), reading]),
        10_500
    );

    let reading = usage_record(10_000, 8_000, 500);
    assert_eq!(total_of(&[reading.clone(), reading]), 10_500);

    assert_eq!(
        total_of(&[
            token_count(10_000, 8_000, 500),
            usage_record(10_000, 8_000, 500),
            token_count(10_000, 8_000, 500),
            usage_record(10_000, 8_000, 500),
        ]),
        10_500
    );
}

#[test]
fn cumulative_readings_take_the_last_value_never_the_sum() {
    assert_eq!(
        total_of(&[
            token_count(10_000, 8_000, 500),
            token_count(20_000, 16_000, 900),
            token_count(30_000, 24_000, 1_400),
        ]),
        31_400
    );
    assert_eq!(
        total_of(&[
            token_count(10_000, 8_000, 500),
            usage_record(20_000, 16_000, 900),
            token_count(20_000, 16_000, 900),
            usage_record(30_000, 24_000, 1_400),
        ]),
        31_400
    );
}

#[test]
fn both_carriers_per_response_are_not_double_counted() {
    let mut state = RolloutStreamState::new();
    for turn in 0..3 {
        let input = 10_000 + turn * 10_000;
        let output = 500 + turn * 400;
        observe(
            &mut state,
            &[
                usage_record(input, 8_000, output),
                token_count(input, 8_000, output),
            ],
        );
    }
    assert_eq!(state.total_tokens(), 31_300);
    assert_eq!(state.input_tokens(), 30_000);
    assert_eq!(state.output_tokens(), 1_300);
    assert_eq!(state.carrier(), Carrier::TokenUsageRecord);
    assert_eq!(state.duplicate_usage_readings_ignored(), 3);
}

#[test]
fn interleaved_carriers_are_both_recorded() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            token_count(10_000, 8_000, 500),
            usage_record(20_000, 16_000, 900),
            token_count(20_000, 16_000, 900),
            usage_record(30_000, 24_000, 1_400),
            token_count(30_000, 24_000, 1_400),
        ],
    );
    assert_eq!(state.total_tokens(), 31_400);
    assert_eq!(state.carrier(), Carrier::Both);
    assert_eq!(state.duplicate_usage_readings_ignored(), 2);
}

#[test]
fn same_response_via_both_carriers_counts_once() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            task_started("turn-dc"),
            item_completed("turn-dc", "Reasoning", 0, 4_000),
            usage_record_with_key(10_000, 9_000, 500, "turn-dc", "resp-dc"),
            token_count(10_000, 9_000, 500),
            task_complete("turn-dc"),
        ],
    );
    assert_eq!(state.tracker.turn_output_tokens(), 500);
    assert!(close(state.tracker.smoothed_tps(), 125.0));
    assert_eq!(state.tracker.duplicate_response_samples_ignored(), 1);
}

#[test]
fn thread_sized_turn_usage_is_not_the_turn_numerator() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            task_started("turn-te"),
            item_completed("turn-te", "Reasoning", 0, 2_000),
            usage_record_with_key(2_000_000, 1_900_000, 900, "turn-te", "resp-te"),
            task_complete("turn-te"),
        ],
    );
    assert_eq!(state.tracker.turn_output_tokens(), 900);
    assert!(close(state.tracker.smoothed_tps(), 450.0));
}

#[test]
fn overlapping_windows_union_instead_of_summing() {
    let mut overlapping = RolloutStreamState::new();
    feed_turn(
        &mut overlapping,
        "turn-union",
        &[("Reasoning", 0, 5_000), ("AgentMessage", 4_000, 10_000)],
        1_000,
    );
    assert_eq!(overlapping.tracker.merged_model_elapsed_ms(), 10_000);
    assert_eq!(overlapping.tracker.model_intervals(), &[(0, 10_000)]);
    assert!(close(overlapping.tracker.smoothed_tps(), 100.0));

    let mut with_tool = RolloutStreamState::new();
    feed_turn(
        &mut with_tool,
        "turn-tool",
        &[
            ("Reasoning", 0, 5_000),
            ("CommandExecution", 4_500, 6_000),
            ("AgentMessage", 4_000, 10_000),
            ("CommandExecution", 10_000, 25_000),
        ],
        1_000,
    );
    assert_eq!(with_tool.tracker.merged_model_elapsed_ms(), 10_000);
    assert_eq!(with_tool.tracker.model_intervals(), &[(0, 10_000)]);
    assert!(close(with_tool.tracker.smoothed_tps(), 100.0));

    let mut disjoint = RolloutStreamState::new();
    feed_turn(
        &mut disjoint,
        "turn-disjoint",
        &[("Reasoning", 0, 5_000), ("AgentMessage", 20_000, 25_000)],
        800,
    );
    assert_eq!(disjoint.tracker.merged_model_elapsed_ms(), 10_000);
    assert_eq!(
        disjoint.tracker.model_intervals(),
        &[(0, 5_000), (20_000, 25_000)]
    );
    assert!(close(disjoint.tracker.smoothed_tps(), 80.0));

    let mut adjacent = RolloutStreamState::new();
    feed_turn(
        &mut adjacent,
        "turn-adjacent",
        &[("Reasoning", 0, 5_000), ("AgentMessage", 5_000, 8_000)],
        600,
    );
    assert_eq!(adjacent.tracker.merged_model_elapsed_ms(), 8_000);
    assert_eq!(adjacent.tracker.model_intervals(), &[(0, 8_000)]);
}

#[test]
fn duplicate_item_events_do_not_extend_the_union() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            task_started("turn-dup"),
            item_completed("turn-dup", "Reasoning", 0, 4_000),
            item_completed("turn-dup", "Reasoning", 0, 4_000),
            usage_record_with_key(1_000, 900, 500, "turn-dup", "resp-dup"),
        ],
    );
    assert_eq!(state.tracker.merged_model_elapsed_ms(), 4_000);
    assert_eq!(state.tracker.turn_output_tokens(), 500);
    assert!(close(state.tracker.smoothed_tps(), 125.0));
}

#[test]
fn invalid_item_windows_are_ignored_whole() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            task_started("turn-bad"),
            item_completed("turn-bad", "Reasoning", 5_000, 1_000),
            item_completed("turn-bad", "AgentMessage", 0, 600_001),
            usage_record_with_key(1_000, 900, 500, "turn-bad", "resp-bad"),
        ],
    );
    assert_eq!(state.tracker.merged_model_elapsed_ms(), 0);
    assert_eq!(state.tracker.display_tps(), None);
}

#[test]
fn no_official_output_tokens_means_unknown_not_zero() {
    let mut state = RolloutStreamState::new();
    feed_turn(&mut state, "turn-notokens", &[("Reasoning", 0, 3_000)], 0);
    assert_eq!(state.tracker.display_tps(), None);
    assert_eq!(state.total_tokens(), 1_000);
}

#[test]
fn turn_observed_mid_flight_has_no_tps() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            item_completed("turn-partial", "Reasoning", 0, 4_000),
            usage_record(1_000, 900, 400),
        ],
    );
    assert_eq!(state.tracker.display_tps(), None);
    assert!(!state.tracker.turn_items_complete());
    assert_eq!(state.total_tokens(), 1_400);
}

#[test]
fn state_machine_matches_reference() {
    let mut state = RolloutStreamState::new();
    assert_eq!(state.tracker.display_tps(), None);
    assert_eq!(state.tracker.state_description(), "idle");

    observe(&mut state, &[task_started("turn-1")]);
    assert_eq!(state.tracker.display_tps(), None);
    assert_eq!(state.tracker.state_description(), "waiting");

    observe(
        &mut state,
        &[
            item_completed("turn-1", "Reasoning", 0, 2_000),
            usage_record_with_key(1_000, 800, 600, "turn-1", "resp-turn-1"),
        ],
    );
    assert!(close(state.tracker.display_tps(), 300.0));
    assert_eq!(state.tracker.state_description(), "generating");

    observe(
        &mut state,
        &[item_completed("turn-1", "CommandExecution", 2_000, 9_000)],
    );
    assert!(close(state.tracker.display_tps(), 300.0));
    assert!(state.tracker.is_held());

    observe(&mut state, &[task_complete("turn-1")]);
    assert!(close(state.tracker.display_tps(), 300.0));
    assert_eq!(state.tracker.state_description(), "completed");
    assert!(!state.tracker.is_held());
    assert_eq!(state.tracker.ttft_ms(), Some(1_500.0));
    assert!(!state.tracker.ttft_is_stale());

    observe(&mut state, &[task_started("turn-2")]);
    assert_eq!(state.tracker.display_tps(), None);
    assert_eq!(state.tracker.state_description(), "waiting");
    assert_eq!(state.tracker.ttft_ms(), Some(1_500.0));
    assert!(state.tracker.ttft_is_stale());
}

#[test]
fn aborted_turn_keeps_reading_without_fabricating_completion() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            task_started("turn-a"),
            item_completed("turn-a", "Reasoning", 0, 2_000),
            usage_record_with_key(1_000, 800, 600, "turn-a", "resp-a"),
        ],
    );
    assert!(close(state.tracker.display_tps(), 300.0));
    observe(&mut state, &[turn_aborted("turn-a")]);
    assert!(!state.tracker.is_streaming());
    assert!(close(state.tracker.display_tps(), 300.0));
    assert_eq!(state.tracker.state_description(), "aborted");
    assert_eq!(state.tracker.ttft_ms(), None);
    assert_eq!(state.tracker.last_turn_duration_ms(), None);
}

#[test]
fn new_turn_resets_turn_state_but_keeps_cumulative_usage() {
    let mut state = RolloutStreamState::new();
    feed_turn(&mut state, "turn-1", &[("Reasoning", 0, 4_000)], 600);
    assert_eq!(state.total_tokens(), 2_200);
    assert_eq!(state.tracker.sample_count(), 1);

    observe(&mut state, &[task_started("turn-2")]);
    assert_eq!(state.tracker.smoothed_tps(), None);
    assert_eq!(state.tracker.turn_output_tokens(), 0);
    assert_eq!(state.tracker.merged_model_elapsed_ms(), 0);
    assert_eq!(state.total_tokens(), 2_200);
    assert!(state.has_cumulative_usage());
}

#[test]
fn thread_delta_feeds_the_turn_when_a_baseline_exists() {
    let mut state = RolloutStreamState::new();
    feed_turn(&mut state, "turn-1", &[("Reasoning", 0, 4_000)], 600);
    observe(
        &mut state,
        &[
            task_started("turn-2"),
            item_completed("turn-2", "AgentMessage", 10_000, 13_000),
            format!(
                r#"{{"type":"token_usage_record","payload":{{"thread_id":"t","turn_id":"turn-2","usage":{},"turn_token_usage":{},"thread_token_usage":{}}}}}"#,
                usage_body(2_000, 1_800, 450),
                usage_body(2_000, 1_800, 450),
                usage_body(2_200, 2_000, 1_050)
            ),
        ],
    );
    assert_eq!(state.output_tokens(), 1_050);
    assert_eq!(state.tracker.turn_output_tokens(), 450);
    assert!(close(state.tracker.smoothed_tps(), 150.0));
}

#[test]
fn reasoning_tokens_are_not_added_to_output() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[String::from(
            r#"{"type":"token_usage_record","payload":{"thread_id":"t","turn_id":"turn-r","response_id":"resp-r","thread_token_usage":{"input_tokens":100000,"cached_input_tokens":90000,"output_tokens":1400,"reasoning_output_tokens":200,"total_tokens":101400}}}"#,
        )],
    );
    assert_eq!(state.output_tokens(), 1_400);
    assert_eq!(state.reasoning_output_tokens(), 200);
    assert_eq!(state.total_tokens(), 101_400);
    assert_eq!(state.cached_input_tokens(), 90_000);
}

#[test]
fn malformed_and_incomplete_lines_are_reported_not_fatal() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            String::from("{"),
            String::from("[]"),
            String::from("{\"type\":1}"),
            String::from("{\"type\":\"event_msg\"}"),
            String::from("{\"type\":\"event_msg\",\"payload\":{\"type\":\"item_completed\"}}"),
            String::from("   "),
            task_started("turn-ok"),
        ],
    );
    assert_eq!(
        state.warning_list(),
        [
            "event_msg:missing-payload-type",
            "item_completed:missing-item-type",
            "malformed-json",
            "missing-record-type x2",
        ]
    );
    assert_eq!(state.line_count(), 6);
    assert_eq!(state.tracker.turn_id(), Some("turn-ok"));
    assert!(state.tracker.is_streaming());
}

#[test]
fn unknown_event_and_item_types_are_ignored_without_warnings() {
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            task_started("turn-1"),
            item_completed("turn-1", "Extension", 0, 100),
            String::from(
                r#"{"type":"event_msg","payload":{"type":"raw_response_completed","turn_id":"turn-1"}}"#,
            ),
            item_completed("turn-1", "Reasoning", 0, 2_000),
            usage_record_with_key(1_000, 800, 600, "turn-1", "resp-1"),
            task_complete("turn-1"),
        ],
    );
    assert!(state.warning_list().is_empty());
    assert!(close(state.tracker.display_tps(), 300.0));
    assert_eq!(state.unknown_records(), 1);
}

#[test]
fn records_from_other_threads_are_isolated() {
    const SESSION: &str = "11111111-1111-7111-8111-111111111111";
    let mut state = RolloutStreamState::new();
    observe(
        &mut state,
        &[
            String::from(
                r#"{"type":"session_meta","payload":{"id":"11111111-1111-7111-8111-111111111111","originator":"Codex Desktop"}}"#,
            ),
            task_started("turn-1"),
            item_completed_for_thread(SESSION, "turn-1", "Reasoning", 0, 2_000),
        ],
    );
    assert!(state.session_meta_seen());
    assert_eq!(state.session_meta_id(), Some(SESSION));
    assert_eq!(state.session_meta_originator(), Some("Codex Desktop"));
    observe(
        &mut state,
        &[
            String::from(
                r#"{"type":"token_usage_record","payload":{"thread_id":"22222222-2222-7222-8222-222222222222","turn_id":"turn-x","response_id":"resp-x","usage":{"input_tokens":5000,"output_tokens":999}}}"#,
            ),
            item_completed_for_thread(
                "22222222-2222-7222-8222-222222222222",
                "turn-x",
                "AgentMessage",
                5_000,
                9_000,
            ),
        ],
    );
    assert_eq!(state.total_tokens(), 0);
    assert_eq!(state.foreign_thread_records(), 2);
    assert_eq!(state.tracker.turn_id(), Some("turn-1"));
    assert_eq!(state.tracker.merged_model_elapsed_ms(), 2_000);
    assert!(state.warning_list().is_empty());
}

#[test]
fn body_text_and_tool_output_are_skipped() {
    let mut state = RolloutStreamState::new();
    let text = "x".repeat(200_000);
    observe(
        &mut state,
        &[
            task_started("turn-big"),
            format!(
                r#"{{"type":"event_msg","payload":{{"type":"item_completed","thread_id":"t","turn_id":"turn-big","item":{{"type":"CommandExecution","command":"ls","aggregated_output":"{text}"}},"started_at_ms":0,"completed_at_ms":9000}}}}"#
            ),
            format!(
                r#"{{"type":"response_item","payload":{{"type":"function_call_output","output":"{text}"}}}}"#
            ),
            item_completed("turn-big", "AgentMessage", 10_000, 13_000),
            usage_record_with_key(1_000, 900, 450, "turn-big", "resp-big"),
        ],
    );
    assert!(state.warning_list().is_empty());
    assert_eq!(state.tracker.merged_model_elapsed_ms(), 3_000);
    assert!(close(state.tracker.smoothed_tps(), 150.0));
}

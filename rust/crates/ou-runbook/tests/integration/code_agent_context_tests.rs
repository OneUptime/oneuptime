//! The code agent's compaction against Node's (`packages/Runner/Tests/CodeAgents/
//! CodeAgentContext.test.ts`): the order things are left out in, what the model is told about
//! each, what the loop detector is told the model no longer has, and the rule no step may break -
//! every tool call keeps exactly one answer, right after it, which a provider refuses a
//! conversation without.

use std::collections::HashMap;

use ou_runbook::code_agent_context::{
    compact, describe, describe_call, measure_context_chars, shrink_context_size,
    tool_result_loop_key, Compaction, ContextSize, ContextState, CONTEXT_DIGEST_PREFIX,
    KEEP_RECENT_ROUNDS, MIN_CUT_RESULT_CHARS,
};
use ou_runbook::{agent_loop_result_key, LlmMessage, LlmToolCall};
use serde_json::{json, Value};

const MIN_CONTEXT_CHARS: usize = 24_000;

fn message(role: &str, content: &str) -> LlmMessage {
    LlmMessage {
        role: role.to_string(),
        content: content.to_string(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    }
}

fn system() -> LlmMessage {
    message("system", "You are working inside a cloned git repository.")
}

fn begin() -> LlmMessage {
    message("user", "Begin now.")
}

/// What `round` makes of its call and answer when told nothing.
#[derive(Default, Clone)]
struct RoundOf {
    name: Option<&'static str>,
    args: Option<Value>,
    result: Option<String>,
    words: Option<&'static str>,
    id: Option<&'static str>,
}

/// The result a read of `src/file<index>.ts` gets by default.
fn file_result(index: usize) -> String {
    format!("     1\tfile {index}\n{}", "x".repeat(5000))
}

/// A round: the model's call (with its words), and the call's answer.
fn round(index: usize, of: &RoundOf) -> Vec<LlmMessage> {
    let id = of
        .id
        .map_or_else(|| format!("call-{index}"), ToOwned::to_owned);
    let call = LlmToolCall {
        id: id.clone(),
        name: of.name.unwrap_or("read_file").to_string(),
        arguments: of
            .args
            .clone()
            .unwrap_or_else(|| json!({ "path": format!("src/file{index}.ts") })),
    };
    vec![
        LlmMessage {
            role: "assistant".to_string(),
            content: of.words.unwrap_or_default().to_string(),
            tool_calls: vec![call],
            tool_call_id: None,
        },
        LlmMessage {
            role: "tool".to_string(),
            content: of.result.clone().unwrap_or_else(|| file_result(index)),
            tool_calls: Vec::new(),
            tool_call_id: Some(id),
        },
    ]
}

fn conversation(rounds: usize, of: &RoundOf) -> Vec<LlmMessage> {
    let mut messages = vec![system(), begin()];
    for index in 1..=rounds {
        messages.extend(round(index, of));
    }
    messages
}

/// What the loop detector knows a `read_file` result by.
fn read_key(path: &str, output: &str) -> String {
    agent_loop_result_key("read_file", &json!({ "path": path }), output)
}

/// One round of many calls at once, each answered by a result `chars` long that begins and ends
/// with its own words.
fn wide_round(index: usize, calls: usize, chars: usize) -> Vec<LlmMessage> {
    let mut tool_calls = Vec::new();
    let mut results = Vec::new();
    for call in 1..=calls {
        let id = format!("call-{index}-{call}");
        let start = format!("start of {index}.{call}\n");
        let end = format!("\nend of {index}.{call}");
        tool_calls.push(LlmToolCall {
            id: id.clone(),
            name: "read_file".to_string(),
            arguments: json!({ "path": format!("src/wide{index}-{call}.ts") }),
        });
        results.push(LlmMessage {
            role: "tool".to_string(),
            content: format!(
                "{start}{}{end}",
                "w".repeat(chars - start.len() - end.len())
            ),
            tool_calls: Vec::new(),
            tool_call_id: Some(id),
        });
    }
    let mut messages = vec![LlmMessage {
        role: "assistant".to_string(),
        content: String::new(),
        tool_calls,
        tool_call_id: None,
    }];
    messages.extend(results);
    messages
}

/// Whether a result of `wide_round` still begins and ends with its own words: `start of 1.2`
/// and `end of 1.2`.
fn keeps_its_start_and_end(content: &str) -> bool {
    let numbered = |text: Option<&str>| {
        text.and_then(|text| text.split_once('.'))
            .is_some_and(|(round, call)| {
                !round.is_empty()
                    && !call.is_empty()
                    && round.bytes().all(|b| b.is_ascii_digit())
                    && call.bytes().all(|b| b.is_ascii_digit())
            })
    };
    let first = content.split('\n').next().unwrap_or_default();
    let last = content.rsplit('\n').next().unwrap_or_default();
    numbered(first.strip_prefix("start of ")) && numbered(last.strip_prefix("end of "))
}

fn tool_results(messages: &[LlmMessage]) -> Vec<&LlmMessage> {
    messages.iter().filter(|m| m.role == "tool").collect()
}

/// The rule every compaction keeps: each assistant tool call is answered by exactly one tool
/// message with its id, after it and before the next assistant turn, and no tool message answers
/// a call that is not there.
fn assert_every_call_answered(messages: &[LlmMessage]) {
    let mut open: Vec<String> = Vec::new();
    for message in messages {
        if message.role == "assistant" {
            assert!(open.is_empty(), "unanswered calls: {open:?}");
            open = message.tool_calls.iter().map(|c| c.id.clone()).collect();
            continue;
        }
        if message.role == "tool" {
            let id = message.tool_call_id.clone().unwrap_or_default();
            let at = open.iter().position(|open| *open == id);
            assert!(at.is_some(), "a result for no call: {id}");
            if let Some(at) = at {
                open.remove(at);
            }
        }
    }
}

fn state() -> ContextState {
    ContextState::default()
}

fn run(messages: Vec<LlmMessage>, max_chars: usize) -> Compaction {
    compact(
        messages,
        ContextSize::new(max_chars),
        &state(),
        false,
        &HashMap::new(),
    )
}

#[test]
fn a_conversation_within_its_size_is_left_exactly_as_it_is() {
    let messages = conversation(3, &RoundOf::default());
    let outcome = run(messages.clone(), 1_000_000);
    assert!(!outcome.changed);
    assert_eq!(outcome.messages, messages);
}

#[test]
fn first_the_oldest_results_go_each_with_a_note_naming_the_call_the_newest_rounds_whole() {
    let size = ContextSize::new(30_000);
    let outcome = run(conversation(10, &RoundOf::default()), 30_000);

    assert!(outcome.changed);
    assert!(outcome.elided_results > 0);
    assert_eq!(outcome.collapsed_rounds, 0);
    assert!(outcome.chars_after <= size.target_chars);
    assert_eq!(
        outcome.messages[3].content,
        "[Earlier result of read_file src/file1.ts left out to keep this task within the model's context window: it was 5,014 characters, beginning \"1\\tfile 1\". Run the tool again if you need it.]"
    );
    // The newest rounds are whole.
    let tools = tool_results(&outcome.messages);
    for message in &tools[tools.len() - KEEP_RECENT_ROUNDS..] {
        assert!(message.content.starts_with("     1\tfile"));
    }
    assert_eq!(outcome.messages[0], system());
    assert_eq!(outcome.messages[1], begin());
    assert_every_call_answered(&outcome.messages);
}

#[test]
fn then_the_long_arguments_of_old_calls_go_while_the_calls_stay() {
    let outcome = run(
        conversation(
            8,
            &RoundOf {
                name: Some("write_file"),
                args: Some(json!({ "path": "src/a.ts", "content": "y".repeat(6000) })),
                result: Some("Wrote 6000 characters to src/a.ts.".to_string()),
                ..RoundOf::default()
            },
        ),
        30_000,
    );

    assert!(outcome.elided_arguments > 0);
    let old = &outcome.messages[2].tool_calls[0];
    assert_eq!(old.name, "write_file");
    assert_eq!(
        old.arguments,
        json!({
            "path": "src/a.ts",
            "content": "[left out: 6,000 characters, to keep this task within the model's context window]",
        })
    );
    // The newest calls keep their arguments.
    let newest = &outcome.messages[outcome.messages.len() - 2];
    assert_eq!(
        newest.tool_calls[0].arguments["content"],
        json!("y".repeat(6000))
    );
    assert_every_call_answered(&outcome.messages);
}

#[test]
fn long_arguments_inside_a_list_of_edits_go_too() {
    let outcome = run(
        conversation(
            8,
            &RoundOf {
                name: Some("edit_file"),
                args: Some(json!({
                    "path": "src/a.ts",
                    "edits": [{ "old_text": "o".repeat(3000), "new_text": "n".repeat(3000) }],
                })),
                result: Some("Edited src/a.ts: 1 replacement.".to_string()),
                ..RoundOf::default()
            },
        ),
        40_000,
    );
    let left_out =
        "[left out: 3,000 characters, to keep this task within the model's context window]";
    assert_eq!(
        outcome.messages[2].tool_calls[0].arguments,
        json!({ "path": "src/a.ts", "edits": [{ "old_text": left_out, "new_text": left_out }] })
    );
}

#[test]
fn then_the_oldest_rounds_go_as_one_note_of_what_they_did_the_files_changed_and_the_plan() {
    let outcome = compact(
        conversation(
            30,
            &RoundOf {
                words: Some("Looking at the next file."),
                result: Some("short answer".to_string()),
                ..RoundOf::default()
            },
        ),
        ContextSize::new(2_000),
        &ContextState {
            plan: Some("[x] Read the code\n[>] Fix it".to_string()),
            changed_files: vec!["src/a.ts".to_string(), "src/b.ts".to_string()],
        },
        false,
        &HashMap::new(),
    );

    assert!(outcome.collapsed_rounds > 0);
    assert_eq!(outcome.messages[0], system());
    assert_eq!(outcome.messages[1], begin());
    let note = &outcome.messages[2];
    assert_eq!(note.role, "user");
    assert!(note.content.starts_with(&format!(
        "{CONTEXT_DIGEST_PREFIX}the earliest rounds of this task were left out to keep it within the model's context window. What they did, oldest first:"
    )));
    assert!(note.content.contains("  note: Looking at the next file."));
    assert!(note
        .content
        .contains("- read_file src/file1.ts -> short answer"));
    assert!(note
        .content
        .contains("Files you have changed so far: src/a.ts, src/b.ts"));
    assert!(note
        .content
        .contains("Your plan as it stands:\n[x] Read the code\n[>] Fix it"));
    assert!(note.content.ends_with(
        "Go on from where you are. Files may have changed since you read them: read again what you need.]"
    ));
    // What follows the note is whole rounds: a call, then its answer.
    assert_eq!(outcome.messages[3].role, "assistant");
    assert!(
        outcome
            .messages
            .iter()
            .filter(|m| m.role == "assistant")
            .count()
            >= KEEP_RECENT_ROUNDS
    );
    assert_every_call_answered(&outcome.messages);
}

#[test]
fn a_later_compaction_keeps_one_note_listing_what_the_earlier_one_did_first() {
    let short = RoundOf {
        result: Some("short answer".to_string()),
        ..RoundOf::default()
    };
    let first = run(conversation(30, &short), 1_000);
    let mut longer = first.messages.clone();
    for index in 31..=60 {
        longer.extend(round(index, &short));
    }
    let second = run(longer, 1_000);
    let notes: Vec<&LlmMessage> = second
        .messages
        .iter()
        .filter(|m| m.role == "user" && m.content.starts_with(CONTEXT_DIGEST_PREFIX))
        .collect();
    assert_eq!(notes.len(), 1);
    let first_at = notes[0].content.find("- read_file src/file1.ts");
    let later_at = notes[0].content.find("- read_file src/file31.ts");
    assert!(
        first_at.is_some() && first_at < later_at,
        "{}",
        notes[0].content
    );
    assert_every_call_answered(&second.messages);
}

fn huge() -> String {
    format!("start of it\n{}\nend of it", "m".repeat(100_000))
}

fn one_huge_read() -> Vec<LlmMessage> {
    let mut messages = vec![system(), begin()];
    messages.extend(round(
        1,
        &RoundOf {
            result: Some(huge()),
            ..RoundOf::default()
        },
    ));
    messages
}

#[test]
fn last_a_result_still_too_long_is_cut_to_its_start_and_its_end() {
    let outcome = run(one_huge_read(), 40_000);
    assert_eq!(outcome.cut_results, 1);
    let result = &outcome.messages[3].content;
    assert!(result.starts_with("start of it"));
    assert!(result.ends_with("end of it"));
    assert!(result.contains("characters of this result left out to keep this task within the model's context window; run the tool again, or read part of it, if you need them]"));
    assert!(result.len() < huge().len());
    assert_every_call_answered(&outcome.messages);
}

#[test]
fn a_result_cut_again_keeps_its_start_and_end_and_counts_all_that_is_left_out_of_it() {
    let first = run(one_huge_read(), 40_000);
    // The model server said it was too long: cut to the least.
    let second = compact(
        first.messages,
        ContextSize::new(8_000),
        &state(),
        true,
        &HashMap::new(),
    );
    let result = &second.messages[3].content;
    assert_eq!(second.cut_results, 1);
    assert!(result.starts_with("start of it"));
    assert!(result.ends_with("end of it"));
    // What it keeps of the whole, and one line counting all the rest.
    assert!(result.contains(&format!(
        "\n... [{} characters of this result left out to keep this task within the model's context window; run the tool again, or read part of it, if you need them] ...\n",
        "98,022"
    )), "{result}");
    assert_eq!(huge().len() - MIN_CUT_RESULT_CHARS, 98_022);
    assert_eq!(
        result.matches("characters of this result left out").count(),
        1
    );
    let note_end = result.find("] ...\n").map_or(0, |at| at + 6);
    assert_eq!(
        result.len() - note_end,
        MIN_CUT_RESULT_CHARS - MIN_CUT_RESULT_CHARS / 4
    );
}

#[test]
fn a_result_cut_before_to_the_size_a_cut_gives_is_left_as_it_is() {
    let first = run(one_huge_read(), 40_000);
    let cut = first.messages[3].content.clone();
    // A newer long result: the next cut is to the same size as the first.
    let mut messages = first.messages;
    messages.extend(round(
        2,
        &RoundOf {
            result: Some(format!("newer\n{}", "n".repeat(25_000))),
            ..RoundOf::default()
        },
    ));
    let second = compact(
        messages,
        ContextSize::new(40_000),
        &state(),
        true,
        &HashMap::new(),
    );
    assert_eq!(second.cut_results, 1);
    assert_eq!(second.messages[3].content, cut);
    assert!(second.messages[5].content.starts_with("newer\n"));
    assert!(second.messages[5].content.len() < 25_000);
}

#[test]
fn with_force_it_compacts_a_conversation_under_its_size() {
    let messages = conversation(10, &RoundOf::default());
    assert!(measure_context_chars(&messages) < 60_000);
    let outcome = compact(
        messages,
        ContextSize::new(30_000),
        &state(),
        true,
        &HashMap::new(),
    );
    assert!(outcome.changed);
    assert!(outcome.chars_after < outcome.chars_before);
}

#[test]
fn its_log_line_says_what_was_left_out() {
    let outcome = run(
        conversation(
            30,
            &RoundOf {
                result: Some("short answer".to_string()),
                ..RoundOf::default()
            },
        ),
        1_000,
    );
    let line = describe(&outcome);
    assert!(
        line.starts_with("Kept the conversation inside the model's context window ("),
        "{line}"
    );
    assert!(line.contains(&format!(
        "{} earlier round(s) summarized",
        outcome.collapsed_rounds
    )));
    assert!(line.ends_with('.'));
}

#[test]
fn a_result_left_out_is_listed_by_the_key_the_detector_knows_it_by_the_newest_whole_are_not() {
    let outcome = run(conversation(10, &RoundOf::default()), 30_000);
    assert!(outcome.elided_results > 0);
    assert_eq!(outcome.collapsed_rounds, 0);
    let expected: Vec<String> = (1..=outcome.elided_results)
        .map(|index| read_key(&format!("src/file{index}.ts"), &file_result(index)))
        .collect();
    assert_eq!(outcome.forgotten_result_keys, expected);
    assert!(outcome.cut_result_origins.is_empty());
}

#[test]
fn a_result_the_conversation_still_holds_whole_is_not_forgotten() {
    let outcome = run(
        conversation(
            10,
            &RoundOf {
                args: Some(json!({ "path": "src/a.ts" })),
                result: Some(file_result(1)),
                ..RoundOf::default()
            },
        ),
        30_000,
    );
    assert!(outcome.elided_results > 0);
    assert_eq!(
        tool_results(&outcome.messages)
            .last()
            .map(|m| m.content.clone()),
        Some(file_result(1))
    );
    // Reading it again shows the model nothing it does not have.
    assert!(outcome.forgotten_result_keys.is_empty());
}

#[test]
fn results_gone_with_their_rounds_are_forgotten_once() {
    let first = run(conversation(10, &RoundOf::default()), 30_000);
    let left_out_before = first.elided_results;
    let mut longer = first.messages.clone();
    for index in 11..=40 {
        longer.extend(round(
            index,
            &RoundOf {
                result: Some(format!("short answer {index}")),
                ..RoundOf::default()
            },
        ));
    }
    let second = compact(
        longer,
        ContextSize::new(1_000),
        &state(),
        false,
        &first.cut_result_origins,
    );
    assert!(left_out_before > 0);
    assert!(second.collapsed_rounds > 10);
    // The whole results left out now, then the rounds gone - oldest first.
    let mut expected = Vec::new();
    for index in left_out_before + 1..=10 {
        expected.push(read_key(
            &format!("src/file{index}.ts"),
            &file_result(index),
        ));
    }
    for index in 11..=second.collapsed_rounds {
        expected.push(read_key(
            &format!("src/file{index}.ts"),
            &format!("short answer {index}"),
        ));
    }
    assert_eq!(second.forgotten_result_keys, expected);
}

#[test]
fn a_result_cut_is_still_the_models_and_leaving_it_out_later_forgets_the_whole_result() {
    let first = run(one_huge_read(), 40_000);
    assert_eq!(first.cut_results, 1);
    assert!(first.forgotten_result_keys.is_empty());
    let cut = first.messages[3].content.clone();
    assert!(cut.len() < huge().len());
    assert_eq!(
        first.cut_result_origins,
        HashMap::from([(
            read_key("src/file1.ts", &cut),
            read_key("src/file1.ts", &huge())
        )])
    );

    // Newer rounds push it out of the newest, and the next cut leaves it out.
    let mut longer = first.messages.clone();
    for index in 2..=5 {
        longer.extend(round(index, &RoundOf::default()));
    }
    let second = compact(
        longer,
        ContextSize::new(MIN_CONTEXT_CHARS),
        &state(),
        false,
        &first.cut_result_origins,
    );
    assert!(second.messages[3]
        .content
        .starts_with("[Earlier result of read_file src/file1.ts left out"));
    // The detector saw the whole result: that is the one it forgets.
    assert_eq!(
        second.forgotten_result_keys,
        vec![
            read_key("src/file1.ts", &huge()),
            read_key("src/file2.ts", &file_result(2)),
        ]
    );
    assert!(!second
        .forgotten_result_keys
        .contains(&read_key("src/file1.ts", &cut)));
    // Nothing is held cut any more.
    assert!(second.cut_result_origins.is_empty());
}

#[test]
fn a_result_cut_again_is_still_known_by_the_whole_result_it_was_cut_from() {
    let first = run(one_huge_read(), 40_000);
    let second = compact(
        first.messages.clone(),
        ContextSize::new(8_000),
        &state(),
        true,
        &first.cut_result_origins,
    );
    let cut_again = second.messages[3].content.clone();
    assert_eq!(second.cut_results, 1);
    assert!(cut_again.len() < first.messages[3].content.len());
    assert!(second.forgotten_result_keys.is_empty());
    assert_eq!(
        second.cut_result_origins,
        HashMap::from([(
            read_key("src/file1.ts", &cut_again),
            read_key("src/file1.ts", &huge())
        )])
    );
}

#[test]
fn a_conversation_within_its_size_passes_on_the_results_it_holds_cut() {
    let origins = HashMap::from([("a cut result".to_string(), "the whole result".to_string())]);
    let outcome = compact(
        conversation(2, &RoundOf::default()),
        ContextSize::new(1_000_000),
        &state(),
        false,
        &origins,
    );
    assert!(!outcome.changed);
    assert_eq!(outcome.cut_result_origins, origins);
    assert!(outcome.forgotten_result_keys.is_empty());
}

#[test]
fn with_every_rounds_call_the_same_id_a_result_left_out_is_named_by_the_call_of_its_round() {
    // Ollama numbers the calls of each response from tool_call_0.
    let outcome = run(
        conversation(
            10,
            &RoundOf {
                id: Some("tool_call_0"),
                ..RoundOf::default()
            },
        ),
        30_000,
    );
    assert!(outcome.elided_results > 1);
    assert!(outcome.messages[3]
        .content
        .starts_with("[Earlier result of read_file src/file1.ts left out"));
    assert!(outcome.messages[5]
        .content
        .starts_with("[Earlier result of read_file src/file2.ts left out"));
    assert_eq!(
        outcome.forgotten_result_keys[..2],
        [
            read_key("src/file1.ts", &file_result(1)),
            read_key("src/file2.ts", &file_result(2)),
        ]
    );
    assert_every_call_answered(&outcome.messages);
}

#[test]
fn with_every_rounds_call_the_same_id_the_note_pairs_each_call_with_its_own_result() {
    let mut messages = vec![system(), begin()];
    for index in 1..=30 {
        messages.extend(round(
            index,
            &RoundOf {
                id: Some("tool_call_0"),
                result: Some(format!("answer {index}")),
                ..RoundOf::default()
            },
        ));
    }
    let outcome = run(messages, 1_000);
    let note = &outcome.messages[2].content;
    assert!(outcome.collapsed_rounds > 2);
    assert!(note.contains("- read_file src/file1.ts -> answer 1\n"));
    assert!(note.contains("- read_file src/file2.ts -> answer 2\n"));
    let last = outcome.collapsed_rounds;
    assert!(note.contains(&format!("- read_file src/file{last}.ts -> answer {last}\n")));
    assert_every_call_answered(&outcome.messages);
}

#[test]
fn the_newest_rounds_holding_many_long_results_are_cut_as_short_as_it_takes_to_fit() {
    let mut messages = vec![system(), begin()];
    for index in 1..=3 {
        messages.extend(wide_round(index, 8, 30_000));
    }
    let size = ContextSize::new(300_000);
    let outcome = run(messages, 300_000);
    assert_eq!(outcome.collapsed_rounds, 0);
    assert!(outcome.cut_results > 8);
    assert!(outcome.chars_after <= size.target_chars);
    // The oldest first; each keeps its start and its end.
    let results = tool_results(&outcome.messages);
    assert!(results[0].content.len() < size.target_chars / 16);
    for result in results {
        assert!(keeps_its_start_and_end(&result.content));
    }
    assert_every_call_answered(&outcome.messages);
}

#[test]
fn the_newest_rounds_are_never_cut_under_the_least_even_when_that_does_not_fit() {
    let mut messages = vec![system(), begin()];
    for index in 1..=3 {
        messages.extend(wide_round(index, 40, 10_000));
    }
    let size = ContextSize::new(30_000);
    let outcome = run(messages, 30_000);
    assert_eq!(outcome.cut_results, 120);
    assert!(outcome.chars_after > size.target_chars);
    for result in tool_results(&outcome.messages) {
        // The result's start and end, and the line that says what was left out.
        assert!(result.content.len() > MIN_CUT_RESULT_CHARS);
        assert!(result.content.len() < MIN_CUT_RESULT_CHARS + 300);
        assert!(keeps_its_start_and_end(&result.content));
    }
    assert_every_call_answered(&outcome.messages);
}

#[test]
fn after_the_model_said_too_long_the_size_is_half_of_what_was_sent_never_less_than_the_least() {
    assert_eq!(
        shrink_context_size(ContextSize::new(300_000), 300_000),
        Some(ContextSize::new(150_000))
    );
    assert_eq!(
        shrink_context_size(ContextSize::new(300_000), 100_000),
        Some(ContextSize::new(50_000))
    );
    assert_eq!(
        shrink_context_size(ContextSize::new(30_000), 30_000),
        Some(ContextSize::new(MIN_CONTEXT_CHARS))
    );
    // Nothing at the least: nothing more can be cut.
    assert_eq!(
        shrink_context_size(ContextSize::new(MIN_CONTEXT_CHARS), 50_000),
        None
    );
}

#[test]
fn a_size_is_cut_back_to_two_thirds_of_it() {
    assert_eq!(ContextSize::new(300_000).target_chars, 200_000);
    assert_eq!(ContextSize::new(30_000).target_chars, 20_000);
    assert_eq!(ContextSize::default(), ContextSize::new(300_000));
}

#[test]
fn a_call_is_named_in_a_few_words() {
    let call = |name: &str, arguments: Value| LlmToolCall {
        id: "1".to_string(),
        name: name.to_string(),
        arguments,
    };
    assert_eq!(
        describe_call(Some(&call(
            "run_command",
            json!({ "command": "npm test", "timeout_seconds": 300 })
        ))),
        "run_command npm test"
    );
    assert_eq!(
        describe_call(Some(&call(
            "read_file",
            json!({ "path": "src/a.ts", "start_line": 10, "end_line": 20 })
        ))),
        "read_file src/a.ts start_line 10 end_line 20"
    );
    assert_eq!(describe_call(None), "a tool call");
    // As the loop detector knows a result: its call and what the model was shown.
    let read = call("read_file", json!({ "path": "src/a.ts" }));
    assert_eq!(tool_result_loop_key(&read, "x"), read_key("src/a.ts", "x"));
}

//! The cases of `AgentContextCompactor.test.ts` and `AgentContextCompactorLeftOutResults.test.ts`.

use serde_json::json;

use super::*;
use crate::governance::{frame_untrusted_tool_result, AgentLoopDetector, AgentLoopVerdict};
use crate::tool_frame::frame;

fn call(id: &str, name: &str, arguments: Value) -> LLMToolCall {
    LLMToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
        arguments_parse_error: None,
    }
}

fn round(calls: &[LLMToolCall]) -> LLMMessage {
    LLMMessage::assistant("", Some(calls.to_vec()))
}

/// A result as the loop shows it to the model.
fn shown(citation: &str, text: &str) -> String {
    frame_untrusted_tool_result("observability_tool_result", &frame(citation, 3, text))
}

/// A result of `length` characters, another for each `start`.
fn rows(start: &str, length: usize) -> String {
    format!("{start}:{}", "x".repeat(length))
}

fn question() -> Vec<LLMMessage> {
    vec![
        LLMMessage::system("You are OneUptime AI."),
        LLMMessage::user("Why is node memory at 93%?"),
    ]
}

/// One more round of a run: page `at` of the logs, `length` characters of them.
fn read_page(messages: &mut Vec<LLMMessage>, at: usize, length: usize) {
    let id = format!("call-{at}");
    messages.push(round(&[call(&id, "query_logs", json!({ "page": at }))]));
    messages.push(LLMMessage::tool(
        id,
        shown(&format!("C{at}"), &rows(&format!("page {at}"), length)),
    ));
}

fn pages(count: usize, length: usize) -> Vec<LLMMessage> {
    let mut messages = question();
    for at in 1..=count {
        read_page(&mut messages, at, length);
    }
    messages
}

fn size(max: usize, target: usize, kept_results: usize) -> ContextSize {
    ContextSize {
        max,
        target,
        kept_results,
    }
}

fn results(messages: &[LLMMessage]) -> Vec<&str> {
    messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .map(|message| message.content.as_str())
        .collect()
}

fn left_out(messages: &[LLMMessage]) -> Vec<bool> {
    results(messages).into_iter().map(is_left_out).collect()
}

fn chars(messages: &[LLMMessage]) -> usize {
    messages.iter().map(message_chars).sum()
}

/// The keys the loop recorded the results at these places by.
fn keys(messages: &[LLMMessage], at: &[usize]) -> Vec<String> {
    let calls = calls_by_result(messages);
    at.iter()
        .filter_map(|at| Some((calls.get(at)?, messages.get(*at)?)))
        .map(|(call, message)| result_key(call, &message.content))
        .collect()
}

#[test]
fn a_message_counts_its_text_and_the_calls_it_made() {
    assert_eq!(message_chars(&LLMMessage::user("hello")), 5);
    assert_eq!(message_chars(&LLMMessage::assistant("", None)), 0);
    // As Node counts: in UTF-16 code units.
    assert_eq!(message_chars(&LLMMessage::user("🧠é")), 3);
    let with_call = LLMMessage::assistant("ab", Some(vec![call("1", "tool", json!({ "a": 1 }))]));
    assert_eq!(message_chars(&with_call), 2 + r#"{"a":1}"#.len() + 4);
}

#[test]
fn a_note_names_the_citation_that_stays_valid_and_how_to_read_it_again() {
    let result = shown("C4", &rows("pods", 1_000));
    let length = en_us_count(result.chars().count());
    let note = note_of(&result);
    assert_eq!(
        note,
        format!("[Earlier tool result elided (C4) to keep this investigation within the model's context window — it was {length} characters. Citations to C4 you already wrote stay valid. If you need this data again, run the call again (or read_tool_output for a long command output).]")
    );
    assert_eq!(citation_left_out(&note), Some("C4"));

    // A failed call has no citation, not even one its error quotes.
    let error = format!(
        "Error: the response held citation=\"C2\" rows=\"1\" {}",
        "x".repeat(1_000)
    );
    let note = note_of(&error);
    assert_eq!(
        note,
        "[Earlier tool result elided to keep this investigation within the model's context window — it was 1,048 characters. If you need this data again, run the call again (or read_tool_output for a long command output).]"
    );
    assert_eq!(citation_left_out(&note), None);
}

#[test]
fn no_citation_is_read_from_what_is_no_such_note() {
    for content in [
        shown("C1", "rows"),
        "Error: refused.".to_string(),
        String::new(),
        format!("{LEFT_OUT_PREFIX} (C1"),
        format!("{LEFT_OUT_PREFIX} (C12345678901234567890)"),
        format!("{LEFT_OUT_PREFIX} (X1)"),
    ] {
        assert_eq!(citation_left_out(&content), None, "{content}");
    }
}

#[test]
fn the_citations_left_out_are_those_of_results_only() {
    let note = |citation: &str| note_of(&shown(citation, &rows("a", 1_000)));
    let mut messages = question();
    for (id, content) in [
        ("a", note("C1")),
        ("b", note_of(&"Error: refused. ".repeat(100))),
        ("c", shown("C2", "rows")),
        ("d", note("C3")),
    ] {
        messages.push(round(&[call(id, "query_logs", json!({ "page": id }))]));
        messages.push(LLMMessage::tool(id, content));
    }
    // What a person or the model wrote is never a note of OneUptime's.
    messages.push(LLMMessage::user(note("C2")));
    messages.push(LLMMessage::assistant(note("C2"), None));
    let expected: HashSet<String> = ["C1", "C3"].map(str::to_string).into();
    assert_eq!(citations_left_out(&messages), expected);
    assert_eq!(citations_left_out(&[]), HashSet::new());

    // And as a cut leaves them.
    let mut messages = pages(6, 4_000);
    assert_eq!(
        cut_to_size(&mut messages, size(20_000, 10_000, 2)).results,
        4
    );
    let expected: HashSet<String> = ["C1", "C2", "C3", "C4"].map(str::to_string).into();
    assert_eq!(citations_left_out(&messages), expected);
}

#[test]
fn a_conversation_within_its_size_stays_as_it_is() {
    // Over two thirds of its size, under the size itself.
    let mut messages = pages(5, 10_000);
    let before = messages.clone();
    assert!(chars(&messages) > 40_000);
    let cut = cut_to_size(&mut messages, ContextSize::of(60_000));
    assert_eq!((cut.results, cut.chars_before), (0, cut.chars_after));
    assert_eq!(cut.forgotten_results, Vec::<String>::new());
    assert_eq!(messages, before);
}

#[test]
fn the_oldest_results_go_first_down_to_two_thirds() {
    let mut messages = pages(10, 10_000);
    let before = messages.clone();
    let cut = cut_to_size(&mut messages, ContextSize::of(60_000));
    assert!(cut.chars_before > 60_000, "{cut:?}");
    assert_eq!(cut.chars_after, chars(&messages));
    assert!(cut.chars_after <= 40_000, "{cut:?}");
    // No further than it needs to: with one result more it would not fit.
    assert!(cut.chars_after > 40_000 - 10_500, "{cut:?}");
    let out = left_out(&messages);
    assert_eq!(cut.results, 7);
    assert_eq!(out, [[true; 7].as_slice(), &[false; 3]].concat());
    assert!(results(&messages)[9].contains("citation=\"C10\""));

    // Only results were touched, and each still answers its call.
    for (before, after) in before.iter().zip(&messages) {
        assert_eq!(before.tool_call_id, after.tool_call_id);
        if before.role != MessageRole::Tool {
            assert_eq!(before, after);
        }
    }

    // What was left out once is not left out again.
    let once = messages.clone();
    let again = cut_to_size(&mut messages, size(1, 1, 3));
    assert_eq!(again.results, 0);
    assert_eq!(messages, once);
}

#[test]
fn the_newest_results_stay_even_past_the_size() {
    let mut messages = pages(4, 50_000);
    cut_to_size(&mut messages, ContextSize::of(10));
    assert_eq!(left_out(&messages), [true, true, false, false]);
}

#[test]
fn a_short_result_is_not_replaced_by_a_longer_note() {
    let mut messages = vec![
        LLMMessage::user("x".repeat(10_000)),
        LLMMessage::tool("1", "ok"),
    ];
    let cut = cut_to_size(&mut messages, size(100, 66, 0));
    assert_eq!(cut.results, 0);
    assert_eq!(results(&messages), ["ok"]);
}

#[test]
fn a_conversation_is_kept_within_300_000_characters() {
    let size = ContextSize::default();
    assert_eq!(size, self::size(300_000, 200_000, 2));
    assert_eq!(cut_to_size(&mut pages(4, 20_000), size).results, 0);
    let cut = cut_to_size(&mut pages(40, 10_000), size);
    assert!(cut.chars_before > 300_000 && cut.chars_after <= 200_000);
    // The newest two stay whole however long they are.
    let mut messages = pages(6, 120_000);
    let cut = cut_to_size(&mut messages, size);
    assert!(cut.chars_after <= 300_000, "{cut:?}");
    assert_eq!(left_out(&messages), [true, true, true, true, false, false]);
}

/// A provider's cache matches a conversation up to its first change, and a result left out is
/// one: cut back to just under its size, a long run would change its start with every call.
#[test]
fn after_a_cut_the_next_calls_only_add_to_the_end() {
    let mut messages = question();
    let (mut cuts, mut kept) = (0, 0);
    for at in 1..=60 {
        let before = messages.clone();
        read_page(&mut messages, at, 10_000);
        let cut = cut_to_size(&mut messages, ContextSize::of(100_000));
        if cut.results > 0 {
            cuts += 1;
            assert!(cut.chars_after <= 66_667, "{cut:?}");
        } else {
            kept += 1;
            assert!(messages.starts_with(&before));
        }
    }
    assert!((1..=19).contains(&cuts), "{cuts} cuts");
    assert!(kept > 40, "{kept} calls kept the start");
}

#[test]
fn a_cut_names_each_result_it_left_out_as_the_loop_recorded_it() {
    let mut messages = pages(6, 4_000);
    let before = messages.clone();
    let cut = cut_to_size(&mut messages, size(20_000, 10_000, 2));
    assert_eq!(cut.results, 4);
    assert_eq!(cut.forgotten_results, keys(&before, &[3, 5, 7, 9]));

    // The next cut does not name them again.
    for at in 7..=9 {
        read_page(&mut messages, at, 4_000);
    }
    let before = messages.clone();
    let cut = cut_to_size(&mut messages, size(20_000, 10_000, 2));
    assert_eq!(cut.forgotten_results, keys(&before, &[11, 13, 15]));
}

#[test]
fn a_result_the_conversation_still_holds_is_not_forgotten() {
    let pods = json!({ "command": "kubectl get pods -A" });
    let mut messages = question();
    for (id, name, arguments, citation, text) in [
        ("a", "run_kubectl", pods.clone(), "C1", rows("pods", 4_000)),
        (
            "b",
            "query_logs",
            json!({ "page": 1 }),
            "C2",
            rows("logs", 4_000),
        ),
        ("c", "run_kubectl", pods, "C3", rows("pods", 4_000)),
        (
            "d",
            "query_logs",
            json!({ "page": 2 }),
            "C4",
            rows("logs 2", 4_000),
        ),
    ] {
        messages.push(round(&[call(id, name, arguments)]));
        messages.push(LLMMessage::tool(id, shown(citation, &text)));
    }
    let before = messages.clone();
    let cut = cut_to_size(&mut messages, size(12_000, 6_000, 2));
    // The pods are left out where they came first, and still there where they came again.
    assert_eq!(left_out(&messages), [true, true, false, false]);
    assert_eq!(cut.forgotten_results, keys(&before, &[5]));
}

#[test]
fn one_call_answered_again_is_forgotten_by_what_it_said_each_time() {
    let status = json!({ "command": "kubectl rollout status deploy/api" });
    let told = |texts: [&str; 3]| {
        let mut messages = question();
        for (at, text) in texts.into_iter().enumerate() {
            let id = format!("call-{at}");
            messages.push(round(&[call(&id, "run_kubectl", status.clone())]));
            let citation = format!("C{}", at + 1);
            messages.push(LLMMessage::tool(id, shown(&citation, &rows(text, 4_000))));
        }
        let before = messages.clone();
        let cut = cut_to_size(&mut messages, size(10_000, 4_000, 1));
        assert_eq!(cut.results, 2);
        (cut.forgotten_results, keys(&before, &[3, 5]))
    };
    let (forgotten, both) = told(["1 of 3 updated", "2 of 3 updated", "3 of 3 updated"]);
    assert_eq!(forgotten, both);
    // The same answer left out twice is one.
    let (forgotten, both) = told(["1 of 3 updated", "1 of 3 updated", "3 of 3 updated"]);
    assert_eq!(forgotten, both[..1]);
}

#[test]
fn each_result_is_of_the_call_of_its_own_round() {
    // Some providers number the calls of every answer from the same start.
    let calls = [
        call("tool_call_0", "query_logs", json!({ "service": "api" })),
        call("tool_call_0", "query_traces", json!({ "service": "web" })),
        call("tool_call_0", "query_metrics", json!({ "name": "cpu" })),
    ];
    let mut messages = question();
    for (at, call) in calls.iter().enumerate() {
        messages.push(round(std::slice::from_ref(call)));
        let citation = format!("C{}", at + 1);
        messages.push(LLMMessage::tool(
            "tool_call_0",
            shown(&citation, &rows(&call.name, 4_000)),
        ));
    }
    let key = |call: &LLMToolCall| result_key(call, &rows(&call.name, 4_000));
    let cut = cut_to_size(&mut messages, size(10_000, 4_000, 1));
    assert_eq!(cut.forgotten_results, [key(&calls[0]), key(&calls[1])]);

    // Several in one round, answered in another order; and one nobody asked for.
    let calls = [
        call("x", "query_logs", json!({ "page": 1 })),
        call("y", "query_traces", json!({ "page": 1 })),
        call("z", "query_metrics", json!({ "page": 1 })),
    ];
    let mut messages = question();
    messages.push(round(&calls));
    messages.push(LLMMessage::tool(
        "unknown",
        shown("C1", &rows("nobody's", 4_000)),
    ));
    for (id, at, citation) in [("z", 2, "C2"), ("x", 0, "C3"), ("y", 1, "C4")] {
        messages.push(LLMMessage::tool(
            id,
            shown(citation, &rows(&calls[at].name, 4_000)),
        ));
    }
    let cut = cut_to_size(&mut messages, size(10_000, 4_000, 1));
    assert_eq!(cut.results, 3);
    assert_eq!(cut.forgotten_results, [key(&calls[2]), key(&calls[0])]);
}

#[test]
fn a_failed_calls_error_is_forgotten_as_the_model_was_shown_it() {
    let failing = call("a", "run_kubectl", json!({ "command": "kubectl logs api" }));
    let error = format!("Error: {}", "pod api has no logs. ".repeat(200));
    let mut messages = question();
    messages.push(round(std::slice::from_ref(&failing)));
    messages.push(LLMMessage::tool("a", error.clone()));
    read_page(&mut messages, 1, 4_000);
    let cut = cut_to_size(&mut messages, size(6_000, 4_000, 1));
    // As the loop recorded it, a failure: only what it said is compared.
    let key = agent_loop_result_key(&loop_call(&failing, &error, true));
    assert_eq!(cut.forgotten_results, [key]);
}

/// The verdict of each round of a run whose conversation is cut before each call of the model,
/// and how many results were left out; the loop detector `told` of them or not.
fn verdicts(
    calls: &[Value],
    answer: impl Fn(&Value) -> String,
    told: bool,
) -> (Vec<AgentLoopVerdict>, usize) {
    let mut detector = AgentLoopDetector::new();
    let mut messages = question();
    let mut left_out = 0;
    let mut verdicts = Vec::new();
    for (at, arguments) in calls.iter().enumerate() {
        let cut = cut_to_size(&mut messages, size(13_000, 9_000, 2));
        left_out += cut.results;
        if told {
            detector.forget_results(cut.forgotten_results.iter().map(String::as_str));
        }
        let call = call(&format!("call-{at}"), "query_logs", arguments.clone());
        let content = shown(&format!("C{}", at + 1), &answer(arguments));
        messages.push(round(std::slice::from_ref(&call)));
        messages.push(LLMMessage::tool(call.id.clone(), content.clone()));
        verdicts.push(detector.record_round(&[loop_call(
            &call,
            without_citation(&content),
            false,
        )]));
    }
    (verdicts, left_out)
}

#[test]
fn a_result_left_out_may_be_read_again_without_being_taken_for_a_circle() {
    use AgentLoopVerdict::{Continue, Nudge, Stop};
    let calls: Vec<Value> = [1, 2, 3, 4, 5, 1, 2, 3]
        .map(|page| json!({ "page": page }))
        .into();
    let answer = |arguments: &Value| rows(&arguments.to_string(), 4_000);
    let (told, left_out) = verdicts(&calls, answer, true);
    assert!(left_out >= 3, "{left_out}");
    assert_eq!(told, [Continue; 8]);
    // The detector that is not told sees three rounds with nothing new.
    let (untold, _) = verdicts(&calls, answer, false);
    assert_eq!(untold, [[Continue; 7].as_slice(), &[Nudge]].concat());

    // A call whose answer is still there is a circle, whether the conversation was cut or not.
    let same = vec![json!({ "command": "kubectl get pods -A" }); 6];
    for (length, is_cut) in [(100, false), (4_000, true), (6_000, true)] {
        let (told, left_out) = verdicts(&same, |_| rows("pods", length), true);
        assert_eq!(left_out > 0, is_cut, "{length}");
        assert_eq!(told, [Continue, Continue, Continue, Nudge, Continue, Stop]);
    }
}

#[test]
fn cut_after_overflow_shrinks_conversation_and_falls_back_to_eliding_newest_results() {
    let mut messages = pages(6, 10_000);
    let sent = conversation_chars(&messages);
    let shrunk = cut_after_overflow(&mut messages, ContextSize::default());
    assert!(
        shrunk.is_some(),
        "expected overflow compaction to elide older tool results"
    );
    if let Some((smaller, cut)) = shrunk {
        assert!(cut.results > 0, "{cut:?}");
        assert!(smaller.max < sent);
        assert!(smaller.max <= sent * 3 / 4);
        assert!(cut.chars_after < cut.chars_before);
        assert_eq!(cut.chars_after, conversation_chars(&messages));
    }

    // When only two large tool results exist, stepping kept_results below 2 still elides them.
    let mut two_large = pages(2, 20_000);
    let shrunk_two = cut_after_overflow(&mut two_large, ContextSize::default());
    assert!(
        shrunk_two.is_some(),
        "expected overflow compaction to step kept_results down from 2"
    );
    if let Some((_, cut_two)) = shrunk_two {
        assert!(cut_two.results >= 1, "{cut_two:?}");
        assert!(cut_two.chars_after < cut_two.chars_before);
    }

    // Once every tool result is already elided, overflow compaction reports None.
    let mut only_prompt = question();
    assert!(cut_after_overflow(&mut only_prompt, ContextSize::default()).is_none());
}

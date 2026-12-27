//! A conversation of a client that cuts off what it sends of a long chat, as Gemini CLI does:
//! each message is shown once, as a message, and where something is missing the page says so.

use ou_analytics_api::llm_conversations::{
    build_transcript, read_call_content, LlmCallKind, LlmConversationCall,
};
use serde_json::{json, Value};

/// A call that began `at` seconds into the chat.
fn call(at: i64, kind: LlmCallKind, attributes: &Value) -> LlmConversationCall {
    LlmConversationCall {
        span_id: format!("span-{at}"),
        trace_id: "trace-1".to_string(),
        parent_span_id: String::new(),
        name: String::new(),
        start_ms: at * 1_000,
        end_ms: at * 1_000 + 500,
        status_is_error: false,
        status_message: String::new(),
        kind,
        model: String::new(),
        provider: String::new(),
        agent_name: String::new(),
        tool_name: String::new(),
        input_tokens: 0,
        output_tokens: 0,
        cost_usd: 0.0,
        issues: Vec::new(),
        user_label: String::new(),
        service_id: String::new(),
        content: read_call_content(Some(attributes), &[]),
    }
}

/// The call of the model that was sent `history` and answered with `answer`.
fn answer(at: i64, history: String, answer: String) -> LlmConversationCall {
    let messages = json!({ "gen_ai.input.messages": history, "gen_ai.output.messages": answer });
    call(at, LlmCallKind::Answer, &messages)
}

fn said(role: &str, text: &str) -> Value {
    json!({ "role": role, "parts": [{ "text": text }] })
}

/// The JSON of `list` up to where `last` stands last in it, with the mark of a cut.
fn cut_off_after(list: &Value, last: &str) -> String {
    let whole = list.to_string();
    let kept = whole.rfind(last).map_or(0, |at| at + last.len());
    format!("{}...[TRUNCATED: original length 20000]", &whole[..kept])
}

/// Each step of the conversation: its type, what it says or the tool it is of, and whether its
/// end is missing.
fn shown(calls: &[LlmConversationCall]) -> Vec<(String, String, bool)> {
    let transcript = json!(build_transcript(calls));
    let steps = transcript["steps"].as_array().cloned().unwrap_or_default();
    steps
        .iter()
        .map(|step| {
            let [kind, tool, text] = ["type", "toolName", "text"]
                .map(|key| step[key].as_str().unwrap_or_default().to_string());
            let says = if tool.is_empty() { text } else { tool };
            (kind, says, step["cutOff"] == true)
        })
        .collect()
}

fn steps(expected: &[(&str, &str, bool)]) -> Vec<(String, String, bool)> {
    expected
        .iter()
        .map(|(kind, says, cut_off)| (kind.to_string(), says.to_string(), *cut_off))
        .collect()
}

#[test]
fn an_answer_that_was_cut_off_is_whole_where_the_next_call_repeats_it() {
    let question = said("user", "What is in docs?");
    let whole = said("model", "Two files, hello.md and bye.md.");
    let next = json!([question, whole, said("user", "Open the first.")]);
    let first = answer(
        1,
        json!([question]).to_string(),
        cut_off_after(&json!([whole]), "Two files, hello"),
    );
    let second = |history: String| {
        answer(
            5,
            history,
            json!([said("model", "It is open.")]).to_string(),
        )
    };

    assert_eq!(
        shown(&[first.clone(), second(next.to_string())]),
        steps(&[
            ("user", "What is in docs?", false),
            ("assistant", "Two files, hello.md and bye.md.", false),
            ("user", "Open the first.", false),
            ("assistant", "It is open.", false),
        ])
    );
    // It goes on in there, and is cut off too.
    assert_eq!(
        shown(&[
            first.clone(),
            second(cut_off_after(&next, "hello.md and bye"))
        ]),
        steps(&[
            ("user", "What is in docs?", false),
            ("assistant", "Two files, hello.md and bye", true),
            ("history_cut_off", "", false),
            ("assistant", "It is open.", false),
        ])
    );
    // The history was cut off before it.
    assert_eq!(
        shown(&[first, second(cut_off_after(&next, "What is"))]),
        steps(&[
            ("user", "What is in docs?", false),
            ("assistant", "Two files, hello", true),
            ("history_cut_off", "", false),
            ("assistant", "It is open.", false),
        ])
    );
}

#[test]
fn the_rest_of_a_history_is_named_once_and_where_something_that_was_said_is_missing() {
    let asked = json!({ "id": "call-1", "name": "ls", "args": { "in": "docs" } });
    let chat = json!([
        said("user", "Go on."),
        said("model", "I have begun."),
        said("user", "Go on."),
        said("model", "I am half way."),
    ]);
    let model = |text: &str| json!([said("model", text)]).to_string();
    // The second "Go on." is new, though the first has been shown, and nothing after it is sent.
    let history = || cut_off_after(&chat, "Go");
    let run = json!({
        "gen_ai.tool.name": "ls",
        "gen_ai.tool.call_id": "ls__call-1",
        "gen_ai.tool.call.result": "hello.md",
    });
    let calls = [
        answer(1, json!([chat[0]]).to_string(), model("I have begun.")),
        answer(2, history(), model("I am half way.")),
        answer(
            3,
            history(),
            json!([{ "role": "model", "parts": [{ "functionCall": asked }] }]).to_string(),
        ),
        call(4, LlmCallKind::Tool, &run),
        answer(5, history(), model("I am done.")),
    ];
    assert_eq!(
        shown(&calls),
        steps(&[
            ("user", "Go on.", false),
            ("assistant", "I have begun.", false),
            ("user", "Go", false),
            ("history_cut_off", "", false),
            ("assistant", "I am half way.", false),
            // What was said before this call is not known.
            ("history_cut_off", "", false),
            ("tool_call", "ls", false),
            ("tool_result", "ls", false),
            ("assistant", "I am done.", false),
        ])
    );
}

/// A model may ask for a tool without an id, which only the run of the tool has.
#[test]
fn a_tool_that_was_asked_for_without_an_id_is_shown_once() {
    let asked =
        |folder: &str| json!({ "functionCall": { "name": "ls", "args": { "in": folder } } });
    let returned = |id: &str| {
        let response = json!({ "output": "hello.md" });
        json!({ "functionResponse": { "id": id, "name": "ls", "response": response } })
    };
    let run = |at: i64, id: &str, folder: &str| {
        let request = json!({ "callId": id, "name": "ls", "args": { "in": folder } });
        let response = json!({ "callId": id, "responseParts": [returned(id)] });
        let attributes = json!({
            "gen_ai.tool.name": "ls",
            "gen_ai.tool.call_id": id,
            "gen_ai.input.messages": request.to_string(),
            "gen_ai.output.messages": json!({ "request": request, "response": response }).to_string(),
        });
        call(at, LlmCallKind::Tool, &attributes)
    };
    let question = said("user", "Is hello.md in docs or in src?");
    let request = json!({ "role": "model", "parts": [asked("docs"), asked("src")] });
    let results = json!({ "role": "user", "parts": [returned("ls-1"), returned("ls-2")] });
    let calls = [
        answer(
            1,
            json!([question]).to_string(),
            json!([request]).to_string(),
        ),
        run(2, "ls-1", "src"),
        run(3, "ls-2", "docs"),
        answer(
            4,
            json!([question, request, results]).to_string(),
            json!([said("model", "In both.")]).to_string(),
        ),
    ];
    assert_eq!(
        shown(&calls),
        steps(&[
            ("user", "Is hello.md in docs or in src?", false),
            ("tool_call", "ls", false),
            ("tool_call", "ls", false),
            ("tool_result", "ls", false),
            ("tool_result", "ls", false),
            ("assistant", "In both.", false),
        ])
    );
    // Each result is under the call it answers.
    let transcript = build_transcript(&calls);
    let ids: Vec<&str> = transcript.steps[1..5]
        .iter()
        .map(|step| step.tool_call_id.as_str())
        .collect();
    assert_eq!(ids, ["ls-2", "ls-1", "ls-1", "ls-2"]);
}

#[test]
fn a_span_that_is_no_call_of_a_model_is_no_answer_that_is_missing() {
    let of_no_kind = call(1, LlmCallKind::Other, &json!({}));
    assert_eq!(shown(std::slice::from_ref(&of_no_kind)), steps(&[]));
    let of_a_model = LlmConversationCall {
        model: "gemini-2.5-flash-lite".to_string(),
        ..of_no_kind
    };
    assert_eq!(shown(&[of_a_model]), steps(&[("silent_answer", "", false)]));
}

/// What Gemini CLI puts before the first question of a session, in the same message.
fn session_context(day: &str) -> String {
    format!(
        "<session_context>\nThis is the Gemini CLI. We are setting up the context for our chat.\n\
         Today's date is {day}.\n</session_context>"
    )
}

#[test]
fn what_an_app_told_the_ai_stands_beside_the_question_it_came_with() {
    let question = "What is in docs?";
    let first_message = |day: &str| {
        let parts = json!([{ "text": session_context(day) }, { "text": question }]);
        json!({ "role": "user", "parts": parts })
    };
    let files = said("model", "Two files.");
    let calls = [
        answer(
            1,
            json!([first_message("Friday")]).to_string(),
            json!([files]).to_string(),
        ),
        // The session is resumed on another day.
        answer(
            90_000,
            json!([first_message("Saturday"), files, said("user", "Which?")]).to_string(),
            json!([said("model", "hello.md and bye.md.")]).to_string(),
        ),
    ];
    assert_eq!(
        shown(&calls),
        steps(&[
            ("user", question, false),
            ("assistant", "Two files.", false),
            ("user", "Which?", false),
            ("assistant", "hello.md and bye.md.", false),
        ])
    );
    let transcript = json!(build_transcript(&calls));
    assert_eq!(transcript["title"], question);
    assert_eq!(transcript["instructions"], "");
    let context_of = |step: usize| transcript["steps"][step].get("context").cloned();
    assert_eq!(context_of(0), Some(json!(session_context("Friday"))));
    assert_eq!(context_of(2), None);
}

#[test]
fn what_an_app_told_the_ai_can_be_read_where_the_question_was_cut_off() {
    let history = json!([{
        "role": "user",
        "parts": [{ "text": session_context("Friday") }, { "text": "What is in docs?" }],
    }]);
    let sent = "Today's date is Friday";
    let called = |at: i64, says: &str| {
        let attributes = json!({
            "gen_ai.system_instructions": "Be brief.",
            "gen_ai.input.messages": cut_off_after(&history, sent),
            "gen_ai.output.messages": json!([said("model", says)]).to_string(),
        });
        call(at, LlmCallKind::Answer, &attributes)
    };
    let calls = [called(1, "Two files."), called(5, "It is open.")];
    assert_eq!(
        shown(&calls),
        steps(&[
            ("history_cut_off", "", false),
            ("assistant", "Two files.", false),
            ("history_cut_off", "", false),
            ("assistant", "It is open.", false),
        ])
    );
    let transcript = json!(build_transcript(&calls));
    assert_eq!(transcript["title"], "");
    let context = session_context("Friday");
    let arrived = context.split(".\n</").next().unwrap_or_default();
    assert_eq!(
        transcript["instructions"],
        format!("Be brief.\n\n{arrived}")
    );
}

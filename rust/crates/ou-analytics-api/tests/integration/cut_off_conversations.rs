//! A conversation of a client that cuts off what it sends of a long chat, as Gemini CLI does:
//! each message is shown once, as a message, and where something is missing the page says so.

use ou_analytics_api::llm_conversations::{
    build_transcript, read_call_content, LlmCallKind, LlmConversationCall, LoggedQuestion,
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
    shown_with(calls, &[])
}

/// The same for who may read the log, in which the client wrote `questions`.
fn shown_with(
    calls: &[LlmConversationCall],
    questions: &[LoggedQuestion],
) -> Vec<(String, String, bool)> {
    let transcript = json!(build_transcript(calls, questions));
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
    let transcript = build_transcript(&calls, &[]);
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
    let transcript = json!(build_transcript(&calls, &[]));
    assert_eq!(transcript["title"], question);
    assert_eq!(transcript["instructions"], "");
    let context_of = |step: usize| transcript["steps"][step].get("context").cloned();
    assert_eq!(context_of(0), Some(json!(session_context("Friday"))));
    assert_eq!(context_of(2), None);
}

#[test]
fn instructions_that_were_cut_off_say_so() {
    let whole = "You are a shop assistant. Be brief.";
    let start = "You are a shop assistant. Be";
    let cut_off = cut_off_after(&json!(whole), "Be");
    let called = |at: i64, instructions: &str| {
        let attributes = json!({
            "gen_ai.system_instructions": instructions,
            "gen_ai.input.messages": json!([said("user", "What is in docs?")]).to_string(),
            "gen_ai.output.messages": json!([said("model", "Two files.")]).to_string(),
        });
        call(at, LlmCallKind::Answer, &attributes)
    };
    for (sent, read, is_cut_off) in [
        (json!(whole).to_string(), whole, false),
        (cut_off.clone(), start, true),
    ] {
        // Every call sends them again.
        let calls = [called(1, &sent), called(5, &sent)];
        let transcript = json!(build_transcript(&calls, &[]));
        assert_eq!(transcript["instructions"], read);
        assert_eq!(transcript["instructionsCutOff"], is_cut_off);
        assert!(shown(&calls).iter().all(|step| !step.2), "{sent}");
    }

    // Those that replace others are a step of the conversation.
    let changed = [called(1, "Be kind."), called(5, &cut_off)];
    let transcript = json!(build_transcript(&changed, &[]));
    assert_eq!(transcript["instructions"], "Be kind.");
    assert_eq!(transcript["instructionsCutOff"], false);
    let replaced = ("instructions".to_string(), start.to_string(), true);
    assert!(shown(&changed).contains(&replaced));
}

#[test]
fn what_an_app_told_the_ai_can_be_read_where_the_question_was_cut_off() {
    let history = json!([{
        "role": "user",
        "parts": [{ "text": session_context("Friday") }, { "text": "What is in docs?" }],
    }]);
    let sent = "Today's date is Friday";
    let called = |at: i64, instructions: &str, says: &str| {
        let attributes = json!({
            "gen_ai.system_instructions": instructions,
            "gen_ai.input.messages": cut_off_after(&history, sent),
            "gen_ai.output.messages": json!([said("model", says)]).to_string(),
        });
        call(at, LlmCallKind::Answer, &attributes)
    };
    let calls = [
        called(1, "Be brief.", "Two files."),
        called(5, "Be brief.", "It is open."),
    ];
    assert_eq!(
        shown(&calls),
        steps(&[
            ("history_cut_off", "", false),
            ("assistant", "Two files.", false),
            ("history_cut_off", "", false),
            ("assistant", "It is open.", false),
        ])
    );
    let context = session_context("Friday");
    let arrived = context.split(".\n</").next().unwrap_or_default();
    let instructions = cut_off_after(&json!("Be brief. Be kind."), "Be");
    let told_less = [called(1, &instructions, "Two files.")];
    for (calls, told) in [(&calls[..], "Be brief."), (&told_less[..], "Be brief. Be…")] {
        let transcript = json!(build_transcript(calls, &[]));
        assert_eq!(transcript["title"], "");
        assert_eq!(transcript["instructions"], format!("{told}\n\n{arrived}"));
    }
}

fn question_id(number: usize) -> String {
    format!("session-1########{number}")
}

/// Question `number` of a session of Gemini CLI, asked `at` seconds into it.
fn logged(number: usize, at: i64, text: &str) -> LoggedQuestion {
    LoggedQuestion {
        id: question_id(number),
        text: text.to_string(),
        at_ms: at * 1_000,
    }
}

/// A call that was made for question `number`: what was sent of the chat, and the answer.
fn answer_for(number: usize, at: i64, history: &str, says: &str) -> LlmConversationCall {
    let attributes = json!({
        "gen_ai.prompt.name": question_id(number),
        "gen_ai.input.messages": history,
        "gen_ai.output.messages": json!([said("model", says)]).to_string(),
    });
    call(at, LlmCallKind::Answer, &attributes)
}

#[test]
fn a_question_that_was_not_sent_is_shown_as_it_was_logged() {
    let files = "Two files, hello.md and bye.md.";
    let chat = json!([said("user", "What is in docs?"), said("model", files)]);
    // What is sent of the chat with each later call.
    let start = cut_off_after(&chat, "Two files, hello");
    let calls = [
        answer_for(0, 2, &json!([chat[0]]).to_string(), files),
        answer_for(1, 12, &start, "Let me read it."),
        answer_for(1, 14, &start, "It says hello."),
        answer_for(2, 22, &start, "I am half way."),
        answer_for(3, 32, &start, "I am done."),
    ];
    let questions = [
        logged(0, 1, "What is in docs?"),
        logged(1, 11, "Open the first."),
        logged(2, 21, "Go on."),
        logged(3, 31, "Go on."),
    ];
    assert_eq!(
        shown_with(&calls, &questions),
        steps(&[
            ("user", "What is in docs?", false),
            ("assistant", files, false),
            ("user", "Open the first.", false),
            ("assistant", "Let me read it.", false),
            ("assistant", "It says hello.", false),
            ("user", "Go on.", false),
            ("assistant", "I am half way.", false),
            ("user", "Go on.", false),
            ("assistant", "I am done.", false),
        ])
    );
    let transcript = build_transcript(&calls, &questions);
    let asked: Vec<i64> = transcript
        .steps
        .iter()
        .filter(|step| step.text == "Go on.")
        .map(|step| step.at_ms)
        .collect();
    assert_eq!(asked, [21_000, 31_000]);

    // One question is not in the log.
    assert_eq!(
        shown_with(&calls, &[&questions[..2], &questions[3..]].concat())[5..],
        steps(&[
            ("history_cut_off", "", false),
            ("assistant", "I am half way.", false),
            ("user", "Go on.", false),
            ("assistant", "I am done.", false),
        ])
    );
    // Who may not read the log is told where a question may be missing.
    assert_eq!(
        shown(&calls),
        steps(&[
            ("user", "What is in docs?", false),
            ("assistant", files, false),
            ("history_cut_off", "", false),
            ("assistant", "Let me read it.", false),
            ("history_cut_off", "", false),
            ("assistant", "It says hello.", false),
            ("history_cut_off", "", false),
            ("assistant", "I am half way.", false),
            ("history_cut_off", "", false),
            ("assistant", "I am done.", false),
        ])
    );
}

#[test]
fn a_question_that_was_cut_off_is_shown_whole_and_once() {
    let question = "What is poem.txt about?";
    let parts = json!([{ "text": "Today is Friday." }, { "text": question }]);
    let chat = json!([{ "role": "user", "parts": parts }]);
    let start = cut_off_after(&chat, "What is poem");
    let calls = [
        answer_for(0, 2, &start, "Let me read it."),
        answer_for(0, 4, &start, "The sea."),
        // It is asked once more, and the first of the two is all that is sent.
        answer_for(1, 12, &start, "Still the sea."),
    ];
    assert_eq!(
        shown_with(&calls, &[logged(0, 1, question), logged(1, 11, question)]),
        steps(&[
            ("user", "Today is Friday.\n\nWhat is poem.txt about?", false),
            ("assistant", "Let me read it.", false),
            ("assistant", "The sea.", false),
            ("user", question, false),
            ("assistant", "Still the sea.", false),
        ])
    );
}

#[test]
fn a_question_is_shown_as_often_as_it_was_asked_where_the_chat_was_shortened() {
    let go_on = said("user", "Go on.");
    let summary = said("user", "The chat so far, in short.");
    let calls = [
        answer_for(0, 2, &json!([go_on]).to_string(), "I am half way."),
        // The chat was replaced by its summary, so the question stands in it once.
        answer_for(1, 12, &json!([summary, go_on]).to_string(), "I am done."),
    ];
    assert_eq!(
        shown_with(&calls, &[logged(0, 1, "Go on."), logged(1, 11, "Go on.")]),
        steps(&[
            ("user", "Go on.", false),
            ("assistant", "I am half way.", false),
            ("user", "Go on.", false),
            ("user", "The chat so far, in short.", false),
            ("assistant", "I am done.", false),
        ])
    );
}

/// Where a client goes by one id for a whole session, the time tells its questions apart.
#[test]
fn a_call_was_made_for_the_last_question_before_it() {
    let calls = [2, 12].map(|at| {
        let attributes = json!({ "gen_ai.prompt.name": question_id(0) });
        call(at, LlmCallKind::Answer, &attributes)
    });
    let questions = [
        logged(0, 11, "Which?"),
        logged(0, 1, "What is in docs?"),
        logged(0, 21, "Open it."),
    ];
    assert_eq!(
        shown_with(&calls, &questions),
        steps(&[
            ("user", "What is in docs?", false),
            ("silent_answer", "", false),
            ("user", "Which?", false),
            ("silent_answer", "", false),
        ])
    );
    let transcript = build_transcript(&calls, &questions);
    assert_eq!(transcript.title, "What is in docs?");
    assert!(transcript.content_recorded);
    assert!(!build_transcript(&calls, &[]).content_recorded);
}

#[test]
fn what_an_app_told_the_ai_stands_beside_the_question_that_was_logged() {
    let question = "What is in docs?";
    let parts = json!([{ "text": session_context("Friday") }, { "text": question }]);
    let chat = json!([{ "role": "user", "parts": parts }]);
    let start = cut_off_after(&chat, "Today's date is Friday");
    let calls = [
        answer_for(0, 2, &start, "Two files."),
        answer_for(1, 12, &start, "It is open."),
    ];
    let questions = [logged(0, 1, question), logged(1, 11, "Open the first.")];
    assert_eq!(
        shown_with(&calls, &questions),
        steps(&[
            ("user", question, false),
            ("assistant", "Two files.", false),
            ("user", "Open the first.", false),
            ("assistant", "It is open.", false),
        ])
    );
    let transcript = build_transcript(&calls, &questions);
    assert_eq!(transcript.instructions, "");
    let context = session_context("Friday");
    let arrived = context.split(".\n</").next().unwrap_or_default();
    assert_eq!(transcript.steps[0].context, arrived);
    assert_eq!(transcript.steps[2].context, "");
}

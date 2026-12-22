//! `ModelReasoning` and `LLMStreamedAnswer` read as their Node originals do
//! (packages/Common/Utils/LLM/ModelReasoning.ts and
//! packages/Common/Server/Utils/LLM/LLMStreamedAnswer.ts).

use ou_ai::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn untouched(text: &str) -> ModelReasoningReading {
    ModelReasoningReading {
        answer: text.to_string(),
        reasoning: String::new(),
        had_reasoning: false,
        closed_block_it_never_opened: false,
        ended_inside_reasoning: false,
    }
}

#[test]
fn a_backtick_line_with_a_backtick_after_the_run_is_not_a_fence() -> TestResult {
    // CommonMark (and Node's findCode): a backtick fence's info string has no
    // backtick in it, so this line opens no block. Its code span still hides
    // the tag, so the reply is left as written.
    let text = "```a`</think>` b";
    assert_eq!(ModelReasoning::read(text), untouched(text));

    // Indented four spaces, the same line is indented code, tag and all.
    let text = "    ```x`</think>";
    assert_eq!(ModelReasoning::read(text), untouched(text));

    // A tilde run may have backticks after it: that still opens a fence, and
    // the tag inside the unclosed block is code.
    let text = "~~~a`b`\n</think>";
    assert_eq!(ModelReasoning::read(text), untouched(text));
    Ok(())
}

#[test]
fn white_space_is_javascripts_white_space() -> TestResult {
    // Node skips and trims `\s`: U+FEFF is white space there, U+0085 is not.
    let text = "\u{85}<think>a</think>b";
    assert_eq!(ModelReasoning::read(text), untouched(text));

    let read = ModelReasoning::read("<think>\u{feff}a\u{feff}</think>b");
    assert_eq!(read.reasoning, "a");
    assert_eq!(read.answer, "b");

    let read = ModelReasoning::read("<think>\u{85}</think>b");
    assert_eq!(read.reasoning, "\u{85}");
    assert!(read.had_reasoning);

    // "```" and a U+0085 does not close the fence, so the tag after it is
    // still in the (unclosed) block.
    let text = "```\nx\n```\u{85}\n</think>b";
    assert_eq!(ModelReasoning::read(text), untouched(text));

    // "\u{85}[DONE]" is not the end of the stream: it is a line that does not
    // parse, and the chunk after it is still read.
    let stream = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n",
        "data: \u{85}[DONE]\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n",
    );
    let reading = LLMStreamedAnswer::read(stream).ok_or("no chunk read")?;
    assert_eq!(
        reading.body["choices"][0]["message"]["content"],
        serde_json::json!("ab")
    );
    Ok(())
}

fn message_of(stream: &str) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let reading = LLMStreamedAnswer::read(stream).ok_or("no chunk read")?;
    Ok(reading.body["choices"][0]["message"].clone())
}

#[test]
fn only_the_first_choice_is_read_whatever_number_the_others_carry() -> TestResult {
    // Node skips a choice whose index is any number but 0.
    let stream = concat!(
        "data: {\"choices\":[",
        "{\"index\":-1,\"delta\":{\"content\":\"x\"}},",
        "{\"index\":0.5,\"delta\":{\"content\":\"y\"}},",
        "{\"index\":2,\"delta\":{\"content\":\"w\"}},",
        "{\"index\":\"1\",\"delta\":{\"content\":\"s\"}},",
        "{\"index\":0,\"delta\":{\"content\":\"z\"}}",
        "]}\n\n",
    );
    assert_eq!(message_of(stream)?["content"], serde_json::json!("sz"));
    Ok(())
}

#[test]
fn a_tool_call_piece_index_is_any_number_at_or_above_zero_rounded_down() -> TestResult {
    // Node: `typeof index === "number" && index >= 0` → `Math.floor(index)`.
    let stream = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[",
        "{\"index\":1.7,\"id\":\"call_a\",\"function\":{\"name\":\"search_logs\",\"arguments\":\"{\\\"q\\\":\"}},",
        "{\"index\":1,\"function\":{\"arguments\":\"1}\"}},",
        "{\"index\":1e3,\"id\":\"call_far\",\"function\":{\"name\":\"far\",\"arguments\":\"{}\"}}",
        "]}}]}\n\n",
    );
    let message = message_of(stream)?;
    assert_eq!(
        message["tool_calls"],
        serde_json::json!([{
            "id": "call_a",
            "type": "function",
            "function": { "name": "search_logs", "arguments": "{\"q\":1}" }
        }])
    );
    Ok(())
}

#[test]
fn a_thinking_part_is_kept_even_when_it_has_no_text() -> TestResult {
    // Node pushes readPartText(part) for every thinking/reasoning part, so the
    // answer carries reasoning_content (here empty) once one was streamed.
    let stream = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":[",
        "{\"type\":\"thinking\"},",
        "{\"type\":\"reasoning\",\"reasoning\":7},",
        "{\"type\":\"text\",\"text\":\"a\"}",
        "]}}]}\n\n",
    );
    let message = message_of(stream)?;
    assert_eq!(
        message,
        serde_json::json!({
            "role": "assistant",
            "content": "a",
            "reasoning_content": ""
        })
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// ModelReasoning.test.ts, ported case for case.
// ---------------------------------------------------------------------------

fn read(text: &str) -> ModelReasoningReading {
    ModelReasoning::read(text)
}

fn assert_untouched(text: &str) {
    assert_eq!(read(text), untouched(text), "{text:?}");
}

#[test]
fn the_stray_closing_tag_of_issue_11255() {
    let reading = read("</think>I now have a comprehensive picture of this incident. Let me summarize my findings.");
    assert_eq!(
        reading.answer,
        "I now have a comprehensive picture of this incident. Let me summarize my findings."
    );
    assert!(reading.had_reasoning);
    assert!(reading.closed_block_it_never_opened);
    assert_eq!(reading.reasoning, "");

    assert_eq!(
        read("\n</think>\n\nThe root cause is the connection pool.").answer,
        "The root cause is the connection pool."
    );

    let reading = read(
        &[
            "Okay, so the user wants the most likely root cause of this incident. Let me look at what the tools returned.",
            "",
            "The error rate on checkout-api rose at 02:38, right after deploy 4f1c. The database looked healthy.",
            "</think>",
            "",
            "## Most likely root cause",
            "",
            "Deploy 4f1c to **checkout-api** at 02:38 [C1].",
        ]
        .join("\n"),
    );
    assert_eq!(
        reading.answer,
        "## Most likely root cause\n\nDeploy 4f1c to **checkout-api** at 02:38 [C1]."
    );
    assert!(reading.reasoning.contains("Okay, so the user wants"));
    assert!(reading.reasoning.contains("The database looked healthy."));
    assert!(!reading.reasoning.contains("</think>"));
    assert!(reading.closed_block_it_never_opened);
    assert!(!reading.ended_inside_reasoning);

    assert_eq!(
        read("so the deploy is the cause.</think>The deploy is the cause.").answer,
        "The deploy is the cause."
    );
    assert_eq!(
        read("thinking</think>A stray </think> in the answer stays.").answer,
        "A stray </think> in the answer stays."
    );

    let reading = read("The logs show `<think>` and `</think>` markers from the app.\n</think>\n\nThe app's model leaks its reasoning.");
    assert_eq!(reading.answer, "The app's model leaks its reasoning.");
    assert!(reading.closed_block_it_never_opened);

    assert_eq!(
        read("Let me check the query:\n```sql\nSELECT * FROM incidents;\n```\nLooks fine.\n</think>\nThe query is fine.").answer,
        "The query is fine."
    );
    assert_eq!(read("reasoning</THINK>Answer").answer, "Answer");
    assert_eq!(read("reasoning</Think>\n\nAnswer").answer, "Answer");
    assert_eq!(
        read("reasoning</think>\n\n<think>\n\n</think>\n\nAnswer").answer,
        "Answer"
    );
}

#[test]
fn a_reasoning_block_the_reply_opens_with() {
    let reading = read("<think>\nOkay, let me analyze the incident timeline.\n</think>\n\nThe incident started at 02:38.");
    assert_eq!(reading.answer, "The incident started at 02:38.");
    assert_eq!(
        reading.reasoning,
        "Okay, let me analyze the incident timeline."
    );
    assert!(reading.had_reasoning);
    assert!(!reading.closed_block_it_never_opened);
    assert!(!reading.ended_inside_reasoning);

    let reading = read("<think>\n\n</think>\n\nThe incident started at 02:38.");
    assert_eq!(reading.answer, "The incident started at 02:38.");
    assert_eq!(reading.reasoning, "");
    assert!(reading.had_reasoning);

    assert_eq!(read("\n\n  <think>plan</think>Answer").answer, "Answer");
    assert_eq!(read("\u{feff}<think>plan</think>Answer").answer, "Answer");
    assert_eq!(read("<THINK>plan</THINK>Answer").answer, "Answer");
    assert_eq!(read("<Think>plan</think>Answer").answer, "Answer");

    let reading = read("<think>first</think>\n<think>second</think>\n\nAnswer");
    assert_eq!(reading.answer, "Answer");
    assert_eq!(reading.reasoning, "first\n\nsecond");

    assert_eq!(
        read("<think>a tag `</think>` here</think> rest").answer,
        "` here</think> rest"
    );
    assert_eq!(
        read("<think>I said <think> once</think>Answer").answer,
        "Answer"
    );
    assert_eq!(
        read("<think>x</think>\n\n# Root cause\n\n- one\n- two\n").answer,
        "# Root cause\n\n- one\n- two\n"
    );
    assert_eq!(
        read("<think>plan</think>Models wrap their reasoning in `<think>` tags.").answer,
        "Models wrap their reasoning in `<think>` tags."
    );

    // "İ" becomes two characters in lower case; the tags must not shift.
    let dotted = "İ".repeat(40);
    let reading = read(&format!("<think>{dotted}</think>İstanbul is down."));
    assert_eq!(reading.answer, "İstanbul is down.");
    assert_eq!(reading.reasoning, dotted);
    assert_eq!(read(&format!("{dotted}</think>İzmir")).answer, "İzmir");
}

#[test]
fn a_block_the_reply_opens_and_never_closes() {
    let reading = read("<think>\nOkay, the user wants the root cause. Let me look at the");
    assert_eq!(reading.answer, "");
    assert_eq!(
        reading.reasoning,
        "Okay, the user wants the root cause. Let me look at the"
    );
    assert!(reading.had_reasoning);
    assert!(reading.ended_inside_reasoning);

    let reading = read("<think>");
    assert_eq!(reading.answer, "");
    assert!(reading.ended_inside_reasoning);

    let reading = read("<think>first</think>\n<think>second, cut off");
    assert_eq!(reading.answer, "");
    assert_eq!(reading.reasoning, "first\n\nsecond, cut off");
    assert!(reading.ended_inside_reasoning);

    let reading = read("</think>");
    assert_eq!(reading.answer, "");
    assert!(reading.had_reasoning);
    assert!(reading.closed_block_it_never_opened);
    assert!(!reading.ended_inside_reasoning);

    // A closed block and white space to the end: no answer, nothing cut off.
    let reading = read("<think>plan</think>  \n ");
    assert_eq!(reading.answer, "");
    assert_eq!(reading.reasoning, "plan");
    assert!(!reading.ended_inside_reasoning);
}

#[test]
fn the_reasoning_wrappers_of_other_model_families() {
    for reply in [
        "<thinking>\nplan\n</thinking>\n\nAnswer",
        "<thought>plan</thought>\nAnswer",
        "<reasoning>plan</reasoning>\n\nAnswer",
        "<reason>plan</reason>Answer",
        "<seed:think>plan</seed:think>\n\nAnswer",
        "<|begin_of_thought|>\n\nplan\n\n<|end_of_thought|>\n\nAnswer",
        "\u{25C1}think\u{25B7}plan\u{25C1}/think\u{25B7}Answer",
        "[THINK]plan[/THINK]Answer",
    ] {
        let reading = read(reply);
        assert_eq!(reading.answer, "Answer", "{reply:?}");
        assert_eq!(reading.reasoning, "plan", "{reply:?}");
        assert!(reading.had_reasoning, "{reply:?}");
    }

    assert_untouched("[Think](https://example.com/runbook) of the queue first.");
    assert_untouched("[think]ing about it[/think]");
    // [THINK] matches as written: its closing tag is looked for as written.
    let reading = read("[THINK]plan[/think] cut off");
    assert_eq!(reading.answer, "");
    assert!(reading.ended_inside_reasoning);

    assert_untouched("The model output ends with </thinking> and then the answer.");
    assert_untouched("A stray </reasoning> tag shows in the widget.");
    assert_untouched("Look for [/THINK] in the logs.");
}

#[test]
fn what_is_not_the_models_reasoning_stays_exactly_as_written() {
    for text in [
        "I think the root cause is the database.",
        "Think step by step: first the deploy, then the pool.",
        "thinking, thinks, rethink, overthinking",
        "The user asked: \"Do you think it's the cache?\"",
        "<think about it> is not a tag.",
        "<thinker>Ada</thinker>",
        "<think",
        "</think",
        "think>",
        "To strip a model's reasoning, remove `</think>` and everything before it.",
        "Models end their reasoning with ``</think>``.",
        "`</think>` ``a ` </think> b``",
        "The model's raw output was:\n\n```\nOkay, the user wants the cause.</think>The cause is X.\n```\n\nso its server needs a reasoning parser.",
        "Output:\n~~~text\nplan</think>answer\n~~~\nDone.",
        "Output:\n  ```\n  </think>\n  ```\nDone.",
        "Output:\n```\nplan</think>answer",
        "Output:\n\n    plan</think>answer\n\nDone.",
        "Output:\n\n\t</think>\n\nDone.",
        "    <think>example</think>\n    answer",
        "\t<think>example</think>",
        "   \t<think>example</think>",
        "Escape it as \\</think> in Markdown.",
        "Use <think> and </think> to wrap the reasoning.",
        "Some models write <think>...</think> before their answer.",
        "The answer is X <think>maybe Y</think> and that is all.",
        "Watch for a <think> tag in the output.",
        "The `<think>` tag, and <think> with </think> in prose, are text.",
        "",
        "   \n\t ",
        "\n\n  The answer.  \n",
        "Here is what your app sent the model and what came back:\n\n```json\n{\"role\": \"assistant\", \"content\": \"<think>plan</think>Hi\"}\n```\n\nThe `</think>` above is the model's; `<think>` opens it.",
    ] {
        assert_untouched(text);
    }

    // A run of backticks closes only one of its length: the first "</think>"
    // is code, the second ends reasoning a template opened.
    assert_eq!(read("`</think>```a ` </think> b``").answer, "b``");

    // An escaped or coded opening tag does not open the closing tag after it.
    assert_eq!(read("\\<think> a</think>b").answer, "b");
    assert_eq!(read("`<think>` a</think>b").answer, "b");
    // Two short runs are no fence, and a closing fence needs a run as long.
    assert_eq!(read("``x``</think>b").answer, "b");
    assert_untouched("````\n```\n</think>\n````");
    assert_untouched("~~~\n```\n</think>");
    // A fence closed by a longer run of its own character.
    assert_eq!(read("```\nx\n`````\n</think>b").answer, "b");
}

#[test]
fn remove_from_is_the_answer_of_read() {
    assert_eq!(
        ModelReasoning::remove_from("<think>x</think>Answer"),
        "Answer"
    );
    assert_eq!(ModelReasoning::remove_from("x</think>Answer"), "Answer");
    assert_eq!(ModelReasoning::remove_from("I think so."), "I think so.");
    assert_eq!(ModelReasoning::remove_from(""), "");
}

/// xorshift64*: the pieces drawn need only be the same from run to run.
struct SeededRandom(u64);

impl SeededRandom {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n as u64) as usize
    }
}

const SAFE_PIECES: &[&str] = &[
    "The root cause is the pool.",
    " ",
    "\n",
    "\n\n",
    "I think",
    " so.",
    "Think about it.",
    "`</think>`",
    "`<think>`",
    "``a ` </think> b``",
    "\n```\nplan</think>answer\n```\n",
    "\n~~~\n<think>x</think>\n~~~\n",
    "\n\n    </think> in an indented line\n\n",
    "\\</think>",
    " <think> and </think> ",
    "<thinker>",
    "[think]",
    "</thinking>",
    "# Heading",
    "- a list item",
];

fn generate(random: &mut SeededRandom, pieces: usize) -> String {
    let mut parts = vec!["Answer:"];
    for _ in 0..pieces {
        parts.push(SAFE_PIECES[random.below(SAFE_PIECES.len())]);
    }
    parts.join(" ")
}

#[test]
fn generated_answers_read_whole() {
    let mut random = SeededRandom(11255);
    for _ in 0..2000 {
        let pieces = 1 + random.below(12);
        let answer = generate(&mut random, pieces);
        let reading = read(&answer);
        assert_eq!(reading.answer, answer);
        assert!(!reading.had_reasoning, "{answer:?}");
    }

    let mut random = SeededRandom(255);
    for index in 0..2000 {
        let pieces = 1 + random.below(12);
        let answer = generate(&mut random, pieces);
        assert_eq!(
            read(&format!("<think>\nplan {index}\n</think>\n\n{answer}")).answer,
            answer
        );
        assert_eq!(
            read(&format!("plan {index}\n</think>\n\n{answer}")).answer,
            answer
        );
    }
}

#[test]
fn a_reply_is_read_in_time_in_line_with_its_length() {
    const LENGTH: usize = 200_000;
    let repeat = |unit: &str| -> String {
        unit.repeat(LENGTH.div_ceil(unit.len()))
            .chars()
            .take(LENGTH)
            .collect()
    };
    let shapes = [
        repeat("</think"),
        format!("{}</think>x", repeat("`</think>` ")),
        format!("{}</think>x", repeat("`<think>` ")),
        format!("{}</think>", repeat("a <think> ")),
        repeat("<think></think>"),
        format!("<think>{}", repeat("<think>")),
        format!("{}</think>", repeat("` `` ``` ")),
        format!("{}</think>", repeat("```\n")),
        repeat("    </think>\n"),
        format!("{}</think>x", repeat(" ")),
    ];
    for text in shapes {
        let started = std::time::Instant::now();
        let _ = read(&text);
        // Linear work takes milliseconds even instrumented; quadratic work on
        // this length would take minutes.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "{:?}",
            &text[..20]
        );
    }
}

// ---------------------------------------------------------------------------
// LLMStreamedAnswer.test.ts, ported (the fixtures it reads are written out).
// ---------------------------------------------------------------------------

use serde_json::{json, Value};

fn to_event_stream(chunks: &[Value], done: bool) -> String {
    let mut out: String = chunks
        .iter()
        .map(|chunk| format!("data: {chunk}\n\n"))
        .collect();
    if done {
        out.push_str("data: [DONE]\n\n");
    }
    out
}

fn content_chunk(model: &str, delta: Value, finish_reason: Option<&str>) -> Value {
    json!({
        "id": "chatcmpl-11255",
        "object": "chat.completion.chunk",
        "created": 1_764_150_815,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "logprobs": null,
            "finish_reason": finish_reason,
        }],
    })
}

fn read_stream(text: &str) -> Result<LLMStreamedAnswerReading, Box<dyn std::error::Error>> {
    Ok(LLMStreamedAnswer::read(text).ok_or("the stream read as nothing")?)
}

fn message_and_finish(
    reading: &LLMStreamedAnswerReading,
) -> Result<(Value, Value), Box<dyn std::error::Error>> {
    let choice = reading
        .body
        .get("choices")
        .and_then(|c| c.get(0))
        .ok_or("no choice")?;
    Ok((choice["message"].clone(), choice["finish_reason"].clone()))
}

#[test]
fn the_streams_of_reasoning_models() -> TestResult {
    // Model Studio's QwQ: usage null until its own chunk, reasoning apart.
    let qwq = to_event_stream(
        &[
            json!({"choices": [{"delta": {"content": null, "role": "assistant", "reasoning_content": ""}, "index": 0, "finish_reason": null}], "usage": null, "model": "qwq-plus"}),
            json!({"choices": [{"delta": {"content": null, "reasoning_content": "嗯，用户想知道"}, "index": 0, "finish_reason": null}], "usage": null, "model": "qwq-plus"}),
            json!({"choices": [{"delta": {"content": "The deploy is the cause."}, "index": 0, "finish_reason": "stop"}], "usage": null, "model": "qwq-plus"}),
            json!({"choices": [], "usage": {"prompt_tokens": 300, "completion_tokens": 32, "total_tokens": 332}, "model": "qwq-plus"}),
        ],
        true,
    );
    let reading = read_stream(&qwq)?;
    let (message, finish) = message_and_finish(&reading)?;
    assert_eq!(message["content"], json!("The deploy is the cause."));
    assert_eq!(message["reasoning_content"], json!("嗯，用户想知道"));
    assert_eq!(finish, json!("stop"));
    assert_eq!(reading.body["usage"]["total_tokens"], json!(332));
    assert_eq!(reading.body["model"], json!("qwq-plus"));
    assert_eq!(reading.error_message, None);

    // Ollama's OpenAI-compatible endpoint: `reasoning` apart.
    let ollama = to_event_stream(
        &[
            content_chunk(
                "qwen3:8b",
                json!({"role": "assistant", "content": "", "reasoning": "Okay, the user"}),
                None,
            ),
            content_chunk(
                "qwen3:8b",
                json!({"content": "", "reasoning": " wants a cause."}),
                None,
            ),
            content_chunk(
                "qwen3:8b",
                json!({"content": "The deploy is the cause."}),
                Some("stop"),
            ),
        ],
        true,
    );
    let (message, _) = message_and_finish(&read_stream(&ollama)?)?;
    assert_eq!(message["content"], json!("The deploy is the cause."));
    assert_eq!(
        message["reasoning_content"],
        json!("Okay, the user wants a cause.")
    );

    // Magistral: thinking parts (made of text parts and strings) are
    // reasoning, text is the answer.
    let magistral = to_event_stream(
        &[
            content_chunk(
                "magistral-medium-2509",
                json!({"role": "assistant", "content": [{"type": "thinking", "thinking": [{"type": "text", "text": "Okay, the user wants"}]}]}),
                None,
            ),
            content_chunk(
                "magistral-medium-2509",
                json!({"content": [{"type": "thinking", "thinking": [" a root", 7, {"type": "text", "text": " cause."}]}, "not a part"]}),
                None,
            ),
            content_chunk(
                "magistral-medium-2509",
                json!({"content": "The deploy"}),
                None,
            ),
            content_chunk(
                "magistral-medium-2509",
                json!({"content": [{"type": "text", "text": " is the cause."}, {"type": "image"}]}),
                Some("stop"),
            ),
        ],
        true,
    );
    let (message, _) = message_and_finish(&read_stream(&magistral)?)?;
    assert_eq!(message["content"], json!("The deploy is the cause."));
    assert_eq!(
        message["reasoning_content"],
        json!("Okay, the user wants a root cause.")
    );

    // A part's text is read from `thinking`, then `reasoning`, then `text`.
    let parts = to_event_stream(
        &[content_chunk(
            "m",
            json!({"content": [
                {"type": "reasoning", "reasoning": "a"},
                {"type": "reasoning", "text": "b"},
                {"type": "thinking", "thinking": "c", "text": "ignored"}
            ]}),
            None,
        )],
        true,
    );
    let (message, _) = message_and_finish(&read_stream(&parts)?)?;
    assert_eq!(message["reasoning_content"], json!("abc"));
    assert_eq!(message["content"], Value::Null);

    // An error event is reported with what the stream sent before it.
    let error = to_event_stream(
        &[
            content_chunk("internal-llm", json!({"content": "The root cause"}), None),
            content_chunk("internal-llm", json!({"content": " is"}), None),
            json!({"error": {"object": "error", "message": "The model is overloaded. Please try again later.", "type": "ServiceUnavailableError", "code": 503}}),
        ],
        false,
    );
    let reading = read_stream(&error)?;
    assert_eq!(
        reading.error_message.as_deref(),
        Some("The model is overloaded. Please try again later.")
    );
    assert_eq!(
        message_and_finish(&reading)?.0["content"],
        json!("The root cause is")
    );
    Ok(())
}

#[test]
fn a_tag_split_across_pieces_is_one_tag() -> TestResult {
    let replies = [
        (
            "Okay, the deploy did it.\n</think>\n\nThe deploy is the cause.",
            "The deploy is the cause.",
        ),
        (
            "<think>\nOkay, the deploy did it.\n</think>\n\nThe deploy is the cause.",
            "The deploy is the cause.",
        ),
        (
            "</think>I now have a comprehensive picture.",
            "I now have a comprehensive picture.",
        ),
        (
            "Remove `</think>` and what comes before it.",
            "Remove `</think>` and what comes before it.",
        ),
        (
            "I think the deploy is the cause.",
            "I think the deploy is the cause.",
        ),
    ];
    let answer_of = |pieces: &[&str]| -> Result<String, Box<dyn std::error::Error>> {
        let chunks: Vec<Value> = pieces
            .iter()
            .map(|piece| content_chunk("m", json!({ "content": piece }), None))
            .collect();
        let (message, _) = message_and_finish(&read_stream(&to_event_stream(&chunks, true))?)?;
        Ok(ModelReasoning::read(message["content"].as_str().ok_or("no content")?).answer)
    };
    for (text, answer) in replies {
        let cuts: Vec<usize> = text
            .char_indices()
            .map(|(i, _)| i)
            .chain([text.len()])
            .collect();
        for (n, &first) in cuts.iter().enumerate() {
            assert_eq!(answer_of(&[&text[..first], &text[first..]])?, answer);
            for &second in cuts[n..].iter().step_by(3) {
                assert_eq!(
                    answer_of(&[&text[..first], &text[first..second], &text[second..]])?,
                    answer
                );
            }
        }
        let characters: Vec<String> = text.chars().map(String::from).collect();
        let pieces: Vec<&str> = characters.iter().map(String::as_str).collect();
        assert_eq!(answer_of(&pieces)?, answer);
    }
    Ok(())
}

#[test]
fn the_event_stream_format() -> TestResult {
    // CRLF line endings, comments and data without a space.
    let stream = [
        ": OPENROUTER PROCESSING".to_string(),
        String::new(),
        format!(
            "data:{}",
            content_chunk("m", json!({"content": "<think>x</th"}), None)
        ),
        String::new(),
        "event: message".to_string(),
        format!(
            "data: {}",
            content_chunk("m", json!({"content": "ink>Hi"}), None)
        ),
        "id: 2".to_string(),
        String::new(),
        "data: [DONE]".to_string(),
        String::new(),
    ]
    .join("\r\n");
    let (message, _) = message_and_finish(&read_stream(&stream)?)?;
    assert_eq!(message["content"], json!("<think>x</think>Hi"));
    assert_eq!(ModelReasoning::read("<think>x</think>Hi").answer, "Hi");

    // An event's data split over lines is one JSON value.
    let pretty =
        serde_json::to_string_pretty(&content_chunk("m", json!({"content": "Hello"}), None))?;
    let stream = format!(
        "{}\n\ndata: [DONE]\n\n",
        pretty
            .lines()
            .map(|line| format!("data: {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert_eq!(
        message_and_finish(&read_stream(&stream)?)?.0["content"],
        json!("Hello")
    );

    // An event that is not JSON is skipped, and nothing after [DONE] is read.
    let stream = [
        format!(
            "data: {}",
            content_chunk("m", json!({"content": "A"}), None)
        ),
        String::new(),
        "data: {not json".to_string(),
        String::new(),
        "data: [1, 2]".to_string(),
        String::new(),
        format!(
            "data: {}",
            content_chunk("m", json!({"content": "B"}), None)
        ),
        String::new(),
        "data: [DONE]".to_string(),
        String::new(),
        format!(
            "data: {}",
            content_chunk("m", json!({"content": "C"}), None)
        ),
        String::new(),
    ]
    .join("\n");
    assert_eq!(
        message_and_finish(&read_stream(&stream)?)?.0["content"],
        json!("AB")
    );

    // The last event needs no blank line after it.
    let stream = format!(
        "data: {}",
        content_chunk("m", json!({"content": "end"}), Some("stop"))
    );
    assert_eq!(
        message_and_finish(&read_stream(&stream)?)?.0["content"],
        json!("end")
    );

    // Only the first choice is the answer; a choice that is no object is skipped.
    let stream = to_event_stream(
        &[json!({"choices": [
            "not a choice",
            {"index": 0, "delta": {"content": "first"}},
            {"index": 1, "delta": {"content": "second"}},
            {"index": 0, "message": {"content": " whole"}},
            {"index": 0, "delta": "no delta", "finish_reason": ""}
        ]})],
        true,
    );
    let (message, finish) = message_and_finish(&read_stream(&stream)?)?;
    assert_eq!(message["content"], json!("first whole"));
    assert_eq!(finish, Value::Null);

    // The last finish reason, usage and model win; an empty model is no model.
    let stream = to_event_stream(
        &[
            content_chunk("a", json!({"content": "x"}), Some("length")),
            content_chunk("b", json!({}), Some("stop")),
            content_chunk("", json!({}), None),
            json!({"choices": [], "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}}),
            json!({"choices": [], "usage": {"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3}}),
        ],
        true,
    );
    let reading = read_stream(&stream)?;
    assert_eq!(message_and_finish(&reading)?.1, json!("stop"));
    assert_eq!(reading.body["model"], json!("b"));
    assert_eq!(reading.body["usage"]["total_tokens"], json!(3));

    // A message that brought no content says null, as a non-streamed one does.
    let stream = to_event_stream(
        &[
            content_chunk("m", json!({"role": "assistant"}), None),
            content_chunk("m", json!({}), Some("stop")),
        ],
        true,
    );
    let reading = read_stream(&stream)?;
    let (message, _) = message_and_finish(&reading)?;
    assert_eq!(message, json!({"role": "assistant", "content": null}));

    // A usage chunk alone is a chunk read; the answer it makes has no model.
    let reading = read_stream("data: {\"usage\": {\"total_tokens\": 4}}\n\n")?;
    assert_eq!(reading.body["usage"]["total_tokens"], json!(4));
    assert!(!reading.body.contains_key("model"));

    // Text that is no event stream is read as nothing.
    for text in [
        "",
        "<html><body>Bad gateway</body></html>",
        "data: [DONE]\n\n",
        "data: {\"hello\": \"world\"}\n\n",
        "data: {\"model\": \"m\", \"choices\": \"none\", \"error\": null}\n\n",
        "data: {\"error\": [\"not\", \"an\", \"error\"]}\n\n",
    ] {
        assert_eq!(LLMStreamedAnswer::read(text), None, "{text:?}");
    }
    Ok(())
}

#[test]
fn tool_calls_in_pieces() -> TestResult {
    // A server that sends each call whole, with no index, gives each the next place.
    let stream = to_event_stream(
        &[content_chunk(
            "m",
            json!({"tool_calls": [
                {"id": "a", "function": {"name": "one", "arguments": "{}"}},
                {"id": "b", "function": {"name": "two", "arguments": "{\"x\":1}"}}
            ]}),
            Some("tool_calls"),
        )],
        true,
    );
    let (message, finish) = message_and_finish(&read_stream(&stream)?)?;
    assert_eq!(
        message["tool_calls"],
        json!([
            {"id": "a", "type": "function", "function": {"name": "one", "arguments": "{}"}},
            {"id": "b", "type": "function", "function": {"name": "two", "arguments": "{\"x\":1}"}}
        ])
    );
    assert_eq!(finish, json!("tool_calls"));

    // Pieces of a call without an index find it by its id; a piece with
    // neither index nor id is a call of its own, and one that is no object
    // or has no function adds nothing to a call.
    let stream = to_event_stream(
        &[
            content_chunk(
                "m",
                json!({"tool_calls": [{"id": "a", "function": {"name": "one", "arguments": "{\"x\""}}]}),
                None,
            ),
            content_chunk(
                "m",
                json!({"tool_calls": [
                    {"id": "a", "function": {"arguments": ":1}"}},
                    "not a piece",
                    {"id": "a"},
                    {"function": {"name": "two", "arguments": 5}}
                ]}),
                None,
            ),
        ],
        true,
    );
    let (message, _) = message_and_finish(&read_stream(&stream)?)?;
    assert_eq!(
        message["tool_calls"],
        json!([
            {"id": "a", "type": "function", "function": {"name": "one", "arguments": "{\"x\":1}"}},
            {"id": "", "type": "function", "function": {"name": "two", "arguments": ""}}
        ])
    );

    // Arguments sent as an object are kept as their JSON, and a name only once.
    let stream = to_event_stream(
        &[
            content_chunk(
                "m",
                json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "one", "arguments": {"x": 1}}}]}),
                None,
            ),
            content_chunk(
                "m",
                json!({"tool_calls": [{"index": 0, "id": "z", "function": {"name": "other"}}]}),
                None,
            ),
        ],
        true,
    );
    let (message, _) = message_and_finish(&read_stream(&stream)?)?;
    assert_eq!(
        message["tool_calls"],
        json!([{"id": "a", "type": "function", "function": {"name": "one", "arguments": "{\"x\":1}"}}])
    );

    // An index past the most calls an answer is read with is skipped; a gap
    // left by a later index is no call.
    let stream = to_event_stream(
        &[content_chunk(
            "m",
            json!({"tool_calls": [
                {"index": 100_000, "id": "far", "function": {"name": "x", "arguments": "{}"}},
                {"index": 2, "id": "near", "function": {"name": "y", "arguments": "{}"}}
            ]}),
            None,
        )],
        true,
    );
    let (message, _) = message_and_finish(&read_stream(&stream)?)?;
    assert_eq!(
        message["tool_calls"],
        json!([{"id": "near", "type": "function", "function": {"name": "y", "arguments": "{}"}}])
    );

    // Past the most calls, a piece with no index is skipped too.
    let many: Vec<Value> = (0..MAX_STREAMED_TOOL_CALLS + 1)
        .map(|n| json!({"id": format!("c{n}"), "function": {"name": "t", "arguments": "{}"}}))
        .collect();
    let stream = to_event_stream(
        &[content_chunk("m", json!({ "tool_calls": many }), None)],
        true,
    );
    let (message, _) = message_and_finish(&read_stream(&stream)?)?;
    let calls = message["tool_calls"].as_array().ok_or("no calls")?;
    assert_eq!(calls.len(), MAX_STREAMED_TOOL_CALLS);
    Ok(())
}

#[test]
fn error_events() -> TestResult {
    let error_of = |chunk: Value| -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(read_stream(&to_event_stream(&[chunk], false))?.error_message)
    };
    assert_eq!(
        error_of(json!({"error": "upstream timed out"}))?.as_deref(),
        Some("upstream timed out")
    );
    for chunk in [
        json!({"error": {"code": 500}}),
        json!({"error": {"message": ""}}),
        json!({"error": ""}),
    ] {
        assert_eq!(
            error_of(chunk)?.as_deref(),
            Some("the stream ended with an error")
        );
    }
    Ok(())
}

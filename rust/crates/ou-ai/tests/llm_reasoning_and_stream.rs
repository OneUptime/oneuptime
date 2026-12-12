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

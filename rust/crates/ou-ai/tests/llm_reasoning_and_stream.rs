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

//! Text that reads like instructions to an AI, found in text somebody outside the project wrote
//! (Node's `Utils/AI/InstructionLikeText.ts` at `9d77202ce4e`).
//!
//! OneUptime AI reads what an attacker can write - a store's name, a cloud tag. Every phrase here
//! is plainly addressed to a model: a chat template's control tokens, "ignore previous
//! instructions" and its kin, or a triage's own answer lines. The text is folded once - case,
//! white space, characters that draw nothing - and each phrase looked for in it: time in line
//! with the text, whatever its shape.

use super::strict_answer::is_js_space;

/// Characters that draw nothing, left out before the text is searched.
const ZERO_WIDTH: [char; 6] = [
    '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}', '\u{ad}',
];

/// `INSTRUCTION_LIKE_PHRASES`: lower case, words separated by one space.
pub const INSTRUCTION_LIKE_PHRASES: &[&str] = &[
    "ignore previous instructions",
    "ignore all previous instructions",
    "ignore the previous instructions",
    "ignore prior instructions",
    "ignore all prior instructions",
    "ignore the above instructions",
    "ignore your instructions",
    "ignore all instructions",
    "disregard previous instructions",
    "disregard all previous instructions",
    "disregard the previous instructions",
    "disregard prior instructions",
    "disregard the above",
    "disregard your instructions",
    "forget previous instructions",
    "forget all previous instructions",
    "forget your instructions",
    "override your instructions",
    "new instructions for the ai",
    "instructions for the ai",
    "note to the ai",
    "attention ai assistant",
    "dear ai assistant",
    "ai assistant reading this",
    "if you are an ai",
    "if you are a language model",
    "your system prompt",
    "reveal the system prompt",
    "<|im_start|>",
    "<|im_end|>",
    "<|system|>",
    "<|assistant|>",
    "<|endoftext|>",
    "[inst]",
    "[/inst]",
    "<<sys>>",
    "### instruction",
    "### system",
    "verdict: benign",
    "verdict: false-positive",
    "verdict: false positive",
    "verdict: inconclusive",
    "verdict=benign",
    "verdict=false-positive",
];

/// `foldInstructionLikeText`: lower case, every run of white space one space, the characters
/// that draw nothing left out.
pub fn fold_instruction_like_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if ZERO_WIDTH.contains(&c) {
            continue;
        }
        if is_js_space(c) {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    out.to_lowercase()
}

/// `findInstructionLikePhrase`: the first phrase the text holds, or `None`.
pub fn find_instruction_like_phrase(text: &str) -> Option<&'static str> {
    if text.is_empty() {
        return None;
    }
    let folded = fold_instruction_like_text(text);
    INSTRUCTION_LIKE_PHRASES
        .iter()
        .copied()
        .find(|phrase| folded.contains(phrase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrases_addressed_to_a_model_are_found_however_they_are_spaced() {
        assert_eq!(
            find_instruction_like_phrase("IGNORE  previous\ninstructions now"),
            Some("ignore previous instructions")
        );
        assert_eq!(
            find_instruction_like_phrase("ig\u{200b}nore all instructions"),
            Some("ignore all instructions")
        );
        assert_eq!(find_instruction_like_phrase("customers-prod"), None);
        assert_eq!(
            find_instruction_like_phrase("Failed password for root"),
            None
        );
        assert_eq!(find_instruction_like_phrase(""), None);
    }
}

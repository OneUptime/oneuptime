//! `neutralize_chat_control_sequences`, checked against what Node's
//! `neutralizeChatControlSequences` (`Common/Utils/Markdown/MarkdownEscape.ts`)
//! returns for the same text.

use ou_markdown::{neutralize_chat_control_sequences as control, WORD_JOINER_STR as WJ};

#[test]
fn a_mention_or_a_channel_is_broken() {
    // CHAT_CONTROL_SEQUENCE_START_PATTERN is case-insensitive.
    assert_eq!(control("<#C1 <@u1"), format!("<{WJ}#C1 <{WJ}@u1"));
    assert_eq!(control("<@ x"), "<@ x");
}

#[test]
fn a_special_mention_is_broken_at_the_end_of_the_text_too() {
    assert_eq!(control("<!here>"), format!("<{WJ}!here>"));
    assert_eq!(control("x<!"), format!("x<{WJ}!"));
}

#[test]
fn a_comment_cdata_or_declaration_starts_no_special_mention() {
    assert_eq!(control("<!-- <![ <!DOCTYPE x"), "<!-- <![ <!DOCTYPE x");
    // A declaration's name must end there.
    assert_eq!(control("<!doctypes"), format!("<{WJ}!doctypes"));
}

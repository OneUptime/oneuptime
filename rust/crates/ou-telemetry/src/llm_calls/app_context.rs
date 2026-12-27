//! What an app itself tells the AI in a message of the person who uses it, beside their words.
//!
//! Gemini CLI puts the date, the system, the files of the folder and the project's memory before
//! the first question of a session, what is open in the editor before a question, and what a hook
//! adds behind it. Each is a part of its own in the person's message, and is known by how it
//! begins: a question that only speaks of such a text is the person's.

use ou_config::js::{trim, trim_start};

/// What the context of a session is in, and what it begins with there.
const SESSION: (&str, &str) = ("<session_context>", "</session_context>");
const SESSION_WORDS: &str = "This is the Gemini CLI. We are setting up the context for our chat.";
const HOOK: (&str, &str) = ("<hook_context>", "</hook_context>");
const EDITOR_WORDS: [&str; 2] = [
    "Here is the user's editor context as a JSON object. This is for your information only.",
    "Here is a summary of changes in the user's editor context, in JSON format. This is for your information only.",
];

/// Whether `text`, a part of a person's message, is what their app told the AI. The end of the
/// text may be missing.
pub fn is_app_context(text: &str) -> bool {
    let text = trim(text);
    let of_session = text.strip_prefix(SESSION.0).map_or(text, trim_start);
    let is_of_session = of_session.starts_with(SESSION_WORDS)
        && (text.ends_with(SESSION.1) || !text.contains(SESSION.1));
    is_of_session
        || (text.starts_with(HOOK.0) && text.ends_with(HOOK.1))
        || EDITOR_WORDS.iter().any(|words| text.starts_with(words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_an_app_wrote_is_told_from_a_question_about_it() {
        let session = format!("<session_context>\n{SESSION_WORDS}\nToday's date is Friday.");
        let [editor, changes] = EDITOR_WORDS.map(|words| format!("{words}\n```json\n{{}}\n```"));
        for of_the_app in [
            format!("{session}\n</session_context>"),
            // Its end was cut off, or its white space is one blank each.
            session.clone(),
            session.replace('\n', " "),
            format!("{SESSION_WORDS}\nToday's date is Friday."),
            "<hook_context>The tests ran.</hook_context>".to_string(),
            editor,
            changes,
        ] {
            assert!(is_app_context(&of_the_app), "{of_the_app}");
        }
        for of_the_person in [
            String::new(),
            "What is <session_context> in my prompt?".to_string(),
            "<session_context> is in my prompt. Why?".to_string(),
            format!("{session}\n</session_context>\nWhy does it send this?"),
            format!("Why does it send this? {session}"),
            "<hook_context>".to_string(),
            "This is the Gemini CLI. How do I start it?".to_string(),
        ] {
            assert!(!is_app_context(&of_the_person), "{of_the_person}");
        }
    }
}

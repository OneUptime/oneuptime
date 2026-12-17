//! The hooks of a service's AI note (`ServiceAINoteService`), what its team tells OneUptime AI
//! about it: its text is what a person would write - some words, at most
//! [`MAX_NOTE_LENGTH`] characters, without the white space around them.

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, UpdateBy};
use serde_json::Value;

/// The longest a note is (`MAX_SERVICE_AI_NOTE_LENGTH`).
pub const MAX_NOTE_LENGTH: usize = 2000;

/// A note of nothing.
pub const EMPTY_NOTE_PROBLEM: &str =
    "A note needs some words. Write what OneUptime AI should know about this service.";

/// A note's text as it is kept, or what to change (`readServiceAINoteText`).
pub fn read_note(note: Option<&Value>) -> Result<String, DbError> {
    let text = js::trim(note.and_then(Value::as_str).unwrap_or_default());
    if text.is_empty() {
        return Err(DbError::BadData(EMPTY_NOTE_PROBLEM.to_string()));
    }
    let length = js::length(text);
    if length > MAX_NOTE_LENGTH {
        return Err(DbError::BadData(format!(
            "A note can be at most {MAX_NOTE_LENGTH} characters, and this one is {length}. Shorten it, or write it as two notes."
        )));
    }
    Ok(text.to_string())
}

/// The hooks of `ServiceAINote`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServiceAiNoteHooks;

#[async_trait]
impl ModelHooks for ServiceAiNoteHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let note = read_note(create_by.data.get("note"))?;
        create_by
            .data
            .insert("note".to_string(), Value::String(note));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("note") {
            let note = read_note(update_by.data.get("note"))?;
            update_by
                .data
                .insert("note".to_string(), Value::String(note));
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_note_is_some_words_and_not_too_many() {
        assert_eq!(
            read_note(Some(&json!("  Pages the payments team. \n"))),
            Ok("Pages the payments team.".to_string())
        );
        for empty in [json!("  "), json!(null), json!(5)] {
            assert_eq!(
                read_note(Some(&empty)),
                Err(DbError::BadData(EMPTY_NOTE_PROBLEM.to_string()))
            );
        }
        assert_eq!(
            read_note(Some(&json!("x".repeat(2001)))),
            Err(DbError::BadData(
                "A note can be at most 2000 characters, and this one is 2001. Shorten it, or write it as two notes."
                    .to_string()
            ))
        );
    }
}

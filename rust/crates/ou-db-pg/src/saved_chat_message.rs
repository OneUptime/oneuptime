//! What OneUptime writes on a note it saves from a chat message, beside what the person who
//! asked for it writes (Node's `SavedChatMessageNote`).
//!
//! Such a note is created as that person, so their permissions, the plan and the approval of
//! public notes all hold. Two of its columns are OneUptime's alone: which message it came from
//! (`postedFromSlackMessageId`, so a message is saved once) and who wrote that message and when
//! (`savedFromChatMessage`). A person's create may not name them, and a create made as
//! OneUptime would skip the checks above.
//!
//! So they are handed to the note's hooks in the process, for the length of the one create,
//! and written once the create is permitted. They never travel in the create's misc data: that
//! comes from the body of a request too, where anybody could write it.

use std::future::Future;

use serde_json::{json, Value};

use crate::hooks::CreateBy;

/// Where a note's words come from.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedChatMessage {
    /// The message: its channel and its id (`getSourceMessageKey`).
    pub source_message_key: String,
    /// Its workspace, who wrote it and when it was posted, as the column keeps them.
    pub saved_from: Value,
}

impl SavedChatMessage {
    /// The message `message_id` of the channel `channel_id`.
    pub fn new(channel_id: &str, message_id: &str, saved_from: Value) -> Self {
        Self {
            source_message_key: source_message_key(channel_id, message_id),
            saved_from,
        }
    }
}

/// What a message is known by on the note saved from it (`getSourceMessageKey`).
pub fn source_message_key(channel_id: &str, message_id: &str) -> String {
    format!("{channel_id}:{message_id}")
}

tokio::task_local! {
    /// The message the note being created on this task is saved from.
    static HANDED_OVER: SavedChatMessage;
}

/// Runs `create`, the create of one note, with the message it is saved from handed to the
/// note's hooks.
pub async fn saved_from<F: Future>(message: SavedChatMessage, create: F) -> F::Output {
    HANDED_OVER.scope(message, create).await
}

/// Writes the message handed over onto a note whose create is permitted (`writeHandedOver`);
/// nothing for a note somebody writes themselves.
pub fn write_handed_over(create_by: &mut CreateBy) {
    let Ok(message) = HANDED_OVER.try_with(Clone::clone) else {
        return;
    };
    create_by.data.insert(
        "postedFromSlackMessageId".to_string(),
        json!(message.source_message_key),
    );
    create_by
        .data
        .insert("savedFromChatMessage".to_string(), message.saved_from);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::InteractionProps;
    use crate::PgRow;

    fn create() -> CreateBy {
        CreateBy::new(PgRow::new(), InteractionProps::default())
    }

    #[tokio::test]
    async fn a_note_saved_from_a_message_says_which_and_one_written_by_hand_says_nothing() {
        let mut by_hand = create();
        write_handed_over(&mut by_hand);
        assert!(by_hand.data.is_empty());

        let message = SavedChatMessage::new("19:ops", "170", json!({ "authorName": "Ada" }));
        let saved = saved_from(message, async {
            let mut saved = create();
            write_handed_over(&mut saved);
            saved
        })
        .await;
        assert_eq!(saved.data["postedFromSlackMessageId"], json!("19:ops:170"));
        assert_eq!(
            saved.data["savedFromChatMessage"],
            json!({ "authorName": "Ada" })
        );
    }

    #[tokio::test]
    async fn misc_data_a_request_may_carry_is_not_taken_for_it() {
        let mut create_by = create();
        create_by.misc_data_props.insert(
            "savedFromChatMessage".to_string(),
            json!({ "authorName": "X" }),
        );
        write_handed_over(&mut create_by);
        assert!(create_by.data.is_empty());
    }
}

//! A 📌 or a 📣 on a message in Slack, or Slack's own Pin, saves the message as a note on the
//! record it is about ([`crate::slack_reaction_notes`]).

use std::sync::Arc;

use ou_db_pg::workspace_messaging::WorkspaceType;
use serde_json::Value;
use uuid::Uuid;

use super::answer::{SlackPlace, SlackSender};
use crate::chat_members::{
    assert_table_is_on, connected_projects, member_in_project, ChatRefusal, ChatWorkspace,
};
use crate::chat_reaction_notes::{MessagePlace, NoteAsked, NoteKind, Saving};
use crate::connect_requests::{
    ConnectPress, WorkspacePendingAction, WorkspacePendingActionKind, WorkspacePendingMessage,
};
use crate::router::workspace_common::{
    base_url_of, bot_token_of, database_of, product_name_of, slack_client_for_state,
};
use crate::router::NotificationRouterState;
use crate::slack::message::thread_ts;
use crate::slack::SlackClient;
use crate::slack_reaction_notes::{record_of_message, NoteReaction, SlackReactionNotes};
use crate::workspace_app_outcomes::SlackRequestWorkspace;

/// Saves the message of a reaction, or of a pin, that asks for a note: behind the request, which
/// Slack waits three seconds for.
pub(super) fn take(
    state: &Arc<NotificationRouterState>,
    workspace: &SlackRequestWorkspace,
    event: &Value,
) {
    let Some(reaction) = NoteReaction::of_event(event) else {
        return;
    };
    let (state, workspace) = (Arc::clone(state), workspace.clone());
    ou_runtime::requests::spawn(async move {
        if let Err(error) = save(&state, &workspace, &reaction).await {
            tracing::warn!(%error, "Could not save a Slack message as a note.");
        }
    });
}

async fn save(
    state: &NotificationRouterState,
    workspace: &SlackRequestWorkspace,
    reaction: &NoteReaction,
) -> Result<(), String> {
    let Some((pool, service)) = database_of(state) else {
        return Ok(());
    };
    let in_slack = ChatWorkspace::SlackRequest(workspace);
    let projects = connected_projects(pool, in_slack).await;
    let projects = projects.map_err(|refusal| refusal.text(in_slack))?;
    let slack = slack_client_for_state(state);
    let message = MessagePlace {
        workspace: WorkspaceType::Slack,
        channel_id: &reaction.channel_id,
        message_id: &reaction.message_ts,
    };
    let thread_root = thread_root_of(state, &slack, &projects, message);
    let record = record_of_message(pool, &projects, message, thread_root).await;
    let Some(record) = record.map_err(|error| error.to_string())? else {
        return Ok(());
    };
    // An alert has no public notes: a 📣 there asks for nothing.
    if record.kind.note_table(reaction.kind).is_none() {
        return Ok(());
    }
    let bot_token = bot_token_of(state, record.project_id, "Slack").await;
    let bot_token = bot_token.unwrap_or_default();
    let saver = SlackReactionNotes {
        pool,
        service,
        slack: &slack,
        bot_token: &bot_token,
        base_url: base_url_of(state).unwrap_or_default(),
        product_name: product_name_of(state),
        approvals: state.public_note_approvals.as_deref(),
        claims: state.note_claims.as_deref(),
    };
    let notes = saver.notes();
    let note = NoteAsked {
        record,
        message,
        asked: reaction.kind,
        kind: notes.saved_as(record, reaction.kind).await?,
    };
    // Somebody else's reaction saved it already.
    if notes.has_note(&note).await? {
        return Ok(());
    }
    let (auth, person) = (state.auth_resolver.as_deref(), reaction.user_id.as_str());
    let member = async {
        let table = record.kind.chat_kind().table();
        assert_table_is_on(state.server_products.as_ref(), table).await?;
        member_in_project(pool, auth, in_slack, record.project_id, person).await
    };
    let saving = match member.await {
        Ok(member) => match notes.may_add(&member, &note).await {
            Ok(()) => saver.save(&member, &note).await?,
            Err(refusal) => Some(Saving::refused(refusal, in_slack)?),
        },
        Err(ChatRefusal::NotConnected) => {
            ask_to_connect(state, workspace, person, &note).await;
            return Ok(());
        }
        Err(refusal) => Some(Saving::refused(refusal, in_slack)?),
    };
    match saving {
        Some(Saving::Refused(why) | Saving::NothingToSave(why)) => {
            // Told in the channel, where they reacted, and only them.
            let place = place_of(state, workspace, person, &note).await;
            let why = ChatRefusal::Said(why);
            let press = ConnectPress::to(&note.purpose());
            let of_project = Some(record.project_id);
            place.refuse(state, &why, &press, of_project).await;
        }
        Some(Saving::Saved(_) | Saving::Duplicate) => {}
        None => tracing::debug!("A Slack message was gone before it was saved as a note."),
    }
    Ok(())
}

/// The first message of the thread a message is in, asked of the first project's bot that finds
/// the message; none when it is in no thread.
async fn thread_root_of(
    state: &NotificationRouterState,
    slack: &SlackClient,
    projects: &[Uuid],
    message: MessagePlace<'_>,
) -> Option<String> {
    for project_id in projects {
        let Some(token) = bot_token_of(state, *project_id, "Slack").await else {
            continue;
        };
        let read = slack.message_at(&token, message.channel_id, message.message_id);
        match read.await {
            Ok(Some(message)) => return thread_ts(&message).map(str::to_owned),
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(%error, "Could not read which thread a Slack message is in.");
            }
        }
    }
    None
}

async fn place_of(
    state: &NotificationRouterState,
    workspace: &SlackRequestWorkspace,
    person: &str,
    note: &NoteAsked<'_>,
) -> SlackPlace {
    let sender = SlackSender {
        workspace: workspace.clone(),
        slack_user_id: person.to_owned(),
        channel_id: Some(note.message.channel_id.to_owned()),
        ..SlackSender::default()
    };
    SlackPlace::of(state, sender, Some(note.record.project_id)).await
}

/// Asks whoever reacted to connect their account, once for a message: it is saved for them as
/// soon as they have.
async fn ask_to_connect(
    state: &NotificationRouterState,
    workspace: &SlackRequestWorkspace,
    person: &str,
    note: &NoteAsked<'_>,
) {
    let press = ConnectPress {
        purpose: note.purpose(),
        pending_action: Some(WorkspacePendingAction {
            kind: match note.kind {
                NoteKind::Private => WorkspacePendingActionKind::SavePrivateNote,
                NoteKind::Public => WorkspacePendingActionKind::SavePublicNote,
            },
            event_type: note.record.kind.chat_kind().table().to_owned(),
            event_id: note.record.id.to_string(),
            message: Some(WorkspacePendingMessage {
                channel_id: note.message.channel_id.to_owned(),
                message_id: note.message.message_id.to_owned(),
                team_id: None,
            }),
            public_note_approval: None,
        }),
        again: None,
    };
    let of_project = Some(note.record.project_id);
    let asking = async {
        let place = place_of(state, workspace, person, note).await;
        let refusal = ChatRefusal::NotConnected;
        place.refuse(state, &refusal, &press, of_project).await.0
    };
    let slack = (WorkspaceType::Slack, workspace.team_id.as_str());
    state
        .seen_slack_events
        .ask_to_connect_once(
            state.cache.as_deref(),
            slack,
            &note.message.key(),
            person,
            asking,
        )
        .await;
}

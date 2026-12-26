//! The public note posted with a state change (Node's `StateChangePublicNote`): status page
//! subscribers hear of it when the change was asked to tell them, and it is then the one message
//! they get about the change (`StateChangeSubscriberNotification`).

use super::{PublicNoteSpec, PUBLIC_NOTE_SPECS};
use crate::hooks::lifecycle::SavedStateChange;
use crate::hooks::{columns, find_rows, id_of, object, refuse, table};
use crate::public_note_approvals::is_approval_required;
use crate::state::StateTimelineRecordKind;
use crate::state_timeline::StateTransitionSideEffects;
use ou_db_pg::{CreateBy, DbError, HookContext, InteractionProps};
use ou_notifications::public_note_approval::PublicNoteKind;
use serde_json::{json, Value};
use uuid::Uuid;

/// The notes a status page shows of a record of `kind`; none of an alert.
fn spec_of(kind: StateTimelineRecordKind) -> Option<PublicNoteSpec> {
    let kind = match kind {
        StateTimelineRecordKind::Incident => PublicNoteKind::Incident,
        StateTimelineRecordKind::IncidentEpisode => PublicNoteKind::IncidentEpisode,
        StateTimelineRecordKind::ScheduledMaintenance => PublicNoteKind::ScheduledMaintenance,
        StateTimelineRecordKind::Alert | StateTimelineRecordKind::AlertEpisode => return None,
    };
    PUBLIC_NOTE_SPECS.into_iter().find(|spec| spec.kind == kind)
}

/// Refuses a change that comes with a public note, whole, when its record is private and takes
/// none (`PrivateRecordPublicNoteRule.assertStateChangeMayPostPublicNote`).
pub(in crate::hooks) async fn refuse_note_on_private_record(
    ctx: HookContext<'_>,
    kind: StateTimelineRecordKind,
    record_id: &str,
    effects: &StateTransitionSideEffects,
) -> Result<(), DbError> {
    let Some(spec) = spec_of(kind).filter(|_| effects.public_note.is_some()) else {
        return Ok(());
    };
    let Some(refusal) = spec.private_change_refusal else {
        return Ok(());
    };
    let record = object([("_id", json!(record_id))]);
    let select = columns(&["isPrivate"]);
    let records = find_rows(ctx, spec.parent_table, record, select, None, 1).await?;
    match records.first().and_then(|record| record.get("isPrivate")) {
        Some(Value::Bool(true)) => refuse(refusal),
        _ => Ok(()),
    }
}

/// Whether the public note a change comes with is the message subscribers get about it. One that
/// waits for approval is not: it may never be published, so the change tells them itself.
pub(in crate::hooks) async fn is_told_by_its_note(
    ctx: HookContext<'_>,
    kind: StateTimelineRecordKind,
    project_id: &str,
    effects: &StateTransitionSideEffects,
) -> Result<bool, DbError> {
    match spec_of(kind).filter(|_| effects.public_note.is_some()) {
        Some(spec) => Ok(!is_approval_required(ctx.service, spec.kind, project_id).await?),
        None => Ok(false),
    }
}

/// Posts the public note `change` came with, as whoever made the change and with the state its
/// messages name. An error is why it could not be posted.
pub(in crate::hooks) async fn post_note_of_change(
    ctx: HookContext<'_>,
    change: &SavedStateChange<'_>,
    posted_at: Value,
) -> Result<(), DbError> {
    let (Some(spec), Some(note)) = (spec_of(change.kind), &change.effects.public_note) else {
        return Ok(());
    };
    let asked = &change.create_by.data;
    let is_told = asked.get("shouldStatusPageSubscribersBeNotified") == Some(&Value::Bool(true));
    let row = object([
        ("projectId", json!(change.project_id)),
        (spec.parent_column, json!(change.record_id)),
        ("note", json!(note)),
        ("postedAt", posted_at),
        (
            "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
            json!(is_told),
        ),
    ]);
    let mut create_by = CreateBy::new(row, change.create_by.props.clone());
    if let Some(column) = spec.posted_with_state_column {
        create_by
            .server_set_columns
            .insert(column.to_string(), json!(change.state_id));
    }
    let posted = match table(spec.table) {
        Ok(notes) => ctx.service.create_with(notes, create_by).await.map(|_| ()),
        Err(error) => Err(error),
    };
    let Err(error) = posted else {
        return Ok(());
    };
    tracing::error!(
        table = spec.table,
        record_id = change.record_id,
        project_id = change.project_id,
        %error,
        "The public note of a state change could not be posted"
    );
    // The change was saved as told by its note: without it, it tells subscribers itself.
    if asked.get("subscriberNotificationStatus") != Some(&json!("Success")) {
        return Err(error);
    }
    let tells_itself = object([
        ("subscriberNotificationStatus", json!("Pending")),
        ("subscriberNotificationStatusMessage", Value::Null),
    ]);
    let queued = match Uuid::parse_str(&id_of(change.row, "_id")) {
        Ok(row_id) => {
            let props = InteractionProps::root_no_hooks();
            ctx.service
                .update_one_by_id(ctx.table, row_id, tells_itself, None, &props)
                .await
                .map(|_| ())
        }
        Err(error) => Err(DbError::Database(error.to_string())),
    };
    if let Err(error) = queued {
        tracing::error!(
            table = ctx.table.table_name,
            record_id = change.record_id,
            project_id = change.project_id,
            %error,
            "Status page subscribers were not told of a state change"
        );
    }
    Err(error)
}

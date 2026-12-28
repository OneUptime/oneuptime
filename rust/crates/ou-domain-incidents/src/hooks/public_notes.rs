//! Shared hooks for public notes (`IncidentPublicNote`, `IncidentEpisodePublicNote`,
//! `ScheduledMaintenancePublicNote`) and `PublicNoteApprovalStep` (`#14421` Finding 4,
//! `#14406` Finding 1).
//!
//! Enforces Node's `PublicNoteApprovalEngine`, `PrivateRecordPublicNoteRule`,
//! `PublicNoteApprovalWrites`, and `PublicNoteApprovalStepService`:
//! - Refuses non-root writes to OneUptime-managed approval columns (`isPublished`,
//!   `approvalStatus`, `approval`, `pendingNote`).
//! - Refuses public notes on private incidents and private incident episodes.
//! - Defaults `postedAt` to now (recording `keepPostedAt` when caller chose a time).
//! - Defaults `shouldStatusPageSubscribersBeNotifiedOnNoteCreated` from the parent record
//!   and sets `subscriberNotificationStatusOnNoteCreated = 'Skipped'` when notifications are off.
//! - Holds new notes (`isPublished = false`, `approvalStatus = 'WaitingForApproval'`, fresh
//!   `approval` round) when the project has public note approval turned on.
//! - Holds edits of published notes in `pendingNote` (leaving `note` unchanged on status pages)
//!   with CAS on `version`, refuses changing attachments of a published note while approval is
//!   required, and restarts approval on edits of unpublished notes.
//! - Tells subscribers of an edit that waits only once it is approved.
//! - Posts `PublicNote` or `PublicNoteApproval` activity feed entries on creates and edits.
//! - Refuses creating/updating a `PublicNoteApprovalStep` without at least one approver user or
//!   team, and refuses deleting the last step of an enabled approval policy.
//! - Writes down with a note that whoever it waits for is to be asked, and that the chat messages
//!   that asked about it are to say what became of it; and has the approvers of the waiting notes
//!   asked once the steps change ([`crate::public_note_approvals`]).

use super::feeds::extract_relation_ids;
use super::{
    columns, find_rows, id_of, is_set, now_text, object, project_of, refuse, IncidentsHookDeps,
};
use crate::policy_runs::schedule_roster::ScheduleChangeTellerRelay;
use crate::public_note_approvals::{
    dropped_edit, is_approval_required, waiting, ApprovalEventType, ApproverChange,
    CopiesOfDeleted, Deleting, LooksAfterNotes, NoteState, PublicNoteAsks, Round,
    UPDATE_MESSAGE_COLUMN, UPDATE_STATUS_COLUMN,
};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::{
    unwrap_typed_wire_scalar, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, MovedRow, OnCreate, OnDelete, OnUpdate,
    PgHookRegistry, PgRow, UpdateBy,
};
use ou_model_hooks::note_entries::NoteTable;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_notifications::public_note_approval::PublicNoteKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

mod with_state_change;

pub(super) use with_state_change::{
    is_told_by_its_note, post_note_of_change, refuse_note_on_private_record,
};

/// The columns OneUptime alone writes as a public note is approved
/// (`PUBLIC_NOTE_APPROVAL_COLUMNS`).
const APPROVAL_COLUMNS: [&str; 4] = ["isPublished", "approvalStatus", "approval", "pendingNote"];

/// Internal key carried on `update_by.misc_data_props` from `on_before_update` to
/// `on_update_permitted` so server-owned approval columns bypass caller column update checks.
/// Only this hook writes it: `on_before_update` drops a request's first.
const PENDING_APPROVAL_UPDATE_KEY: &str = "__ou_public_note_approval_update";

/// Refusal when a caller tries to delete the last step of an enabled approval policy
/// (`PublicNoteApprovalPolicyMessages.lastStepWhileOn`).
pub const LAST_APPROVAL_STEP_WHILE_ON_MESSAGE: &str = "Public notes need approval, so they need at least one approval step. Turn approval off first, or add another step before you delete this one.";

/// Refusal when an approval step has neither approver users nor approver teams
/// (`PublicNoteApprovalPolicyMessages.stepNeedsApprover`).
pub const APPROVAL_STEP_NEEDS_APPROVER_MESSAGE: &str =
    "Choose at least one person or team who can approve public notes for this step.";

/// Refusal when adding a public note to a private incident.
pub const PRIVATE_INCIDENT_PUBLIC_NOTE_MESSAGE: &str =
    "This incident is private, so public notes cannot be added to it. Use a private note.";

/// Refusal when adding a public note to a private incident episode.
pub const PRIVATE_EPISODE_PUBLIC_NOTE_MESSAGE: &str =
    "This episode is private, so public notes cannot be added to it. Use a private note.";

/// Refusal of a state change that comes with a public note, on a private incident.
const PRIVATE_INCIDENT_CHANGE_WITH_NOTE_MESSAGE: &str = "The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out.";

/// Refusal of a state change that comes with a public note, on a private incident episode.
const PRIVATE_EPISODE_CHANGE_WITH_NOTE_MESSAGE: &str = "The state was not changed: it comes with a public note, and this episode is private, so public notes cannot be added to it. Post the note as a private note, or leave it out.";

/// Refusal when editing multiple notes while approval is required.
pub const ONE_NOTE_AT_A_TIME_MESSAGE: &str =
    "Edit one public note at a time while public notes need approval.";

/// Refusal when changing attachments on a published note while approval is required.
pub const ATTACHMENTS_OF_PUBLISHED_NOTE_MESSAGE: &str = "The files of a published note cannot change while public notes need approval. Post a new note with the files instead.";

/// Refusal when a note changed concurrently before the edit was written.
pub const NOTE_CHANGED_MEANWHILE_MESSAGE: &str = "This public note changed a moment ago, so your edit was not saved. Refresh to see it as it is now, then make your edit again.";

/// Subscriber notification skip reason when notifications are disabled for a note.
const SUBSCRIBERS_SKIPPED_ON_NOTE_MESSAGE: &str =
    "Notifications were not sent to status page subscribers because notifications were disabled for this note.";

/// Registers public note and public note approval step hooks.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    let teller = &deps.schedule_change_teller;
    for spec in PUBLIC_NOTE_SPECS {
        let feeds = deps.feeds();
        registry.register_additional(
            spec.table,
            Arc::new(PublicNoteHooks {
                spec,
                feeds,
                teller: teller.clone(),
            }),
        )?;
        registry.register_additional(
            spec.parent_table,
            Arc::new(RecordOfPublicNotesHooks {
                kind: spec.kind,
                teller: teller.clone(),
            }),
        )?;
    }
    registry.register_additional(
        "PublicNoteApprovalStep",
        Arc::new(PublicNoteApprovalStepHooks {
            teller: teller.clone(),
        }),
    )?;
    Ok(())
}

/// What follows up a change of who approves public notes, and tells a record's feed of a note that
/// waits, once the server handed it over. Whoever a written note waits for is asked without it too,
/// by a job of the server.
fn asks(teller: &ScheduleChangeTellerRelay) -> Option<&PublicNoteAsks> {
    let asks = teller.get().map(|teller| teller.public_note_asks());
    if asks.is_none() {
        tracing::warn!("Public note approval: nothing here tells people, so a change of a public note or of its approval steps was not told");
    }
    asks
}

/// The project and id of each of `rows`.
fn projects_and_ids(rows: &[PgRow]) -> Vec<(Uuid, Uuid)> {
    let id = |row: &PgRow, column: &str| Uuid::parse_str(&id_of(row, column)).ok();
    rows.iter()
        .filter_map(|row| Some((id(row, "projectId")?, id(row, "_id")?)))
        .collect()
}

/// Holds `delete_by` to the rows it removes and reads the approval messages people got in chat
/// about them - notes of `kind`, or the records of such notes - which go with them.
async fn hold_and_read_copies(
    ctx: HookContext<'_>,
    teller: &ScheduleChangeTellerRelay,
    (kind, deleting): (PublicNoteKind, Deleting),
    mut delete_by: DeleteBy,
) -> Result<OnDelete, DbError> {
    // Where nobody is told, no message was sent.
    let Some(teller) = teller.get() else {
        return Ok(OnDelete::new(delete_by));
    };
    let rows = ctx
        .service
        .find_rows_and_hold_delete_to_them(
            ctx.table,
            &mut delete_by,
            &columns(&["_id", "projectId"]),
        )
        .await?;
    let copies = teller
        .public_note_asks()
        .copies_of_deleted(kind, deleting, &projects_and_ids(&rows))
        .await;
    Ok(OnDelete::with_carry_forward(
        delete_by,
        CarryForward::new(copies),
    ))
}

/// Has the messages [`hold_and_read_copies`] read say that what they asked about was deleted.
fn say_deleted(teller: &ScheduleChangeTellerRelay, on_delete: &mut OnDelete, deleted_ids: &[Uuid]) {
    if let (Some(copies), Some(teller)) = (
        on_delete.carry_forward.take::<CopiesOfDeleted>(),
        teller.get(),
    ) {
        teller.public_note_asks().after_deleted(copies, deleted_ids);
    }
}

#[derive(Debug, Clone, Copy)]
struct PublicNoteSpec {
    kind: PublicNoteKind,
    table: &'static str,
    parent_table: &'static str,
    parent_column: &'static str,
    parent_relation: &'static str,
    parent_notify_column: &'static str,
    private_refusal: Option<&'static str>,
    /// What a state change that comes with a note is refused with on a private record.
    private_change_refusal: Option<&'static str>,
    /// Where a note posted with a state change keeps the state the record moved to.
    posted_with_state_column: Option<&'static str>,
}

const PUBLIC_NOTE_SPECS: [PublicNoteSpec; 3] = [
    PublicNoteSpec {
        kind: PublicNoteKind::Incident,
        table: "IncidentPublicNote",
        parent_table: "Incident",
        parent_column: "incidentId",
        parent_relation: "incident",
        parent_notify_column: "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
        private_refusal: Some(PRIVATE_INCIDENT_PUBLIC_NOTE_MESSAGE),
        private_change_refusal: Some(PRIVATE_INCIDENT_CHANGE_WITH_NOTE_MESSAGE),
        posted_with_state_column: Some("postedWithIncidentStateId"),
    },
    PublicNoteSpec {
        kind: PublicNoteKind::IncidentEpisode,
        table: "IncidentEpisodePublicNote",
        parent_table: "IncidentEpisode",
        parent_column: "incidentEpisodeId",
        parent_relation: "incidentEpisode",
        parent_notify_column: "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated",
        private_refusal: Some(PRIVATE_EPISODE_PUBLIC_NOTE_MESSAGE),
        private_change_refusal: Some(PRIVATE_EPISODE_CHANGE_WITH_NOTE_MESSAGE),
        posted_with_state_column: None,
    },
    PublicNoteSpec {
        kind: PublicNoteKind::ScheduledMaintenance,
        table: "ScheduledMaintenancePublicNote",
        parent_table: "ScheduledMaintenance",
        parent_column: "scheduledMaintenanceId",
        parent_relation: "scheduledMaintenance",
        parent_notify_column: "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
        private_refusal: None,
        private_change_refusal: None,
        posted_with_state_column: Some("postedWithScheduledMaintenanceStateId"),
    },
];

struct PublicNoteHooks {
    spec: PublicNoteSpec,
    feeds: RecordFeeds,
    teller: ScheduleChangeTellerRelay,
}

#[derive(Debug)]
struct PublicNoteCreateCarry {
    is_required: bool,
    keep_posted_at: bool,
    submitted_by_user_id: Option<Uuid>,
    skip_subscribers: bool,
}

/// What an edit writes to its note besides, handed from `on_before_update` to
/// `on_update_permitted`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct ApprovalOfEdit {
    /// The columns of the note's approval.
    columns: Map<String, Value>,
    /// Its text waits in `pendingNote`, and the published note keeps its own.
    is_text_held: bool,
    /// Subscribers hear nothing of it now.
    is_told_later: bool,
}

impl ApprovalOfEdit {
    /// `update_by`, with this written once it is permitted, and `waiting` told of in its record's
    /// feed once it is written.
    fn carried_by(
        self,
        mut update_by: UpdateBy,
        waiting: Option<EditOfWaitingNote>,
    ) -> Result<OnUpdate, DbError> {
        let approval =
            serde_json::to_value(self).map_err(|error| DbError::Database(error.to_string()))?;
        update_by
            .misc_data_props
            .insert(PENDING_APPROVAL_UPDATE_KEY.to_string(), approval);
        Ok(match waiting {
            Some(waiting) => OnUpdate::with_carry_forward(update_by, CarryForward::new(waiting)),
            None => OnUpdate::new(update_by),
        })
    }
}

/// An edit that is no update of what status pages show, and is held to the version its note was
/// read at.
#[derive(Debug)]
struct EditOfWaitingNote {
    note_id: Uuid,
    turn: EditTurn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditTurn {
    /// The new text of a published note waits for approval.
    Sent,
    /// A note that is not published yet waits for approval again, as edited.
    SentAgain,
    /// The text is the published one again: the edit that waited is dropped.
    Withdrawn,
}

fn approval_column_written_by_oneuptime_message(column: &str) -> String {
    format!("{column} is set by OneUptime as a public note is approved, and cannot be written.")
}

/// Who `props` are, where they are somebody.
fn user_of(props: &InteractionProps) -> Option<Uuid> {
    Uuid::parse_str(props.user_id.as_deref()?).ok()
}

/// Whether an update asks to have subscribers told of it.
fn asks_to_tell_subscribers(data: &Map<String, Value>) -> bool {
    data.get(UPDATE_STATUS_COLUMN)
        .and_then(|status| unwrap_typed_wire_scalar(status).ok())
        .is_some_and(|status| status == "Pending")
}

fn count_relation_items(value: Option<&Value>) -> usize {
    match value {
        Some(Value::Array(items)) => items.iter().filter(|item| read_id(item).is_some()).count(),
        _ => 0,
    }
}

#[async_trait]
impl ModelHooks for PublicNoteHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_oneuptime = create_by.props.is_root || create_by.props.is_master_admin;

        // 1. Non-root callers may never directly set approval columns.
        if !is_oneuptime {
            for col in APPROVAL_COLUMNS {
                if create_by.data.contains_key(col) {
                    return refuse(approval_column_written_by_oneuptime_message(col));
                }
            }
        }

        // 2. Read parent record once for privacy refusal and default subscriber notification flag.
        let parent_id = create_by
            .data
            .get(self.spec.parent_column)
            .and_then(read_id)
            .or_else(|| {
                create_by
                    .data
                    .get(self.spec.parent_relation)
                    .and_then(read_id)
            });

        let parent_row = if let Some(ref pid) = parent_id {
            let mut select_cols = vec!["_id", self.spec.parent_notify_column];
            if self.spec.private_refusal.is_some() {
                select_cols.push("isPrivate");
            }
            find_rows(
                ctx,
                self.spec.parent_table,
                object([("_id", json!(pid))]),
                columns(&select_cols),
                None,
                1,
            )
            .await?
            .into_iter()
            .next()
        } else {
            None
        };

        // Refuse public notes on private incidents / private incident episodes.
        if let (Some(refusal_msg), Some(parent)) = (self.spec.private_refusal, parent_row.as_ref())
        {
            if parent.get("isPrivate") == Some(&Value::Bool(true)) {
                return refuse(refusal_msg);
            }
        }

        // 3. Default `postedAt` to now, tracking whether the caller explicitly chose a time.
        let keep_posted_at = is_set(&create_by.data, "postedAt");
        if !keep_posted_at {
            create_by
                .data
                .insert("postedAt".to_string(), json!(now_text()));
        }

        // 4. Default `shouldStatusPageSubscribersBeNotifiedOnNoteCreated` from parent when unset.
        let explicit_notify = create_by
            .data
            .get("shouldStatusPageSubscribersBeNotifiedOnNoteCreated")
            .and_then(Value::as_bool);
        let notify_subscribers = match explicit_notify {
            Some(flag) => flag,
            None => {
                let inherited = parent_row
                    .as_ref()
                    .and_then(|row| row.get(self.spec.parent_notify_column))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                create_by.data.insert(
                    "shouldStatusPageSubscribersBeNotifiedOnNoteCreated".to_string(),
                    json!(inherited),
                );
                inherited
            }
        };

        let project_id =
            project_of(&create_by.data, create_by.props.tenant_id.as_deref()).unwrap_or_default();
        let is_required = is_approval_required(ctx.service, self.spec.kind, &project_id).await?;

        let carry = PublicNoteCreateCarry {
            is_required,
            keep_posted_at,
            submitted_by_user_id: user_of(&create_by.props),
            skip_subscribers: !notify_subscribers,
        };
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create.carry_forward.take::<PublicNoteCreateCarry>() else {
            return Ok(());
        };
        let data = &mut on_create.create_by.data;
        if carry.skip_subscribers {
            data.insert(
                "subscriberNotificationStatusOnNoteCreated".to_string(),
                json!("Skipped"),
            );
            data.insert(
                "subscriberNotificationStatusMessage".to_string(),
                json!(SUBSCRIBERS_SKIPPED_ON_NOTE_MESSAGE),
            );
        }

        let is_oneuptime =
            on_create.create_by.props.is_root || on_create.create_by.props.is_master_admin;
        // Root/master-admin writes that explicitly set `isPublished` (e.g., migrations/fixtures)
        // are respected; otherwise OneUptime stamps every approval column cleanly.
        let is_stamped = !(is_oneuptime && data.contains_key("isPublished"));
        if is_stamped && carry.is_required {
            data.insert("isPublished".to_string(), json!(false));
            let mut round = Round::starting(Utc::now(), carry.submitted_by_user_id);
            round.keep_posted_at = carry.keep_posted_at;
            data.extend(waiting(&round));
            data.insert("pendingNote".to_string(), Value::Null);
        } else if is_stamped {
            data.insert("isPublished".to_string(), json!(true));
            data.insert("approvalStatus".to_string(), Value::Null);
            data.insert("approval".to_string(), Value::Null);
            data.insert("pendingNote".to_string(), Value::Null);
        }
        if is_set(data, "approvalStatus") {
            let looks_after = LooksAfterNotes(self.spec.kind);
            on_create.create_by.writes.push(Arc::new(looks_after));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let props = &on_create.create_by.props;
        if created.get("isPublished") != Some(&Value::Bool(false)) {
            if let Some(of) = NoteTable::named(self.spec.table) {
                self.feeds
                    .tell_note_posted(ctx.service, of, &created, &[], props)
                    .await;
            }
            return Ok(created);
        }
        // It waits: its channels hear of it, and its workflows start, once it is published.
        if let (Some(asks), Ok(note_id)) =
            (asks(&self.teller), Uuid::parse_str(&id_of(&created, "_id")))
        {
            asks.tell_sent(self.spec.kind, note_id, false, props).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook names the columns it writes a stage later: never the request.
        update_by
            .misc_data_props
            .remove(PENDING_APPROVAL_UPDATE_KEY);
        let is_oneuptime = update_by.props.is_root || update_by.props.is_master_admin;

        // 1. Refuse non-root callers directly modifying approval columns.
        if !is_oneuptime {
            for col in APPROVAL_COLUMNS {
                if update_by.data.contains_key(col) {
                    return refuse(approval_column_written_by_oneuptime_message(col));
                }
            }
        }

        // Root updates (such as approval decisions) bypass edit holding.
        if update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }

        let writes_text = update_by.data.contains_key("note");
        let writes_files = update_by.data.contains_key("attachments");
        if !writes_text && !writes_files {
            return Ok(OnUpdate::new(update_by));
        }

        let mut select = columns(&[
            "_id",
            "projectId",
            "note",
            "pendingNote",
            "isPublished",
            "approvalStatus",
            "approval",
            "version",
        ]);
        select.insert("attachments".to_string(), json!({ "_id": true }));
        let notes = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        if notes.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }

        let any_undecided = notes
            .iter()
            .any(|row| NoteState::of_row(row) != NoteState::Published);
        let mut any_required = false;
        let mut checked_projects: HashSet<String> = HashSet::new();
        for row in &notes {
            let pid = id_of(row, "projectId");
            if !pid.is_empty()
                && checked_projects.insert(pid.to_ascii_lowercase())
                && is_approval_required(ctx.service, self.spec.kind, &pid).await?
            {
                any_required = true;
                break;
            }
        }

        if !any_undecided && !any_required {
            return Ok(OnUpdate::new(update_by));
        }

        if notes.len() > 1 {
            return refuse(ONE_NOTE_AT_A_TIME_MESSAGE);
        }
        let note = &notes[0];
        let stored_text = note.get("note").and_then(Value::as_str).unwrap_or("");
        let is_text_changed = writes_text
            && update_by
                .data
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                != stored_text;

        let stored_files: HashSet<String> = extract_relation_ids(note.get("attachments"))
            .into_iter()
            .collect();
        let is_files_changed = writes_files && {
            let sent_files: HashSet<String> =
                extract_relation_ids(update_by.data.get("attachments"))
                    .into_iter()
                    .collect();
            sent_files != stored_files
        };

        let state = NoteState::of_row(note);
        let round = note.get("approval").and_then(Round::read);
        let mut sent = Round::starting(Utc::now(), user_of(&update_by.props));
        let note_id = Uuid::parse_str(&id_of(note, "_id"))
            .map_err(|error| DbError::Database(error.to_string()))?;
        let of_edit = |turn| Some(EditOfWaitingNote { note_id, turn });

        // Helper to enforce optimistic CAS on version (`holdToVersionRead`).
        let hold_version = |query: &mut Map<String, Value>| -> Result<(), DbError> {
            let Some(version) = note.get("version").and_then(Value::as_i64) else {
                return refuse(NOTE_CHANGED_MEANWHILE_MESSAGE);
            };
            query.insert("version".to_string(), json!(version));
            Ok(())
        };

        // Not published yet: written as it is sent, and sent for approval again from the first
        // step. Nobody was told of the note yet, so nobody hears of an update of it.
        if !state.is_published() {
            let mut approval = ApprovalOfEdit {
                is_told_later: true,
                ..ApprovalOfEdit::default()
            };
            if !is_text_changed && !is_files_changed {
                return approval.carried_by(update_by, None);
            }
            hold_version(&mut update_by.query)?;
            sent.keep_posted_at = round.is_some_and(|round| round.keep_posted_at);
            approval.columns = waiting(&sent);
            return approval.carried_by(update_by, of_edit(EditTurn::SentAgain));
        }

        // Published, and approval is no longer asked for: the edit applies, and takes the place
        // of one that waits.
        let pid = id_of(note, "projectId");
        if !is_approval_required(ctx.service, self.spec.kind, &pid).await? {
            if !state.is_of_edit() {
                return Ok(OnUpdate::new(update_by));
            }
            let approval = ApprovalOfEdit {
                columns: dropped_edit(round.as_ref()),
                ..ApprovalOfEdit::default()
            };
            return approval.carried_by(update_by, None);
        }

        // Published, and approval is asked for: its files cannot change.
        if is_files_changed {
            return refuse(ATTACHMENTS_OF_PUBLISHED_NOTE_MESSAGE);
        }
        if !writes_text {
            return Ok(OnUpdate::new(update_by));
        }

        // Back to the published text: an edit that waits is dropped.
        if !is_text_changed {
            if !state.is_of_edit() {
                return Ok(OnUpdate::new(update_by));
            }
            hold_version(&mut update_by.query)?;
            let approval = ApprovalOfEdit {
                columns: dropped_edit(round.as_ref()),
                is_text_held: false,
                is_told_later: true,
            };
            return approval.carried_by(update_by, of_edit(EditTurn::Withdrawn));
        }

        // The new text waits in `pendingNote`. `note` stays in the update until it is permitted,
        // so that it takes the permission to edit the note's text.
        let before = if state.is_of_edit() {
            round.and_then(|round| round.before)
        } else {
            Some(json!({
                "status": note.get("approvalStatus"),
                "round": note.get("approval"),
            }))
        };
        sent.is_edit = true;
        sent.before = before.or_else(|| Some(json!({ "status": null, "round": null })));
        let mut columns = waiting(&sent);
        let text = update_by.data.get("note").and_then(Value::as_str);
        columns.insert("pendingNote".to_string(), json!(text.unwrap_or_default()));
        hold_version(&mut update_by.query)?;
        let approval = ApprovalOfEdit {
            columns,
            is_text_held: true,
            is_told_later: true,
        };
        approval.carried_by(update_by, of_edit(EditTurn::Sent))
    }

    /// An edit that waits for approval is no update of the note yet: its record's feed says that
    /// it was sent. One that wrote nothing found its note changed since it was read - approved,
    /// rejected or edited - so whoever made it is told to look again.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let edit = on_update.carry_forward.take::<EditOfWaitingNote>();
        let update_by = &on_update.update_by;
        if let Some(EditOfWaitingNote { note_id, turn }) = edit {
            if !updated_ids.contains(&note_id) {
                return refuse(NOTE_CHANGED_MEANWHILE_MESSAGE);
            }
            if let Some(asks) = asks(&self.teller) {
                let (kind, props) = (self.spec.kind, &update_by.props);
                match turn {
                    EditTurn::Sent => asks.tell_sent(kind, note_id, false, props).await,
                    EditTurn::SentAgain => asks.tell_sent(kind, note_id, true, props).await,
                    EditTurn::Withdrawn => asks.tell_edit_withdrawn(kind, note_id, props).await,
                }
            }
            return Ok(());
        }
        let Some(of) =
            NoteTable::named(self.spec.table).filter(|_| is_set(&update_by.data, "note"))
        else {
            return Ok(());
        };
        for &note_id in updated_ids {
            self.feeds
                .tell_note_updated(ctx.service, of, note_id, &[], &update_by.props)
                .await;
        }
        Ok(())
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let approval = update_by
            .misc_data_props
            .remove(PENDING_APPROVAL_UPDATE_KEY)
            .map(serde_json::from_value::<ApprovalOfEdit>)
            .transpose()
            .map_err(|error| DbError::Database(error.to_string()))?;
        // The hook of subscribers' notifications has queued by now what the caller asked for.
        let is_told_later = asks_to_tell_subscribers(&update_by.data)
            && match &approval {
                Some(approval) => approval.is_told_later,
                None => self.names_an_unpublished_note(ctx, update_by).await?,
            };
        if is_told_later {
            update_by.data.remove(UPDATE_STATUS_COLUMN);
            update_by.data.remove(UPDATE_MESSAGE_COLUMN);
        }
        if let Some(mut approval) = approval {
            if approval.is_text_held {
                update_by.data.remove("note");
                let round = approval.columns.get_mut("approval");
                if let Some(round) = round
                    .and_then(Value::as_object_mut)
                    .filter(|_| is_told_later)
                {
                    // Once it is approved.
                    round.insert("notifySubscribersOfEdit".to_string(), json!(true));
                }
            }
            update_by.data.extend(approval.columns);
        }
        // Sent, dropped, decided or published: whom it waits for changed, or what they were asked
        // is no longer so.
        let is_written = |column: &&str| update_by.data.contains_key(*column);
        if APPROVAL_COLUMNS.iter().chain(&["note"]).any(is_written) {
            let looks_after = LooksAfterNotes(self.spec.kind);
            update_by.writes.push(Arc::new(looks_after));
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let deleting = (self.spec.kind, Deleting::Notes);
        hold_and_read_copies(ctx, &self.teller, deleting, delete_by).await
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        say_deleted(&self.teller, on_delete, deleted_ids);
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        say_deleted(&self.teller, on_delete, deleted_ids);
        Ok(())
    }
}

impl PublicNoteHooks {
    /// Whether an update that writes neither text nor files names a note that is not published:
    /// nobody was told of that one yet, so there is no update to tell them of.
    async fn names_an_unpublished_note(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<bool, DbError> {
        let writes = |column| update_by.data.contains_key(column);
        if update_by.props.is_root || writes("note") || writes("attachments") {
            return Ok(false);
        }
        let notes = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                update_by,
                &columns(&["_id", "isPublished"]),
            )
            .await?;
        Ok(notes
            .iter()
            .any(|note| !NoteState::of_row(note).is_published()))
    }
}

/// An incident, an episode or a maintenance event that is deleted takes its public notes with
/// it, and what approvers were asked about them (`PublicNoteApprovalEngine.beforeRecordsDelete`).
struct RecordOfPublicNotesHooks {
    /// The kind of its notes.
    kind: PublicNoteKind,
    teller: ScheduleChangeTellerRelay,
}

#[async_trait]
impl ModelHooks for RecordOfPublicNotesHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let deleting = (self.kind, Deleting::Records);
        hold_and_read_copies(ctx, &self.teller, deleting, delete_by).await
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        say_deleted(&self.teller, on_delete, deleted_ids);
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        say_deleted(&self.teller, on_delete, deleted_ids);
        Ok(())
    }
}

// ============================================================================
// PublicNoteApprovalStep Hooks (`PublicNoteApprovalStepService`, `#14406` F1, `A5-T2-14`)
// ============================================================================

struct PublicNoteApprovalStepHooks {
    teller: ScheduleChangeTellerRelay,
}

/// Whose notes the steps of a delete approve.
#[derive(Debug)]
struct DeletedSteps(Vec<ApproverChange>);

impl PublicNoteApprovalStepHooks {
    /// The notes these steps approve are followed up: another step, or another person, may be
    /// the one they wait for now.
    fn after_changed(&self, changes: impl IntoIterator<Item = ApproverChange>) {
        if let Some(asks) = asks(&self.teller) {
            asks.after_steps_changed(changes);
        }
    }
}

/// A kind of note that steps of `event_type` approve.
fn notes_of_event_type(event_type: &str) -> Option<PublicNoteKind> {
    match event_type {
        "Incident" => Some(PublicNoteKind::Incident),
        "ScheduledMaintenance" => Some(PublicNoteKind::ScheduledMaintenance),
        _ => None,
    }
}

/// Whose notes `step` approves; none for a row that does not say.
fn approver_change_of(step: &PgRow) -> Option<ApproverChange> {
    Some(ApproverChange {
        project_id: Uuid::parse_str(&id_of(step, "projectId")).ok()?,
        event_type: ApprovalEventType::from_value(step.get("eventType")?.as_str()?)?,
    })
}

#[async_trait]
impl ModelHooks for PublicNoteApprovalStepHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let event_type = create_by
            .data
            .get("eventType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if notes_of_event_type(event_type).is_none() {
            return refuse(
                "Say whose public notes the step approves: Incident or ScheduledMaintenance.",
            );
        }
        let users = count_relation_items(create_by.data.get("approverUsers"));
        let teams = count_relation_items(create_by.data.get("approverTeams"));
        if users == 0 && teams == 0 {
            return refuse(APPROVAL_STEP_NEEDS_APPROVER_MESSAGE);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.after_changed(approver_change_of(&created));
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let writes_users = update_by.data.contains_key("approverUsers");
        let writes_teams = update_by.data.contains_key("approverTeams");
        if !writes_users && !writes_teams {
            return Ok(OnUpdate::new(update_by));
        }
        let mut select = columns(&["_id"]);
        select.insert("approverUsers".to_string(), json!({ "_id": true }));
        select.insert("approverTeams".to_string(), json!({ "_id": true }));
        let steps = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for step in &steps {
            let users = if writes_users {
                count_relation_items(update_by.data.get("approverUsers"))
            } else {
                count_relation_items(step.get("approverUsers"))
            };
            let teams = if writes_teams {
                count_relation_items(update_by.data.get("approverTeams"))
            } else {
                count_relation_items(step.get("approverTeams"))
            };
            if users == 0 && teams == 0 {
                return refuse(APPROVAL_STEP_NEEDS_APPROVER_MESSAGE);
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if !updated_ids.is_empty() {
            if let Some(asks) = asks(&self.teller) {
                asks.after_steps_updated(updated_ids);
            }
        }
        Ok(())
    }

    /// Another order is another step to wait for.
    async fn on_move_in_list_success(
        &self,
        _ctx: HookContext<'_>,
        row: &PgRow,
        _changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        if let (Some(asks), Ok(step_id)) = (asks(&self.teller), Uuid::parse_str(&id_of(row, "_id")))
        {
            asks.after_steps_updated(&[step_id]);
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&["_id", "projectId", "eventType"]);
        let deleting = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let mut checked: HashSet<String> = HashSet::new();
        for step in &deleting {
            let project_id = id_of(step, "projectId");
            let event_type = step.get("eventType").and_then(Value::as_str).unwrap_or("");
            let Some(kind) = notes_of_event_type(event_type) else {
                continue;
            };
            if project_id.is_empty() {
                continue;
            }
            let key = format!("{}:{event_type}", project_id.to_ascii_lowercase());
            if !checked.insert(key) {
                continue;
            }
            if !is_approval_required(ctx.service, kind, &project_id).await? {
                continue;
            }

            let deleting_ids: HashSet<String> = deleting
                .iter()
                .filter(|other| {
                    id_of(other, "projectId").eq_ignore_ascii_case(&project_id)
                        && other.get("eventType").and_then(Value::as_str) == Some(event_type)
                })
                .map(|other| id_of(other, "_id").to_ascii_lowercase())
                .collect();

            let all_steps = find_rows(
                ctx,
                "PublicNoteApprovalStep",
                object([
                    ("projectId", json!(&project_id)),
                    ("eventType", json!(event_type)),
                ]),
                columns(&["_id"]),
                None,
                super::LIMIT_PER_PROJECT,
            )
            .await?;

            let remaining = all_steps
                .iter()
                .filter(|existing| {
                    !deleting_ids.contains(&id_of(existing, "_id").to_ascii_lowercase())
                })
                .count();

            if remaining == 0 {
                return refuse(LAST_APPROVAL_STEP_WHILE_ON_MESSAGE);
            }
        }
        let deleted = DeletedSteps(deleting.iter().filter_map(approver_change_of).collect());
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(deleted),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(DeletedSteps(changes)) = on_delete.carry_forward.take() {
            if !deleted_ids.is_empty() {
                self.after_changed(changes);
            }
        }
        Ok(())
    }
}

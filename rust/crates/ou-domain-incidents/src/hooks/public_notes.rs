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
//! - Posts `PublicNote` or `PublicNoteApproval` activity feed entries on create.
//! - Refuses creating/updating a `PublicNoteApprovalStep` without at least one approver user or
//!   team, and refuses deleting the last step of an enabled approval policy.
//! - Has the people a note waits for asked, once it is written or the steps change, and the chat
//!   messages that asked about it say what became of it ([`crate::public_note_approvals`]).

use super::feeds::extract_relation_ids;
use super::{
    columns, find_rows, id_of, is_set, now_text, object, project_of, refuse, IncidentsHookDeps,
};
use crate::policy_runs::schedule_roster::ScheduleChangeTellerRelay;
use crate::public_note_approvals::{
    ApprovalEventType, ApproverChange, CopiesOfDeleted, Deleting, PublicNoteAsks,
};
use async_trait::async_trait;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, MovedRow, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::YELLOW_500;
use ou_model_hooks::note_entries::NoteTable;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_notifications::public_note_approval::PublicNoteKind;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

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

/// What asks the people who approve public notes, once the server handed it over. Without it
/// nobody is asked, and nobody is written down as asked: whoever changes the note or its steps
/// where it is there has them asked.
fn asks(teller: &ScheduleChangeTellerRelay) -> Option<&PublicNoteAsks> {
    let asks = teller.get().map(|teller| teller.public_note_asks());
    if asks.is_none() {
        tracing::warn!("Public note approval: nothing here tells people, so nobody was asked to approve a public note");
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
    approval_switch_column: &'static str,
    record_type: WorkspaceEventType,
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
        approval_switch_column: "requireApprovalForIncidentPublicNotes",
        record_type: WorkspaceEventType::Incident,
    },
    PublicNoteSpec {
        kind: PublicNoteKind::IncidentEpisode,
        table: "IncidentEpisodePublicNote",
        parent_table: "IncidentEpisode",
        parent_column: "incidentEpisodeId",
        parent_relation: "incidentEpisode",
        parent_notify_column: "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated",
        private_refusal: Some(PRIVATE_EPISODE_PUBLIC_NOTE_MESSAGE),
        approval_switch_column: "requireApprovalForIncidentPublicNotes",
        record_type: WorkspaceEventType::IncidentEpisode,
    },
    PublicNoteSpec {
        kind: PublicNoteKind::ScheduledMaintenance,
        table: "ScheduledMaintenancePublicNote",
        parent_table: "ScheduledMaintenance",
        parent_column: "scheduledMaintenanceId",
        parent_relation: "scheduledMaintenance",
        parent_notify_column: "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
        private_refusal: None,
        approval_switch_column: "requireApprovalForScheduledMaintenancePublicNotes",
        record_type: WorkspaceEventType::ScheduledMaintenance,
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
    submitted_by_user_id: Option<String>,
    skip_subscribers: bool,
}

fn approval_column_written_by_oneuptime_message(column: &str) -> String {
    format!("{column} is set by OneUptime as a public note is approved, and cannot be written.")
}

async fn is_approval_required(
    ctx: HookContext<'_>,
    project_id: &str,
    switch_column: &str,
) -> Result<bool, DbError> {
    if project_id.is_empty() {
        return Ok(false);
    }
    let rows = find_rows(
        ctx,
        "Project",
        object([("_id", json!(project_id))]),
        columns(&["_id", switch_column]),
        None,
        1,
    )
    .await?;
    Ok(rows.first().and_then(|row| row.get(switch_column)) == Some(&Value::Bool(true)))
}

fn build_approval_round(
    now_iso: &str,
    submitted_by_user_id: Option<&str>,
    is_edit: bool,
    keep_posted_at: bool,
    notify_subscribers_of_edit: bool,
    before: Option<Value>,
) -> Value {
    let mut round = Map::new();
    round.insert("submittedAt".to_string(), json!(now_iso));
    if let Some(uid) = submitted_by_user_id.filter(|s| !s.is_empty()) {
        round.insert("submittedByUserId".to_string(), json!(uid));
    }
    round.insert("isEdit".to_string(), json!(is_edit));
    round.insert("keepPostedAt".to_string(), json!(keep_posted_at));
    if notify_subscribers_of_edit {
        round.insert("notifySubscribersOfEdit".to_string(), json!(true));
    }
    round.insert("approvals".to_string(), json!([]));
    if let Some(prev) = before {
        round.insert("before".to_string(), prev);
    }
    Value::Object(round)
}

fn note_has_waiting_or_rejected_edit(row: &PgRow) -> bool {
    let is_published = row.get("isPublished") != Some(&Value::Bool(false));
    let has_pending = row.get("pendingNote").and_then(Value::as_str).is_some();
    let status = row.get("approvalStatus").and_then(Value::as_str);
    is_published && has_pending && matches!(status, Some("WaitingForApproval" | "Rejected"))
}

fn build_dropped_edit_columns(round: Option<&Value>) -> Map<String, Value> {
    let before = round
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("before"))
        .and_then(Value::as_object);
    let prev_status = before
        .and_then(|b| b.get("status"))
        .cloned()
        .unwrap_or(Value::Null);
    let prev_round = before
        .and_then(|b| b.get("round"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut cols = Map::new();
    cols.insert("pendingNote".to_string(), Value::Null);
    cols.insert("approvalStatus".to_string(), prev_status);
    cols.insert("approval".to_string(), prev_round);
    cols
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
        let is_required =
            is_approval_required(ctx, &project_id, self.spec.approval_switch_column).await?;

        let carry = PublicNoteCreateCarry {
            is_required,
            keep_posted_at,
            submitted_by_user_id: create_by.props.user_id.clone(),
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
        if is_oneuptime && data.contains_key("isPublished") {
            return Ok(());
        }

        if carry.is_required {
            let now_iso = now_text();
            data.insert("isPublished".to_string(), json!(false));
            data.insert("approvalStatus".to_string(), json!("WaitingForApproval"));
            data.insert(
                "approval".to_string(),
                build_approval_round(
                    &now_iso,
                    carry.submitted_by_user_id.as_deref(),
                    false,
                    carry.keep_posted_at,
                    false,
                    None,
                ),
            );
            data.insert("pendingNote".to_string(), Value::Null);
        } else {
            data.insert("isPublished".to_string(), json!(true));
            data.insert("approvalStatus".to_string(), Value::Null);
            data.insert("approval".to_string(), Value::Null);
            data.insert("pendingNote".to_string(), Value::Null);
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
        if let (Some(asks), Ok(note_id)) =
            (asks(&self.teller), Uuid::parse_str(&id_of(&created, "_id")))
        {
            asks.after_notes_written(self.spec.kind, &[note_id]);
        }
        // Its channels hear of it once it is published.
        let record = WorkspaceRecord::new(
            id_of(&created, "projectId"),
            self.spec.record_type,
            id_of(&created, self.spec.parent_column),
        );
        let name = self.feeds.name(ctx.service, &record).await?.markdown();
        let note = FeedMarkdown::as_markdown(
            created
                .get("note")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default(),
        );
        let said = FeedMarkdown::template(
            &[
                "📝 sent a **public note** on ",
                " for approval. It is published once it is approved.\n\n",
                "",
            ],
            &[MarkdownArg::Markdown(&name), MarkdownArg::Markdown(&note)],
        );
        let entry = RecordEntry::new("PublicNoteApproval", said.into_string())
            .color(YELLOW_500)
            .made_by(
                created.get("createdByUserId").and_then(Value::as_str),
                props,
            );
        self.feeds.write(ctx.service, &record, entry).await;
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

        let any_unpublished = notes
            .iter()
            .any(|row| row.get("isPublished") == Some(&Value::Bool(false)));
        let any_waiting_edit = notes.iter().any(note_has_waiting_or_rejected_edit);
        let mut any_required = false;
        let mut checked_projects: HashSet<String> = HashSet::new();
        for row in &notes {
            let pid = id_of(row, "projectId");
            if !pid.is_empty()
                && checked_projects.insert(pid.to_ascii_lowercase())
                && is_approval_required(ctx, &pid, self.spec.approval_switch_column).await?
            {
                any_required = true;
                break;
            }
        }

        let is_governed = any_unpublished || any_waiting_edit || any_required;
        if !is_governed {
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

        let is_published = note.get("isPublished") != Some(&Value::Bool(false));
        let now_iso = now_text();
        let editor_user_id = update_by.props.user_id.as_deref();

        // Helper to enforce optimistic CAS on version (`holdToVersionRead`).
        let hold_version = |query: &mut Map<String, Value>| -> Result<(), DbError> {
            let Some(version) = note.get("version").and_then(Value::as_i64) else {
                return refuse(NOTE_CHANGED_MEANWHILE_MESSAGE);
            };
            query.insert("version".to_string(), json!(version));
            Ok(())
        };

        // Case A: Unpublished note — edits apply directly and restart approval from step 1.
        if !is_published {
            if is_text_changed || is_files_changed {
                let keep_posted_at = note
                    .get("approval")
                    .and_then(Value::as_object)
                    .and_then(|obj| obj.get("keepPostedAt"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                hold_version(&mut update_by.query)?;
                let mut cols = Map::new();
                cols.insert("approvalStatus".to_string(), json!("WaitingForApproval"));
                cols.insert(
                    "approval".to_string(),
                    build_approval_round(
                        &now_iso,
                        editor_user_id,
                        false,
                        keep_posted_at,
                        false,
                        None,
                    ),
                );
                update_by
                    .misc_data_props
                    .insert(PENDING_APPROVAL_UPDATE_KEY.to_string(), Value::Object(cols));
            }
            return Ok(OnUpdate::new(update_by));
        }

        // Case B: Published note, approval switched off — apply edit and clear any stale pending edit.
        let pid = id_of(note, "projectId");
        let required = is_approval_required(ctx, &pid, self.spec.approval_switch_column).await?;
        if !required {
            if note_has_waiting_or_rejected_edit(note) {
                let cols = build_dropped_edit_columns(note.get("approval"));
                update_by
                    .misc_data_props
                    .insert(PENDING_APPROVAL_UPDATE_KEY.to_string(), Value::Object(cols));
            }
            return Ok(OnUpdate::new(update_by));
        }

        // Case C: Published note, approval ON — files cannot change.
        if is_files_changed {
            return refuse(ATTACHMENTS_OF_PUBLISHED_NOTE_MESSAGE);
        }
        if !writes_text {
            return Ok(OnUpdate::new(update_by));
        }

        // Editing back to the currently published text drops any waiting edit.
        if !is_text_changed {
            if note_has_waiting_or_rejected_edit(note) {
                hold_version(&mut update_by.query)?;
                let cols = build_dropped_edit_columns(note.get("approval"));
                update_by
                    .misc_data_props
                    .insert(PENDING_APPROVAL_UPDATE_KEY.to_string(), Value::Object(cols));
            }
            return Ok(OnUpdate::new(update_by));
        }

        // Hold the edited text in `pendingNote`, leaving published `note` intact on status pages!
        // Keep `"note"` in `update_by.data` until `on_update_permitted` so RBAC still enforces
        // column-level update permission on `"note"`, then swap `"note"` -> `"pendingNote"` there.
        let pending_note = update_by
            .data
            .get("note")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_default();

        let before = if note_has_waiting_or_rejected_edit(note) {
            note.get("approval")
                .and_then(Value::as_object)
                .and_then(|obj| obj.get("before"))
                .cloned()
                .unwrap_or_else(|| json!({ "status": Value::Null, "round": Value::Null }))
        } else {
            json!({
                "status": note.get("approvalStatus").cloned().unwrap_or(Value::Null),
                "round": note.get("approval").cloned().unwrap_or(Value::Null),
            })
        };

        let notify_of_edit =
            update_by.misc_data_props.get("notifySubscribersOnUpdate") == Some(&Value::Bool(true));

        hold_version(&mut update_by.query)?;
        let mut cols = Map::new();
        cols.insert("pendingNote".to_string(), json!(pending_note));
        cols.insert("approvalStatus".to_string(), json!("WaitingForApproval"));
        cols.insert(
            "approval".to_string(),
            build_approval_round(
                &now_iso,
                editor_user_id,
                true,
                false,
                notify_of_edit,
                Some(before),
            ),
        );
        update_by.misc_data_props.insert(
            PENDING_APPROVAL_UPDATE_KEY.to_string(),
            json!({
                "removeNote": true,
                "columns": Value::Object(cols),
            }),
        );
        Ok(OnUpdate::new(update_by))
    }

    /// An edit that was held for approval wrote no note: its text waits beside the published one.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let update_by = &on_update.update_by;
        // Sent for approval again, dropped, decided or published: whom it waits for changed, or
        // what they were asked is no longer so.
        let is_approval_written = update_by.data.contains_key("note")
            || APPROVAL_COLUMNS
                .iter()
                .any(|column| update_by.data.contains_key(*column));
        if is_approval_written && !updated_ids.is_empty() {
            if let Some(asks) = asks(&self.teller) {
                asks.after_notes_written(self.spec.kind, updated_ids);
            }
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
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(Value::Object(pending)) = update_by
            .misc_data_props
            .remove(PENDING_APPROVAL_UPDATE_KEY)
        {
            if pending.get("removeNote") == Some(&Value::Bool(true)) {
                update_by.data.remove("note");
            }
            if let Some(Value::Object(cols)) = pending.get("columns") {
                for (k, v) in cols {
                    update_by.data.insert(k.clone(), v.clone());
                }
            } else {
                for (k, v) in pending {
                    if k != "removeNote" {
                        update_by.data.insert(k, v);
                    }
                }
            }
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

fn approval_switch_for_event_type(event_type: &str) -> Option<&'static str> {
    match event_type {
        "Incident" => Some("requireApprovalForIncidentPublicNotes"),
        "ScheduledMaintenance" => Some("requireApprovalForScheduledMaintenancePublicNotes"),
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
        if approval_switch_for_event_type(event_type).is_none() {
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
            let Some(switch_col) = approval_switch_for_event_type(event_type) else {
                continue;
            };
            if project_id.is_empty() {
                continue;
            }
            let key = format!("{}:{event_type}", project_id.to_ascii_lowercase());
            if !checked.insert(key) {
                continue;
            }
            if !is_approval_required(ctx, &project_id, switch_col).await? {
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

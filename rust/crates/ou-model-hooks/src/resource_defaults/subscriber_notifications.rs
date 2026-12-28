//! Status-page subscriber notification transition hooks.

use super::*;
use ou_db_pg::unwrap_typed_wire_scalar;

/// Tables registered by [`register_subscriber_notification_hooks`].
pub const SUBSCRIBER_NOTIFICATION_HOOK_TABLES: [&str; 8] = [
    "Incident",
    "IncidentStateTimeline",
    "IncidentEpisodeStateTimeline",
    "IncidentEpisode",
    "StatusPageAnnouncement",
    "IncidentPublicNote",
    "IncidentEpisodePublicNote",
    "ScheduledMaintenancePublicNote",
];

/// Registers status-page subscriber notification transition hooks via `register_additional`
/// so they compose cleanly alongside table owners in `ou-domain-incidents` (`#14446`).
pub fn register_subscriber_notification_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register_additional("Incident", Arc::new(IncidentSubscriberNotificationHooks))?;
    for &(table, status_col) in SUBSCRIBER_RESEND_GUARD_SPECS {
        registry.register_additional(
            table,
            Arc::new(SubscriberNotificationResendGuardHooks {
                status_column: status_col,
            }),
        )?;
    }
    for spec in SUBSCRIBER_UPDATE_NOTIFICATION_SPECS {
        registry.register_additional(
            spec.table,
            Arc::new(SubscriberUpdateNotificationHooks { spec }),
        )?;
    }
    Ok(())
}

const SUBSCRIBER_RESEND_GUARD_SPECS: &[(&str, &str)] = &[
    ("IncidentStateTimeline", "subscriberNotificationStatus"),
    (
        "IncidentEpisodeStateTimeline",
        "subscriberNotificationStatus",
    ),
    (
        "IncidentEpisode",
        "subscriberNotificationStatusOnEpisodeCreated",
    ),
];

/// Misc data key asking an `Incident` update that publishes a hidden incident to queue its
/// creation notification (`IncidentCreatedRenotify.miscDataKey`).
pub const INCIDENT_RENOTIFY_ON_PUBLISH_KEY: &str = "notifySubscribersOfIncidentCreatedOnPublish";

/// Misc data key asking an `Incident` update to resend its creation notification to every
/// status page, clearing `statusPagesNotifiedOnCreation` (`IncidentCreatedResend.miscDataKey`).
pub const INCIDENT_RESEND_TO_ALL_PAGES_KEY: &str = "resendIncidentCreatedToAllStatusPages";

/// Misc data key asking an announcement or public-note update to notify status page
/// subscribers (`SubscriberUpdateNotification.miscDataKey`).
pub const SUBSCRIBER_UPDATE_NOTIFY_KEY: &str = "notifySubscribersOfUpdate";

/// Alternative flag name accepted on announcement / public-note updates for notifying
/// subscribers about an edit (`shouldSendSubscriberNotification`).
pub const SHOULD_SEND_SUBSCRIBER_NOTIFICATION_KEY: &str = "shouldSendSubscriberNotification";

/// Postmortem queued status message (`IncidentPostmortemPublication.queuedMessage`).
pub const POSTMORTEM_QUEUED_MESSAGE: &str =
    "Postmortem published. Subscribers will be notified shortly.";

/// Postmortem queued message when a hidden incident is shown (`IncidentPostmortemPublication.shownQueuedMessage`).
pub const POSTMORTEM_SHOWN_QUEUED_MESSAGE: &str =
    "Incident made visible on status pages. Subscribers will be sent its postmortem shortly.";

/// Worker skip reason for a postmortem that is not switched on
/// (`IncidentPostmortemPublication.notShownMessage`).
pub const POSTMORTEM_NOT_SHOWN_MESSAGE: &str =
    "Incident is not set to show postmortem on status page. Skipping notifications to subscribers.";

/// Worker skip reason for a postmortem that is switched on and says nothing
/// (`IncidentPostmortemPublication.noNoteMessage`).
pub const POSTMORTEM_NO_NOTE_MESSAGE: &str =
    "The postmortem has no note, so the status page does not show it. Skipping notifications to subscribers.";

/// Worker skip reason for a postmortem published while its incident was hidden
/// (`IncidentPostmortemPublication.hiddenIncidentMessage`).
pub const POSTMORTEM_HIDDEN_INCIDENT_MESSAGE: &str =
    "Incident is hidden from status pages. Subscribers will be sent the postmortem when the incident is made visible on status pages.";

/// Worker skip reason for a new incident that is hidden: its page finds the words of its badge by
/// this sentence (`IncidentCreatedRenotify.hiddenFromStatusPagesMessage`).
pub const INCIDENT_HIDDEN_FROM_STATUS_PAGES_MESSAGE: &str =
    "Incident is not visible on status pages. Skipping notifications to subscribers.";

/// Queued message for hidden->shown creation renotify (`IncidentCreatedRenotify.queuedMessage`).
pub const INCIDENT_RENOTIFY_QUEUED_MESSAGE: &str =
    "Incident published on status pages. Subscribers will be notified that this incident was created.";

/// Queued message for "Resend to all pages" (`IncidentCreatedResend.queuedMessage`).
pub const INCIDENT_RESEND_ALL_QUEUED_MESSAGE: &str =
    "Queued to be sent again to every status page this incident reaches, including the pages that were already sent it.";

/// Refusal when requesting resend/renotify while notification is queued or being sent
/// (`IncidentCreatedResend.inFlightRefusalMessage`).
pub const INCIDENT_CREATED_IN_FLIGHT_MESSAGE: &str =
    "The notification that this incident was created is queued or being sent right now. Wait until it has finished, then send it again.";

/// Refusal when requesting "Resend to all pages" for a skipped incident-created notification
/// (`IncidentCreatedResend.skippedRefusalMessage`).
pub const INCIDENT_CREATED_SKIPPED_REFUSAL_MESSAGE: &str =
    "Subscribers were never sent the notification that this incident was created (it was skipped), so there is nothing to send again.";

/// Refusal when "Resend to all pages" also sets `subscriberNotificationStatusOnIncidentCreated`
/// to anything but `Pending` (`IncidentCreatedResend.conflictingStatusMessage`).
pub const INCIDENT_CREATED_CONFLICTING_STATUS_MESSAGE: &str =
    "A request to send the incident-created notification to every status page again cannot also set its status. Leave the status out.";

/// Refusal when somebody who may not edit incidents asks for "Resend to all pages"
/// (`IncidentCreatedResend.noPermissionMessage`).
pub const INCIDENT_CREATED_NO_PERMISSION_MESSAGE: &str =
    "You do not have permission to send the incident-created notification again. It needs the permission to edit incidents.";

/// Refusal when resending a notification currently being sent (`SubscriberNotificationResend.beingSentMessage`).
pub const SUBSCRIBER_NOTIFICATION_BEING_SENT_MESSAGE: &str =
    "This notification is being sent right now. Wait until it has finished, then send it again.";

/// Refusal when saving an edit with "Notify subscribers about this update" while an update
/// notification is already in progress (`SubscriberNotificationResend.updateBeingSentMessage`).
pub const PUBLIC_NOTE_UPDATE_BEING_SENT_MESSAGE: &str =
    "This note's update notification is being sent right now. Wait until it has finished, then save your edit with Notify subscribers about this update ticked again - or save it without notifying subscribers.";

/// Refusal when saving an announcement edit with "Notify subscribers about this update" while
/// its update notification is already in progress.
pub const ANNOUNCEMENT_UPDATE_BEING_SENT_MESSAGE: &str =
    "This announcement's update notification is being sent right now. Wait until it has finished, then save your edit with Notify subscribers about this update ticked again - or save it without notifying subscribers.";

/// Refusal when resending a public note that was posted with notifications disabled
/// (`SubscriberNotificationResend.notePostedWithoutNotifyingMessage`).
pub const PUBLIC_NOTE_POSTED_WITHOUT_NOTIFYING_MESSAGE: &str =
    "This note was posted without notifying subscribers, so there is nothing to resend. Post a new note with Notify Status Page Subscribers ticked to tell them.";

/// Refusal when resending an unpublished public note (`SubscriberNotificationResend.notPublishedMessage`).
pub const PUBLIC_NOTE_NOT_PUBLISHED_MESSAGE: &str =
    "Subscribers are told about this public note once it is published. It is waiting for approval.";

/// Refusal when somebody who may not post a public note asks to send one's notification again
/// (`SubscriberNotificationResend.noPermissionToResendNoteMessage`).
pub const NO_PERMISSION_TO_RESEND_NOTE_MESSAGE: &str =
    "You do not have permission to send this note's notification again. Sending it again needs the permission to post public notes that notify subscribers, as well as the permission to edit public notes.";

/// Refusal when somebody who may not post a public note asks to tell subscribers about an edit
/// of one (`SubscriberNotificationResend.noPermissionToNotifyAboutEditMessage`).
pub const NO_PERMISSION_TO_NOTIFY_ABOUT_EDIT_MESSAGE: &str =
    "You do not have permission to notify subscribers about this edit. Notifying them needs the permission to post public notes that notify subscribers, as well as the permission to edit public notes. Save the edit without notifying subscribers, or ask someone who can post notifying notes.";

/// Queued message for announcement / public note edit notifications
/// (`SubscriberUpdateNotification.queuedMessage`).
pub const SUBSCRIBER_UPDATE_QUEUED_MESSAGE: &str =
    "Subscribers will be notified about this update shortly.";

pub(super) const INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY: &str =
    "__ou_incident_subscriber_notification_update";
pub(super) const SUBSCRIBER_UPDATE_CARRY_KEY: &str = "__ou_subscriber_update_notification_cols";

pub(super) fn is_strict_yes(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
        || matches!(value, Some(Value::String(s)) if s == "true")
}

/// Whether a write puts a notification back in the queue: its status column is written
/// `Pending`, bare or as a typed text, which is stored the same.
pub(super) fn queues_notification(data: &Map<String, Value>, status_column: &str) -> bool {
    data.get(status_column)
        .and_then(|written| unwrap_typed_wire_scalar(written).ok())
        .is_some_and(|written| written == "Pending")
}

pub(super) fn is_notification_in_progress(status: Option<&str>) -> bool {
    matches!(status, Some("InProgress" | "In Progress"))
}

pub(super) fn is_notification_on_its_way(status: Option<&str>) -> bool {
    matches!(status, Some("Pending" | "InProgress" | "In Progress"))
}

pub(super) fn normalize_postmortem_note(val: Option<&Value>) -> String {
    let Some(Value::String(raw)) = val else {
        return String::new();
    };
    raw.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string()
}

pub(super) fn is_postmortem_published(show: bool, note: Option<&Value>) -> bool {
    show && !normalize_postmortem_note(note).is_empty()
}

pub(super) fn is_incident_shown(is_visible: bool, is_private: bool) -> bool {
    is_visible && !is_private
}

pub(super) fn read_recorded_status_page_ids(val: Option<&Value>) -> Option<Vec<String>> {
    let Value::Array(items) = val? else {
        return None;
    };
    Some(
        items
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.trim().to_ascii_lowercase()))
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

#[derive(Debug)]
pub(super) struct PostmortemRecheckCarry {
    pub(super) recheck_if_skipped_meanwhile: Vec<String>,
    pub(super) recheck_if_skipped_as_hidden: Vec<String>,
}

/// `Incident` subscriber notification hooks (`#14446`):
/// - Detects postmortem publication transition (`showPostmortemOnStatusPage` + non-empty
///   `postmortemNote`) and hidden->shown incident visibility transitions for waiting postmortems,
///   setting `subscriberNotificationStatusOnPostmortemPublished = 'Pending'`.
/// - Handles `miscDataProps.notifySubscribersOfIncidentCreatedOnPublish` on hidden->shown publish.
/// - Handles `miscDataProps.resendIncidentCreatedToAllStatusPages` ("Resend to all pages"), beside
///   which the Dashboard sends the status `Pending`, and direct API resend
///   (`subscriberNotificationStatusOnIncidentCreated = 'Pending'`), clearing
///   `statusPagesNotifiedOnCreation = []` where required and refusing while `'InProgress'`.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncidentSubscriberNotificationHooks;

#[async_trait]
impl ModelHooks for IncidentSubscriberNotificationHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook names the columns it writes a stage later: never the request.
        update_by
            .misc_data_props
            .remove(INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY);
        let wants_renotify_on_publish = is_strict_yes(
            update_by
                .misc_data_props
                .get(INCIDENT_RENOTIFY_ON_PUBLISH_KEY),
        );
        let wants_resend_all = is_strict_yes(
            update_by
                .misc_data_props
                .get(INCIDENT_RESEND_TO_ALL_PAGES_KEY),
        );
        let writes_postmortem = update_by.data.contains_key("showPostmortemOnStatusPage")
            || update_by.data.contains_key("postmortemNote");
        let may_show_incident = if let Some(vis) = update_by.data.get("isVisibleOnStatusPage") {
            stored_bool_value(Some(vis)) == Some(true)
        } else if let Some(priv_val) = update_by.data.get("isPrivate") {
            stored_bool_value(Some(priv_val)) != Some(true)
        } else {
            false
        };
        let direct_created_resend = !update_by.props.is_root
            && queues_notification(
                &update_by.data,
                "subscriberNotificationStatusOnIncidentCreated",
            );
        let direct_postmortem_resend = !update_by.props.is_root
            && queues_notification(
                &update_by.data,
                "subscriberNotificationStatusOnPostmortemPublished",
            );

        if wants_resend_all {
            // `Pending` beside the wish asks for the same, any other status for something else.
            let created_status = "subscriberNotificationStatusOnIncidentCreated";
            if update_by.data.contains_key(created_status)
                && !queues_notification(&update_by.data, created_status)
            {
                return Err(DbError::BadData(
                    INCIDENT_CREATED_CONFLICTING_STATUS_MESSAGE.to_string(),
                ));
            }
            let resent = Map::from_iter([
                (created_status.to_string(), json!("Pending")),
                (
                    "subscriberNotificationStatusMessage".to_string(),
                    json!(INCIDENT_RESEND_ALL_QUEUED_MESSAGE),
                ),
                ("statusPagesNotifiedOnCreation".to_string(), json!([])),
            ]);
            let refusal = INCIDENT_CREATED_NO_PERMISSION_MESSAGE;
            check_caller_may_write(ctx, &update_by, &resent, refusal)?;
        }

        if !writes_postmortem
            && !may_show_incident
            && !wants_renotify_on_publish
            && !wants_resend_all
            && !direct_created_resend
            && !direct_postmortem_resend
        {
            return Ok(OnUpdate::new(update_by));
        }

        let mut select = Map::new();
        for col in [
            "_id",
            "showPostmortemOnStatusPage",
            "postmortemNote",
            "isVisibleOnStatusPage",
            "isPrivate",
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
            "subscriberNotificationStatusOnIncidentCreated",
            "subscriberNotificationStatusOnPostmortemPublished",
            "subscriberNotificationStatusMessageOnPostmortemPublished",
            "statusPagesNotifiedOnCreation",
        ] {
            select.insert(col.to_string(), Value::Bool(true));
        }

        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        if matched.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }

        let mut server_cols = Map::new();
        let mut recheck_meanwhile: Vec<String> = Vec::new();
        let mut recheck_hidden: Vec<String> = Vec::new();

        // 1 & 2. Incident-created & postmortem resend / hidden->shown renotify.
        if direct_postmortem_resend {
            for row in &matched {
                let stored_pm_status = row
                    .get("subscriberNotificationStatusOnPostmortemPublished")
                    .and_then(Value::as_str);
                if is_notification_in_progress(stored_pm_status) {
                    return Err(DbError::BadData(
                        SUBSCRIBER_NOTIFICATION_BEING_SENT_MESSAGE.to_string(),
                    ));
                }
            }
        }
        apply_incident_created_resend_and_renotify(
            &matched,
            &update_by.data,
            wants_resend_all,
            direct_created_resend,
            wants_renotify_on_publish,
            &mut server_cols,
        )?;

        // 3. Postmortem publication transition (`IncidentPostmortemPublication`)
        if writes_postmortem || may_show_incident {
            apply_postmortem_publication_transition(
                &matched,
                &update_by.data,
                &mut server_cols,
                &mut recheck_meanwhile,
                &mut recheck_hidden,
            );
        }

        if !server_cols.is_empty() {
            update_by.misc_data_props.insert(
                INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY.to_string(),
                Value::Object(server_cols),
            );
        }

        if !recheck_meanwhile.is_empty() || !recheck_hidden.is_empty() {
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(PostmortemRecheckCarry {
                    recheck_if_skipped_meanwhile: recheck_meanwhile,
                    recheck_if_skipped_as_hidden: recheck_hidden,
                }),
            ));
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(Value::Object(cols)) = update_by
            .misc_data_props
            .remove(INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY)
        {
            for (k, v) in cols {
                update_by.data.insert(k, v);
            }
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<PostmortemRecheckCarry>() else {
            return Ok(());
        };
        let no_hooks = InteractionProps::root_no_hooks();

        for id in carry.recheck_if_skipped_meanwhile {
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(id));
            q.insert(
                "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                Value::String("Skipped".to_string()),
            );
            let mut d = Map::new();
            d.insert(
                "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                Value::String("Pending".to_string()),
            );
            d.insert(
                "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
                Value::String(POSTMORTEM_QUEUED_MESSAGE.to_string()),
            );
            let _ = ctx
                .service
                .update_by(ctx.table, UpdateBy::new(q, d, no_hooks.clone()))
                .await;
        }

        for id in carry.recheck_if_skipped_as_hidden {
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(id));
            q.insert(
                "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                Value::String("Skipped".to_string()),
            );
            q.insert(
                "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
                Value::String(POSTMORTEM_HIDDEN_INCIDENT_MESSAGE.to_string()),
            );
            let mut d = Map::new();
            d.insert(
                "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                Value::String("Pending".to_string()),
            );
            d.insert(
                "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
                Value::String(POSTMORTEM_SHOWN_QUEUED_MESSAGE.to_string()),
            );
            let _ = ctx
                .service
                .update_by(ctx.table, UpdateBy::new(q, d, no_hooks.clone()))
                .await;
        }

        Ok(())
    }
}

/// Refuses non-root updates that queue a subscriber notification (`Pending`) while the
/// notification is currently `InProgress` (`SubscriberNotificationResendAccess.assertNotQueuedWhileBeingSent`).
#[derive(Debug, Clone, Copy)]
pub struct SubscriberNotificationResendGuardHooks {
    status_column: &'static str,
}

#[async_trait]
impl ModelHooks for SubscriberNotificationResendGuardHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root || !queues_notification(&update_by.data, self.status_column) {
            return Ok(OnUpdate::new(update_by));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert(self.status_column.to_string(), Value::Bool(true));
        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for row in &matched {
            let current = row.get(self.status_column).and_then(Value::as_str);
            if is_notification_in_progress(current) {
                return Err(DbError::BadData(
                    SUBSCRIBER_NOTIFICATION_BEING_SENT_MESSAGE.to_string(),
                ));
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SubscriberUpdateNotificationSpec {
    pub(super) table: &'static str,
    pub(super) update_status_col: &'static str,
    pub(super) update_message_col: &'static str,
    pub(super) is_public_note: bool,
}

pub(super) const SUBSCRIBER_UPDATE_NOTIFICATION_SPECS: [SubscriberUpdateNotificationSpec; 4] = [
    SubscriberUpdateNotificationSpec {
        table: "StatusPageAnnouncement",
        update_status_col: "subscriberNotificationStatusOnAnnouncementUpdated",
        update_message_col: "subscriberNotificationStatusMessageOnAnnouncementUpdated",
        is_public_note: false,
    },
    SubscriberUpdateNotificationSpec {
        table: "IncidentPublicNote",
        update_status_col: "subscriberNotificationStatusOnNoteUpdated",
        update_message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        is_public_note: true,
    },
    SubscriberUpdateNotificationSpec {
        table: "IncidentEpisodePublicNote",
        update_status_col: "subscriberNotificationStatusOnNoteUpdated",
        update_message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        is_public_note: true,
    },
    SubscriberUpdateNotificationSpec {
        table: "ScheduledMaintenancePublicNote",
        update_status_col: "subscriberNotificationStatusOnNoteUpdated",
        update_message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        is_public_note: true,
    },
];

/// Why the subscribers of a new announcement are not told of it.
const ANNOUNCEMENT_TELLS_NOBODY_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this announcement.";

/// Hooks for `StatusPageAnnouncement`, `IncidentPublicNote`,
/// `IncidentEpisodePublicNote`, and `ScheduledMaintenancePublicNote` (`#14446`):
/// - A new announcement that is to tell nobody says so from the start (`#20514`); a note's own
///   hooks do that for the note.
/// - Reads `"tell subscribers about this update"` (`miscDataProps.notifySubscribersOfUpdate`
///   or `shouldSendSubscriberNotification`) and queues `subscriberNotificationStatusOnAnnouncementUpdated`
///   / `subscriberNotificationStatusOnNoteUpdated = 'Pending'` (refusing while `'InProgress'`).
/// - Refuses invalid public-note creation notification resends (`SubscriberNotificationResend`).
/// - Refuses both for a public note to somebody who may not post one
///   (`SubscriberNotificationResendAccess`).
#[derive(Debug, Clone, Copy)]
pub struct SubscriberUpdateNotificationHooks {
    pub(super) spec: SubscriberUpdateNotificationSpec,
}

/// Refuses with `refusal` an update that asks for more than it writes itself, unless the caller
/// may write `columns` too.
///
/// Asked before any record is read, so that a refusal says nothing about the record. An expired
/// session or an unpaid plan keeps its own words.
fn check_caller_may_write(
    ctx: HookContext<'_>,
    update_by: &UpdateBy,
    columns: &Map<String, Value>,
    refusal: &str,
) -> Result<(), DbError> {
    let props = &update_by.props;
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    ctx.service
        .rbac()
        .check_update_permission(ctx.table, &update_by.query, columns, props)
        .map(|_| ())
        .map_err(|error| refused_as(refusal, error))
}

/// `error` in the words of `refusal`, when it is about a permission that is missing.
fn refused_as(refusal: &str, error: DbError) -> DbError {
    match error {
        DbError::NotAuthorized(_) | DbError::BadData(_) => {
            DbError::NotAuthorized(refusal.to_string())
        }
        other => other,
    }
}

/// Refuses with `refusal` a request to tell subscribers about a public note, unless the caller
/// may write `columns` of it and post a note that tells subscribers. An editor can change the
/// whole text first, so with the permission to edit alone this would be a way to post.
fn check_caller_may_tell_subscribers(
    ctx: HookContext<'_>,
    update_by: &UpdateBy,
    [status_column, message_column]: [&str; 2],
    refusal: &str,
) -> Result<(), DbError> {
    let props = &update_by.props;
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let queued = Map::from_iter([
        (status_column.to_string(), json!("Pending")),
        (message_column.to_string(), json!("")),
    ]);
    let note_that_tells = Map::from_iter([(
        "shouldStatusPageSubscribersBeNotifiedOnNoteCreated".to_string(),
        Value::Bool(true),
    )]);
    check_caller_may_write(ctx, update_by, &queued, refusal)?;
    ctx.service
        .rbac()
        .check_create_permission(ctx.table, &note_that_tells, props, Vec::new())
        .map(|_| ())
        .map_err(|error| refused_as(refusal, error))
}

#[async_trait]
impl ModelHooks for SubscriberUpdateNotificationHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        let tells = data.get("shouldStatusPageSubscribersBeNotified");
        if !self.spec.is_public_note && stored_bool_value(tells) == Some(false) {
            data.insert("subscriberNotificationStatus".to_string(), json!("Skipped"));
            data.insert(
                "subscriberNotificationStatusMessage".to_string(),
                json!(ANNOUNCEMENT_TELLS_NOBODY_MESSAGE),
            );
        }
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook names the columns it writes a stage later: never the request.
        update_by
            .misc_data_props
            .remove(SUBSCRIBER_UPDATE_CARRY_KEY);
        let data_flag = update_by
            .data
            .remove(SHOULD_SEND_SUBSCRIBER_NOTIFICATION_KEY);
        let notify_update_requested =
            is_strict_yes(update_by.misc_data_props.get(SUBSCRIBER_UPDATE_NOTIFY_KEY))
                || is_strict_yes(
                    update_by
                        .misc_data_props
                        .get(SHOULD_SEND_SUBSCRIBER_NOTIFICATION_KEY),
                )
                || is_strict_yes(data_flag.as_ref());

        let is_callers_note_write = self.spec.is_public_note && !update_by.props.is_root;
        let direct_note_resend = is_callers_note_write
            && queues_notification(&update_by.data, "subscriberNotificationStatusOnNoteCreated");
        let tells_about_edit = notify_update_requested
            || (is_callers_note_write
                && queues_notification(&update_by.data, self.spec.update_status_col));

        if !tells_about_edit && !direct_note_resend {
            return Ok(OnUpdate::new(update_by));
        }

        if direct_note_resend {
            check_caller_may_tell_subscribers(
                ctx,
                &update_by,
                [
                    "subscriberNotificationStatusOnNoteCreated",
                    "subscriberNotificationStatusMessage",
                ],
                NO_PERMISSION_TO_RESEND_NOTE_MESSAGE,
            )?;
        }
        if tells_about_edit && self.spec.is_public_note {
            check_caller_may_tell_subscribers(
                ctx,
                &update_by,
                [self.spec.update_status_col, self.spec.update_message_col],
                NO_PERMISSION_TO_NOTIFY_ABOUT_EDIT_MESSAGE,
            )?;
        }

        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert(self.spec.update_status_col.to_string(), Value::Bool(true));
        if self.spec.is_public_note {
            select.insert(
                "subscriberNotificationStatusOnNoteCreated".to_string(),
                Value::Bool(true),
            );
            select.insert(
                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated".to_string(),
                Value::Bool(true),
            );
            select.insert("isPublished".to_string(), Value::Bool(true));
        }

        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        if direct_note_resend {
            for row in &matched {
                if stored_bool_value(row.get("isPublished")) == Some(false) {
                    return Err(DbError::BadData(
                        PUBLIC_NOTE_NOT_PUBLISHED_MESSAGE.to_string(),
                    ));
                }
                if stored_bool_value(row.get("shouldStatusPageSubscribersBeNotifiedOnNoteCreated"))
                    == Some(false)
                {
                    return Err(DbError::BadData(
                        PUBLIC_NOTE_POSTED_WITHOUT_NOTIFYING_MESSAGE.to_string(),
                    ));
                }
                let created_status = row
                    .get("subscriberNotificationStatusOnNoteCreated")
                    .and_then(Value::as_str);
                if is_notification_in_progress(created_status) {
                    return Err(DbError::BadData(
                        SUBSCRIBER_NOTIFICATION_BEING_SENT_MESSAGE.to_string(),
                    ));
                }
            }
        }

        if tells_about_edit {
            for row in &matched {
                let current_update_status =
                    row.get(self.spec.update_status_col).and_then(Value::as_str);
                if is_notification_in_progress(current_update_status) {
                    let msg = if self.spec.is_public_note {
                        PUBLIC_NOTE_UPDATE_BEING_SENT_MESSAGE
                    } else {
                        ANNOUNCEMENT_UPDATE_BEING_SENT_MESSAGE
                    };
                    return Err(DbError::BadData(msg.to_string()));
                }
            }
        }

        if notify_update_requested {
            let mut cols = Map::new();
            cols.insert(
                self.spec.update_status_col.to_string(),
                Value::String("Pending".to_string()),
            );
            cols.insert(
                self.spec.update_message_col.to_string(),
                Value::String(SUBSCRIBER_UPDATE_QUEUED_MESSAGE.to_string()),
            );
            update_by
                .misc_data_props
                .insert(SUBSCRIBER_UPDATE_CARRY_KEY.to_string(), Value::Object(cols));
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(Value::Object(cols)) = update_by
            .misc_data_props
            .remove(SUBSCRIBER_UPDATE_CARRY_KEY)
        {
            for (k, v) in cols {
                update_by.data.insert(k, v);
            }
        }
        Ok(())
    }
}

fn apply_incident_created_resend_and_renotify(
    matched: &[PgRow],
    patch: &Map<String, Value>,
    wants_resend_all: bool,
    direct_created_resend: bool,
    wants_renotify_on_publish: bool,
    server_cols: &mut Map<String, Value>,
) -> Result<(), DbError> {
    // 1. "Resend to all pages" (`IncidentCreatedResend`)
    if wants_resend_all {
        for row in matched {
            let stored_status = row
                .get("subscriberNotificationStatusOnIncidentCreated")
                .and_then(Value::as_str);
            match stored_status {
                Some("Success" | "Failed") => {}
                Some("Pending" | "InProgress" | "In Progress") => {
                    return Err(DbError::BadData(
                        INCIDENT_CREATED_IN_FLIGHT_MESSAGE.to_string(),
                    ));
                }
                _ => {
                    return Err(DbError::BadData(
                        INCIDENT_CREATED_SKIPPED_REFUSAL_MESSAGE.to_string(),
                    ));
                }
            }
        }
        server_cols.insert(
            "subscriberNotificationStatusOnIncidentCreated".to_string(),
            Value::String("Pending".to_string()),
        );
        if !patch.contains_key("subscriberNotificationStatusMessage") {
            server_cols.insert(
                "subscriberNotificationStatusMessage".to_string(),
                Value::String(INCIDENT_RESEND_ALL_QUEUED_MESSAGE.to_string()),
            );
        }
        server_cols.insert("statusPagesNotifiedOnCreation".to_string(), json!([]));
        return Ok(());
    }

    if direct_created_resend {
        // Direct API resend/retry (`SubscriberNotificationResend`):
        // Refuse while InProgress; clear `statusPagesNotifiedOnCreation` after Success or Skipped
        // (preserving it on Retry after Failed so already-notified pages are not double-sent, and
        // while it is queued, for the pages that a send for added ones is to leave out).
        let mut should_clear_pages = false;
        for row in matched {
            let stored_status = row
                .get("subscriberNotificationStatusOnIncidentCreated")
                .and_then(Value::as_str);
            if is_notification_in_progress(stored_status) {
                return Err(DbError::BadData(
                    SUBSCRIBER_NOTIFICATION_BEING_SENT_MESSAGE.to_string(),
                ));
            }
            if !matches!(stored_status, Some("Failed" | "Pending")) {
                should_clear_pages = true;
            }
        }
        if should_clear_pages {
            server_cols.insert("statusPagesNotifiedOnCreation".to_string(), json!([]));
        }
    }

    // 2. Hidden -> shown renotify (`IncidentCreatedRenotify`); a status the request sets itself
    // is left as it says.
    if wants_renotify_on_publish
        && !patch.contains_key("subscriberNotificationStatusOnIncidentCreated")
    {
        let mut should_queue_renotify = false;
        for row in matched {
            let stored_created_status = row
                .get("subscriberNotificationStatusOnIncidentCreated")
                .and_then(Value::as_str);
            if is_notification_in_progress(stored_created_status) {
                return Err(DbError::BadData(
                    INCIDENT_CREATED_IN_FLIGHT_MESSAGE.to_string(),
                ));
            }

            let stored_visible =
                stored_bool_value(row.get("isVisibleOnStatusPage")).unwrap_or(false);
            let stored_private = stored_bool_value(row.get("isPrivate")).unwrap_or(false);
            let notify_on_create = stored_bool_value(
                row.get("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"),
            )
            .unwrap_or(false);
            let after_visible = if patch.contains_key("isVisibleOnStatusPage") {
                stored_bool_value(patch.get("isVisibleOnStatusPage")).unwrap_or(false)
            } else {
                stored_visible
            };
            let after_private = if patch.contains_key("isPrivate") {
                stored_bool_value(patch.get("isPrivate")).unwrap_or(false)
            } else {
                stored_private
            };

            if !stored_visible && after_visible && !after_private && notify_on_create {
                let can_renotify = stored_created_status == Some("Skipped")
                    || (matches!(stored_created_status, Some("Success" | "Failed"))
                        && read_recorded_status_page_ids(row.get("statusPagesNotifiedOnCreation"))
                            .is_some());
                if can_renotify {
                    should_queue_renotify = true;
                }
            }
        }
        if should_queue_renotify {
            server_cols.insert(
                "subscriberNotificationStatusOnIncidentCreated".to_string(),
                Value::String("Pending".to_string()),
            );
            server_cols.insert(
                "subscriberNotificationStatusMessage".to_string(),
                Value::String(INCIDENT_RENOTIFY_QUEUED_MESSAGE.to_string()),
            );
        }
    }
    Ok(())
}

fn apply_postmortem_publication_transition(
    matched: &[PgRow],
    patch: &Map<String, Value>,
    server_cols: &mut Map<String, Value>,
    recheck_meanwhile: &mut Vec<String>,
    recheck_hidden: &mut Vec<String>,
) {
    let written_pm_status = patch
        .get("subscriberNotificationStatusOnPostmortemPublished")
        .and_then(Value::as_str);
    let mut queue_postmortem = false;
    let mut queue_postmortem_shown = false;

    for row in matched {
        let stored_pm_status = row
            .get("subscriberNotificationStatusOnPostmortemPublished")
            .and_then(Value::as_str);
        let stored_pm_msg = row
            .get("subscriberNotificationStatusMessageOnPostmortemPublished")
            .and_then(Value::as_str);
        let status_explicitly_changed =
            written_pm_status.is_some() && written_pm_status != stored_pm_status;
        if status_explicitly_changed {
            continue;
        }

        let stored_show = stored_bool_value(row.get("showPostmortemOnStatusPage")).unwrap_or(false);
        let stored_note = row.get("postmortemNote");
        let after_show = if patch.contains_key("showPostmortemOnStatusPage") {
            stored_bool_value(patch.get("showPostmortemOnStatusPage")).unwrap_or(false)
        } else {
            stored_show
        };
        let after_note = if patch.contains_key("postmortemNote") {
            patch.get("postmortemNote")
        } else {
            stored_note
        };

        let was_pub = is_postmortem_published(stored_show, stored_note);
        let now_pub = is_postmortem_published(after_show, after_note);
        let row_id = row.get("_id").and_then(ou_db_pg::relation_id::read);

        if !was_pub && now_pub {
            if is_notification_on_its_way(stored_pm_status) {
                if let Some(id) = row_id {
                    recheck_meanwhile.push(id);
                }
            } else {
                queue_postmortem = true;
            }
            continue;
        }

        let stored_visible = stored_bool_value(row.get("isVisibleOnStatusPage")).unwrap_or(false);
        let stored_private = stored_bool_value(row.get("isPrivate")).unwrap_or(false);
        let after_visible = if patch.contains_key("isVisibleOnStatusPage") {
            stored_bool_value(patch.get("isVisibleOnStatusPage")).unwrap_or(false)
        } else {
            stored_visible
        };
        let after_private = if patch.contains_key("isPrivate") {
            stored_bool_value(patch.get("isPrivate")).unwrap_or(false)
        } else {
            stored_private
        };
        let was_shown = is_incident_shown(stored_visible, stored_private);
        let now_shown = is_incident_shown(after_visible, after_private);

        if !was_shown && now_shown && now_pub {
            if stored_pm_status == Some("Skipped")
                && stored_pm_msg == Some(POSTMORTEM_HIDDEN_INCIDENT_MESSAGE)
            {
                queue_postmortem_shown = true;
            } else if is_notification_on_its_way(stored_pm_status) {
                if let Some(id) = row_id {
                    recheck_hidden.push(id);
                }
            }
        }
    }

    if queue_postmortem {
        server_cols.insert(
            "subscriberNotificationStatusOnPostmortemPublished".to_string(),
            Value::String("Pending".to_string()),
        );
        server_cols.insert(
            "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
            Value::String(POSTMORTEM_QUEUED_MESSAGE.to_string()),
        );
    } else if queue_postmortem_shown {
        server_cols.insert(
            "subscriberNotificationStatusOnPostmortemPublished".to_string(),
            Value::String("Pending".to_string()),
        );
        server_cols.insert(
            "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
            Value::String(POSTMORTEM_SHOWN_QUEUED_MESSAGE.to_string()),
        );
    }
}

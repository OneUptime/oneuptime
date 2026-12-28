//! What the subscribers of a status page are told of public notes, over Node's tables: the edit
//! of a note once it is approved (`PublicNoteApprovalWrites`), and a state change and the note
//! that comes with it in one message (`StateChangeSubscriberNotification`). What the composer of a
//! note says beforehand is held against it (`PublicNoteReachBuilder`). Notes and changes are
//! written through the service every write of the Dashboard and the API runs through, the
//! worker's own jobs send what waits, and a subscriber's webhook keeps each message.

use super::public_note_approvers_pg::{object, TestResult, World, ANA, BOB, INCIDENT, PROJ};
use super::public_notes_pg::{reject, Notes, Place, APPROVE, EVENT, EVERY_KIND, PLACES};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{find_table, CreateBy, UpdateBy};
use ou_notifications::public_note_approval::PublicNoteKind;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::status_page_subscribers::{
    run_subscriber_notification_job, SubscriberNotificationJobKind,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const MONITOR: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555551);
const STATUS_PAGE: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555552);
const RESOLVED: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555553);
const ONGOING: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555554);

/// The jobs that tell subscribers of a new record, of a note and of a state change.
const JOBS: [SubscriberNotificationJobKind; 12] = [
    SubscriberNotificationJobKind::IncidentCreated,
    SubscriberNotificationJobKind::IncidentNoteCreated,
    SubscriberNotificationJobKind::IncidentNoteUpdated,
    SubscriberNotificationJobKind::IncidentStateChanged,
    SubscriberNotificationJobKind::EpisodeCreated,
    SubscriberNotificationJobKind::EpisodeNoteCreated,
    SubscriberNotificationJobKind::EpisodeNoteUpdated,
    SubscriberNotificationJobKind::EpisodeStateChanged,
    SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
    SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated,
    SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated,
    SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
];

/// What a subscriber was sent: the kind of message, the note in it and the state it says the
/// record moved to.
type Message = (String, Option<String>, Option<String>);

const NOTHING: [Message; 0] = [];

/// Whether subscribers are to be told of a note, whether they were, and the state it was posted
/// with.
type Told = (bool, String, Option<Uuid>);

/// The kinds of message about one kind of record begin with this, as its webhooks name them.
fn event_of(notes: Notes) -> &'static str {
    match notes.kind {
        PublicNoteKind::Incident => "Incident",
        PublicNoteKind::IncidentEpisode => "Episode",
        PublicNoteKind::ScheduledMaintenance => "ScheduledMaintenance",
    }
}

fn message(notes: Notes, what: &str, note: Option<&str>, state: Option<&str>) -> Message {
    (
        format!("{}{what}", event_of(notes)),
        note.map(str::to_string),
        state.map(str::to_string),
    )
}

/// The state changes of one kind of record, and the state its record moves to here.
struct Changes {
    table: &'static str,
    state_column: &'static str,
    state: Uuid,
    state_name: &'static str,
    /// Where a note keeps the state it was posted with; an episode's keeps none.
    kept_in: Option<&'static str>,
    /// What a change says that nobody was told of.
    skipped: &'static str,
}

fn changes_of(notes: Notes) -> Changes {
    match notes.kind {
        PublicNoteKind::Incident => Changes {
            table: "IncidentStateTimeline",
            state_column: "incidentStateId",
            state: RESOLVED,
            state_name: "Resolved",
            kept_in: Some("postedWithIncidentStateId"),
            skipped: "Notifications skipped as subscribers are not to be notified for this incident state change.",
        },
        PublicNoteKind::IncidentEpisode => Changes {
            table: "IncidentEpisodeStateTimeline",
            state_column: "incidentStateId",
            state: RESOLVED,
            state_name: "Resolved",
            kept_in: None,
            skipped: "Notifications skipped as subscribers are not to be notified for this incident episode state change.",
        },
        PublicNoteKind::ScheduledMaintenance => Changes {
            table: "ScheduledMaintenanceStateTimeline",
            state_column: "scheduledMaintenanceStateId",
            state: ONGOING,
            state_name: "Ongoing",
            kept_in: Some("postedWithScheduledMaintenanceStateId"),
            skipped: "Notifications skipped as subscribers are not to be notified for this scheduled maintenance state change.",
        },
    }
}

/// The world of the notes with a status page that shows its records, and a subscriber of it who was
/// told of them and whose webhook keeps each message.
struct Subscribed {
    world: World,
    deps: ExecutorDeps,
    sent: Arc<Mutex<Vec<Value>>>,
}

impl Subscribed {
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::of_every_kind().await? else {
            return Ok(None);
        };
        let sent = Arc::<Mutex<Vec<Value>>>::default();
        let keep = |State(sent): State<Arc<Mutex<Vec<Value>>>>, Json(message): Json<Value>| async move {
            sent.lock().push(message);
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let webhook = format!("http://{}/hook", listener.local_addr()?);
        let app = Router::new()
            .route("/hook", post(keep))
            .with_state(Arc::clone(&sent));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let status = Uuid::new_v4();
        let mut rows = format!(
            r##"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isResolvedState")
                VALUES ('{RESOLVED}', 1, '{PROJ}', 'Resolved', 'resolved', '#10b981', 2, TRUE);
                INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isOngoingState")
                VALUES ('{ONGOING}', 1, '{PROJ}', 'Ongoing', 'ongoing', '#f59e0b', 2, TRUE);
                INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
                VALUES ('{status}', 1, '{PROJ}', 'Operational', 'operational', '#10b981', 1, TRUE);
                INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
                VALUES ('{MONITOR}', 1, '{PROJ}', 'Checkout', 'checkout', 'Website', '{status}');
                INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage", "sendSubscriberNotifications", "enableWebhookSubscribers")
                VALUES ('{STATUS_PAGE}', 1, '{PROJ}', 'Acme status', 'acme-status', TRUE, TRUE, TRUE);
                INSERT INTO "StatusPageResource" ("version", "projectId", "statusPageId", "monitorId", "displayName", "order")
                VALUES (1, '{PROJ}', '{STATUS_PAGE}', '{MONITOR}', 'Checkout', 1);
                INSERT INTO "StatusPageSubscriber" ("version", "projectId", "statusPageId", "subscriberWebhook", "isAddedByTeam",
                    "isSubscribedToAllResources", "isSubscribedToAllEventTypes", "isSubscriptionConfirmed")
                VALUES (1, '{PROJ}', '{STATUS_PAGE}', '{webhook}', TRUE, TRUE, TRUE, TRUE);
                INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{INCIDENT}', '{MONITOR}');
                INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId") VALUES ('{EVENT}', '{MONITOR}');
                INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId") VALUES ('{EVENT}', '{STATUS_PAGE}');
                UPDATE "Incident" SET "subscriberNotificationStatusOnIncidentCreated" = 'Success';
                UPDATE "IncidentEpisode" SET "subscriberNotificationStatusOnEpisodeCreated" = 'Success';
                UPDATE "ScheduledMaintenance" SET "subscriberNotificationStatusOnEventScheduled" = 'Success';"##
        );
        for notes in EVERY_KIND {
            if notes.kind == PublicNoteKind::IncidentEpisode {
                rows.push_str(&format!(
                    r#"INSERT INTO "IncidentEpisodeMember" ("version", "projectId", "incidentEpisodeId", "incidentId")
                       VALUES (1, '{PROJ}', '{}', '{INCIDENT}');"#,
                    notes.record
                ));
            }
        }
        world.execute(rows).await?;
        let deps = ExecutorDeps::new(
            world.pool.clone(),
            Arc::clone(&world.service),
            Arc::new(LocalCacheBackend::new(1_000)),
        )
        .with_env(EnvSource::from_pairs([(
            "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
            "127.0.0.1",
        )]));
        Ok(Some(Self { world, deps, sent }))
    }

    /// Whether the project asks for its public notes to be approved.
    async fn needs_approval(&self, is_needed: bool) -> TestResult {
        self.world
            .execute(format!(
                r#"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = {is_needed},
                       "requireApprovalForScheduledMaintenancePublicNotes" = {is_needed}"#
            ))
            .await
    }

    /// Runs the jobs, and takes what was sent since the last time.
    async fn told(&self) -> TestResult<Vec<Message>> {
        for job in JOBS {
            run_subscriber_notification_job(&self.deps, &JobDeadline::none(), job)
                .await
                .map_err(|error| error.to_string())?;
        }
        let sent = std::mem::take(&mut *self.sent.lock());
        Ok(sent
            .iter()
            .map(|message| {
                let text = |key: &str| message["data"][key].as_str().map(str::to_string);
                let kind = message["eventType"].as_str().unwrap_or_default();
                // `state` is the one the record is in, also when nothing moved it.
                let moved_to = text("incidentState").or_else(|| text("scheduledMaintenanceState"));
                (kind.to_string(), text("note"), moved_to)
            })
            .collect())
    }

    /// Ana edits a note and ticks "Notify subscribers about this update".
    async fn edit_and_tell(&self, notes: Notes, note: Uuid, text: &str) -> TestResult {
        let props = self.world.props(Some(ANA)).await?;
        let mut edit = UpdateBy::by_id(note, object(json!({ "note": text })), props);
        edit.misc_data_props = object(json!({ "notifySubscribersOfUpdate": true }));
        let table = find_table(notes.table()).ok_or("no such table")?;
        assert_eq!(self.world.service.update_by(table, edit).await?, 1);
        Ok(())
    }

    /// A new record of the kind `notes` are of, that subscribers were told of or not. What they
    /// were told of it is forgotten.
    async fn new_record(&self, mut notes: Notes, is_told: bool) -> TestResult<Notes> {
        let severity: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "IncidentSeverity""#)
            .fetch_one(&self.world.pool)
            .await?;
        let monitors = json!([{ "_id": MONITOR }]);
        let (table, row, misc) = match notes.kind {
            PublicNoteKind::Incident => (
                "Incident",
                json!({
                    "title": "Checkout is down", "incidentSeverityId": severity, "monitors": monitors,
                    "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": is_told,
                }),
                json!({}),
            ),
            PublicNoteKind::IncidentEpisode => (
                "IncidentEpisode",
                json!({
                    "title": "Payments", "incidentSeverityId": severity, "isVisibleOnStatusPage": true,
                    "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated": is_told,
                }),
                json!({ "incidentIdsToAdd": [INCIDENT] }),
            ),
            PublicNoteKind::ScheduledMaintenance => (
                "ScheduledMaintenance",
                json!({
                    "title": "New database", "monitors": monitors, "statusPages": [{ "_id": STATUS_PAGE }],
                    "startsAt": Utc::now() + Duration::hours(1), "endsAt": Utc::now() + Duration::hours(2),
                    "shouldStatusPageSubscribersBeNotifiedOnEventCreated": is_told,
                }),
                json!({}),
            ),
        };
        let record = self.create(table, row, misc, None).await?;
        self.told().await?;
        notes.record = record;
        Ok(notes)
    }

    /// Ana moves the record of `notes` on, with a public note, and has subscribers told or not:
    /// the change's row.
    async fn move_on(&self, notes: Notes, note: &str, is_told: bool) -> TestResult<Uuid> {
        let changes = changes_of(notes);
        let change = json!({
            notes.record_column: notes.record, changes.state_column: changes.state,
            "shouldStatusPageSubscribersBeNotified": is_told,
        });
        let misc = json!({ "publicNote": note });
        self.create(changes.table, change, misc, Some(ANA)).await
    }

    async fn create(
        &self,
        table: &str,
        row: Value,
        misc: Value,
        user: Option<Uuid>,
    ) -> TestResult<Uuid> {
        let mut data = object(row);
        data.insert("projectId".to_string(), json!(PROJ));
        let mut create = CreateBy::new(data, self.world.props(user).await?);
        create.misc_data_props = object(misc);
        let table = find_table(table).ok_or("no such table")?;
        let created = self.world.service.create_with(table, create).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(id.ok_or("no id")?.parse()?)
    }

    /// The record of `notes`, a row of `table`, becomes private, and Ana owns it.
    async fn make_private(&self, notes: Notes, table: &str) -> TestResult {
        self.world
            .execute(format!(
                r#"UPDATE "{table}" SET "isPrivate" = TRUE WHERE "_id" = '{}';
                   INSERT INTO "{table}OwnerUser" ("version", "projectId", "{}", "userId")
                   VALUES (1, '{PROJ}', '{}', '{ANA}');"#,
                notes.record, notes.record_column, notes.record
            ))
            .await
    }

    /// What the composer is told of a note Ana would post now.
    async fn reach(&self, notes: Notes) -> TestResult<Value> {
        let path = match notes.kind {
            PublicNoteKind::IncidentEpisode => "/incident-episode/public-note-reach",
            _ => "/incident/public-note-reach",
        };
        let event = json!({ "eventId": notes.record });
        let (status, answer) = self.world.post_to(ANA, path, event).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    }

    /// How the change's row says subscribers were told of it.
    async fn settled(
        &self,
        notes: Notes,
        change: Uuid,
    ) -> TestResult<(Option<String>, Option<String>)> {
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "subscriberNotificationStatus", "subscriberNotificationStatusMessage" FROM "{}" WHERE "_id" = $1"#,
            changes_of(notes).table
        )))
        .bind(change)
        .fetch_one(&self.world.pool)
        .await?)
    }

    /// The one note there is of the record of `notes`.
    async fn note_of(&self, notes: Notes) -> TestResult<(Uuid, Told)> {
        let posted_with = changes_of(notes)
            .kept_in
            .map_or("NULL::uuid".to_string(), |column| format!("\"{column}\""));
        let (id, is_told, status, state) = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "_id", "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                      "subscriberNotificationStatusOnNoteCreated", {posted_with}
               FROM "{}" WHERE "{}" = $1"#,
            notes.table(),
            notes.record_column
        )))
        .bind(notes.record)
        .fetch_one(&self.world.pool)
        .await?;
        Ok((id, (is_told, status, state)))
    }
}

/// Subscribers whom an edit is to be told hear of it once it is approved, with its text, and
/// never while it waits, nor when it is rejected or taken back. Where notes need no approval they
/// hear of it at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribers_hear_of_an_edit_once_it_is_approved() -> TestResult {
    let page = ou_testkit::or_skip!(Subscribed::new().await?);
    let world = &page.world;
    world.step_for_all("Support", &[BOB]).await?;
    for notes in EVERY_KIND {
        for place in PLACES {
            page.needs_approval(true).await?;
            let note = world.write(notes, json!({ "note": "It is slow." })).await?;
            assert_eq!(page.told().await?, NOTHING, "{notes:?} at {place:?}");
            world.decided(place, notes, note, BOB, APPROVE).await?;
            assert_eq!(
                page.told().await?,
                [message(notes, "NoteCreated", Some("It is slow."), None)]
            );

            page.edit_and_tell(notes, note, "It is down.").await?;
            assert_eq!(page.told().await?, NOTHING, "{notes:?} at {place:?}");
            world.decided(place, notes, note, BOB, APPROVE).await?;
            assert_eq!(
                page.told().await?,
                [message(notes, "NoteUpdated", Some("It is down."), None)],
                "{notes:?} at {place:?}"
            );
            assert_eq!(page.told().await?, NOTHING);

            page.edit_and_tell(notes, note, "It is gone.").await?;
            world
                .decided(place, notes, note, BOB, reject("It is not."))
                .await?;
            assert_eq!(page.told().await?, NOTHING);
            // What Ana takes back is the edit that was rejected.
            world.act(notes, note, "discard-edit").await?;
            page.edit_and_tell(notes, note, "It is back.").await?;
            // Nobody has to look at it any more.
            world.asked(BOB, note).await?;
            world.act(notes, note, "discard-edit").await?;
            assert_eq!(page.told().await?, NOTHING);

            // Nobody asked to have them told of this one.
            world
                .edit(notes, note, json!({ "note": "It is **down**." }))
                .await?;
            world.decided(place, notes, note, BOB, APPROVE).await?;
            assert_eq!(page.told().await?, NOTHING);

            page.needs_approval(false).await?;
            page.edit_and_tell(notes, note, "It is back.").await?;
            assert_eq!(
                page.told().await?,
                [message(notes, "NoteUpdated", Some("It is back."), None)]
            );
        }
    }
    Ok(())
}

/// A state change and the public note that comes with it are one message, with the note's text
/// and the new state: when whoever made the change has subscribers told, and only then, whatever
/// was chosen for the record as it was created.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_state_change_and_its_note_are_one_message() -> TestResult {
    let page = ou_testkit::or_skip!(Subscribed::new().await?);
    page.needs_approval(false).await?;
    for kind in EVERY_KIND {
        let changes = changes_of(kind);
        let posted_with = changes.kept_in.map(|_| changes.state);
        for told_of_record in [true, false] {
            for is_told in [true, false] {
                let what = format!("{kind:?}: {told_of_record}, {is_told}");
                let notes = page.new_record(kind, told_of_record).await?;
                let change = page.move_on(notes, "Fixed.", is_told).await?;
                let (status, said, expected) = if is_told {
                    let state = posted_with.map(|_| changes.state_name);
                    let told = message(notes, "NoteCreated", Some("Fixed."), state);
                    ("Success", "Subscribers are notified by the public note posted with this state change, so they get one message instead of two.", vec![told])
                } else {
                    ("Skipped", changes.skipped, Vec::new())
                };
                assert_eq!(page.told().await?, expected, "{what}");
                assert_eq!(page.told().await?, NOTHING, "{what}");
                assert_eq!(
                    page.settled(notes, change).await?,
                    (Some(status.to_string()), Some(said.to_string())),
                    "{what}"
                );
                let (_, note) = page.note_of(notes).await?;
                assert_eq!(note, (is_told, status.to_string(), posted_with), "{what}");
            }
        }
    }

    // A note posted on its own names no state, nor does its edit.
    for notes in EVERY_KIND {
        let note = json!({ "note": "It is slow." });
        let note = page.world.write(notes, note).await?;
        page.edit_and_tell(notes, note, "It is down.").await?;
        assert_eq!(
            page.told().await?,
            [message(notes, "NoteCreated", Some("It is down."), None)]
        );
        page.edit_and_tell(notes, note, "It is back.").await?;
        assert_eq!(
            page.told().await?,
            [message(notes, "NoteUpdated", Some("It is back."), None)]
        );
    }
    Ok(())
}

/// A note that waits for approval may never be published, so the change it came with tells
/// subscribers itself. Once the note is approved they get it too, once, with the state it was
/// posted with - unless whoever made the change had nobody told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_whose_note_waits_tells_of_itself() -> TestResult {
    let page = ou_testkit::or_skip!(Subscribed::new().await?);
    page.world.step_for_all("Support", &[BOB]).await?;
    for kind in EVERY_KIND {
        let changes = changes_of(kind);
        let state = Some(changes.state_name);
        let state_of_note = changes.kept_in.and(state);
        for place in PLACES {
            for is_told in [true, false] {
                let what = format!("{kind:?} at {place:?}: {is_told}");
                let notes = page.new_record(kind, true).await?;
                page.move_on(notes, "Fixed.", is_told).await?;
                let expected = is_told.then(|| message(notes, "StateChanged", None, state));
                assert_eq!(page.told().await?, Vec::from_iter(expected), "{what}");

                let (note, _) = page.note_of(notes).await?;
                page.world.decided(place, notes, note, BOB, APPROVE).await?;
                let expected =
                    is_told.then(|| message(notes, "NoteCreated", Some("Fixed."), state_of_note));
                assert_eq!(page.told().await?, Vec::from_iter(expected), "{what}");
                assert_eq!(page.told().await?, NOTHING, "{what}");
            }
        }
    }
    let notes = page.new_record(EVERY_KIND[0], true).await?;
    page.move_on(notes, "Fixed.", true).await?;
    page.told().await?;
    let (note, _) = page.note_of(notes).await?;
    page.world
        .decided(Place::Page, notes, note, BOB, reject("Not yet."))
        .await?;
    assert_eq!(page.told().await?, NOTHING);
    Ok(())
}

/// A private incident or episode takes no public note, so a change that comes with one is
/// refused whole: the record keeps its state, and whoever made the change is told why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_with_a_note_is_refused_on_a_private_record() -> TestResult {
    let page = ou_testkit::or_skip!(Subscribed::new().await?);
    page.needs_approval(false).await?;
    for (kind, record, name) in [
        (EVERY_KIND[0], "Incident", "incident"),
        (EVERY_KIND[1], "IncidentEpisode", "episode"),
    ] {
        let notes = page.new_record(kind, true).await?;
        page.make_private(notes, record).await?;
        let refusal = page.move_on(notes, "Fixed.", true).await.err();
        assert_eq!(
            refusal.ok_or("the change was saved")?.to_string(),
            format!("The state was not changed: it comes with a public note, and this {name} is private, so public notes cannot be added to it. Post the note as a private note, or leave it out.")
        );
        let changes: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT count(*) FROM "{}" WHERE "{}" = $1 AND "incidentStateId" = $2"#,
            changes_of(notes).table,
            notes.record_column
        )))
        .bind(notes.record)
        .bind(RESOLVED)
        .fetch_one(&page.world.pool)
        .await?;
        assert_eq!(changes, 0);
        assert!(page.note_of(notes).await.is_err());
    }
    Ok(())
}

/// The incident is on the page's monitor again, and both show it.
fn as_it_was() -> String {
    format!(
        r#"DELETE FROM "IncidentMonitor" WHERE "incidentId" = '{INCIDENT}';
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{INCIDENT}', '{MONITOR}');
           DELETE FROM "IncidentStatusPage";
           UPDATE "Incident" SET "isVisibleOnStatusPage" = TRUE, "isScopedToStatusPages" = FALSE;
           UPDATE "IncidentEpisode" SET "isVisibleOnStatusPage" = TRUE;
           UPDATE "StatusPageResource" SET "deletedAt" = NULL;
           UPDATE "StatusPage" SET "showIncidentsOnStatusPage" = TRUE, "showEpisodesOnStatusPage" = TRUE,
               "sendSubscriberNotifications" = TRUE, "onlyShowScopedIncidents" = FALSE, "isArchived" = FALSE;
           UPDATE "Project" SET "isBlocked" = FALSE;"#
    )
}

/// Whoever writes a public note reads beforehand whether subscribers will be told of it, or why
/// not. The note is then posted: it goes to them where they were promised it, and nowhere else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_reaches_whom_its_writer_was_told_it_would() -> TestResult {
    let page = ou_testkit::or_skip!(Subscribed::new().await?);
    page.needs_approval(false).await?;
    let hide = r#"UPDATE "Incident" SET "isVisibleOnStatusPage" = FALSE;
                  UPDATE "IncidentEpisode" SET "isVisibleOnStatusPage" = FALSE;"#;
    let on_no_monitor = r#"DELETE FROM "IncidentMonitor";"#;
    let limit = r#"UPDATE "Incident" SET "isScopedToStatusPages" = TRUE;"#;
    let to_this_page = format!(
        r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ('{INCIDENT}', '{STATUS_PAGE}');"#
    );
    let cases = [
        (String::new(), None),
        (on_no_monitor.to_string(), Some("NoMonitors")),
        (format!("{on_no_monitor} {hide}"), Some("NoMonitors")),
        (hide.to_string(), Some("HiddenFromStatusPages")),
        (
            r#"UPDATE "StatusPageResource" SET "deletedAt" = now()"#.to_string(),
            Some("NoStatusPages"),
        ),
        (format!("{limit} {to_this_page}"), None),
        // The page it was limited to is gone.
        (limit.to_string(), Some("NoStatusPages")),
        (
            r#"UPDATE "StatusPage" SET "onlyShowScopedIncidents" = TRUE"#.to_string(),
            Some("NoStatusPages"),
        ),
        (
            r#"UPDATE "StatusPage" SET "showIncidentsOnStatusPage" = FALSE, "showEpisodesOnStatusPage" = FALSE"#
                .to_string(),
            Some("NoStatusPages"),
        ),
        (
            r#"UPDATE "StatusPage" SET "isArchived" = TRUE"#.to_string(),
            Some("NoStatusPages"),
        ),
        (
            r#"UPDATE "Project" SET "isBlocked" = TRUE"#.to_string(),
            Some("NoStatusPages"),
        ),
        (
            r#"UPDATE "StatusPage" SET "sendSubscriberNotifications" = FALSE"#.to_string(),
            Some("NotificationsOff"),
        ),
    ];
    let kinds = [
        (EVERY_KIND[0], "Incident"),
        (EVERY_KIND[1], "IncidentEpisode"),
    ];
    for (change, reason) in cases {
        page.world.execute(as_it_was() + &change).await?;
        for (notes, _) in kinds {
            let what = format!("{notes:?}: {change}");
            assert_eq!(
                page.reach(notes).await?,
                json!({ "nothingSentReason": reason }),
                "{what}"
            );
            let note = json!({ "note": "It is slow." });
            page.world.write(notes, note).await?;
            let told = reason
                .is_none()
                .then(|| message(notes, "NoteCreated", Some("It is slow."), None));
            assert_eq!(page.told().await?, Vec::from_iter(told), "{what}");
        }
    }

    page.world.execute(as_it_was()).await?;
    for (notes, table) in kinds {
        page.make_private(notes, table).await?;
        assert_eq!(
            page.reach(notes).await?,
            json!({ "nothingSentReason": "HiddenFromStatusPages" })
        );
        let note = json!({ "note": "It is slow." });
        assert!(page.world.write(notes, note).await.is_err());
    }
    Ok(())
}

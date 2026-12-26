//! What the subscribers of a status page are told of public notes, over Node's tables: the edit
//! of a note once it is approved (`PublicNoteApprovalWrites`). Notes are written through the
//! service every write of the Dashboard and the API runs through, the worker's own jobs send what
//! waits, and a subscriber's webhook keeps each message.

use super::public_note_approvers_pg::{object, TestResult, World, ANA, BOB, INCIDENT, PROJ};
use super::public_notes_pg::{reject, Notes, APPROVE, EVENT, EVERY_KIND, PLACES};
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{find_table, UpdateBy};
use ou_notifications::public_note_approval::PublicNoteKind;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::status_page_subscribers::{
    run_subscriber_notification_job, SubscriberNotificationJobKind,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const MONITOR: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555551);
const STATUS_PAGE: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555552);
const RESOLVED: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555553);
const ONGOING: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555554);

/// The jobs that tell subscribers of a note and of a state change.
const JOBS: [SubscriberNotificationJobKind; 9] = [
    SubscriberNotificationJobKind::IncidentNoteCreated,
    SubscriberNotificationJobKind::IncidentNoteUpdated,
    SubscriberNotificationJobKind::IncidentStateChanged,
    SubscriberNotificationJobKind::EpisodeNoteCreated,
    SubscriberNotificationJobKind::EpisodeNoteUpdated,
    SubscriberNotificationJobKind::EpisodeStateChanged,
    SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated,
    SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated,
    SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
];

/// What a subscriber was sent: the kind of message, the note in it and the state it says the
/// record moved to.
type Message = (String, Option<String>, Option<String>);

const NOTHING: [Message; 0] = [];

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

/// The world of the notes with a status page that shows its records, and a subscriber of it whose
/// webhook keeps each message.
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
                INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId") VALUES ('{EVENT}', '{STATUS_PAGE}');"##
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

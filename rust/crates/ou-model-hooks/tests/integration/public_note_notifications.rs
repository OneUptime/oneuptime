//! Telling status page subscribers about a public note - the notification that it was posted
//! again, or one about an edit - is posting to them, and asks for the permission to post
//! (`SubscriberNotificationResendAccess`).

use super::support::{refusal, TestResult, World};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, UpdateBy, UserPermission, UserType};
use ou_model_hooks::resource_defaults::{
    NO_PERMISSION_TO_NOTIFY_ABOUT_EDIT_MESSAGE, NO_PERMISSION_TO_RESEND_NOTE_MESSAGE,
    PUBLIC_NOTE_UPDATE_BEING_SENT_MESSAGE, SUBSCRIBER_UPDATE_NOTIFY_KEY,
    SUBSCRIBER_UPDATE_QUEUED_MESSAGE,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const NOTE_CREATED: &str = "subscriberNotificationStatusOnNoteCreated";
const NOTE_UPDATED: &str = "subscriberNotificationStatusOnNoteUpdated";

/// One kind of public note, and the permissions on it.
struct NoteKind {
    table: &'static str,
    event_column: &'static str,
    edit: &'static str,
    post: &'static str,
    read: [&'static str; 2],
}

const INCIDENT_NOTES: NoteKind = NoteKind {
    table: "IncidentPublicNote",
    event_column: "incidentId",
    edit: "EditIncidentPublicNote",
    post: "CreateIncidentPublicNote",
    read: ["ReadIncidentPublicNote", "ReadProjectIncident"],
};
const EPISODE_NOTES: NoteKind = NoteKind {
    table: "IncidentEpisodePublicNote",
    event_column: "incidentEpisodeId",
    edit: "EditIncidentEpisodePublicNote",
    post: "CreateIncidentEpisodePublicNote",
    read: ["ReadIncidentEpisodePublicNote", "ReadIncidentEpisode"],
};
const MAINTENANCE_NOTES: NoteKind = NoteKind {
    table: "ScheduledMaintenancePublicNote",
    event_column: "scheduledMaintenanceId",
    edit: "EditScheduledMaintenancePublicNote",
    post: "CreateScheduledMaintenancePublicNote",
    read: [
        "ReadScheduledMaintenancePublicNote",
        "ReadProjectScheduledMaintenance",
    ],
};

/// What a request to tell subscribers writes, and the misc data that comes with it.
struct Request {
    data: Value,
    asks_to_notify: bool,
    refusal: &'static str,
    /// The column that is queued when it is let through.
    queues: &'static str,
}

fn requests() -> Vec<Request> {
    let direct = |column: &'static str, pending: Value, refusal| Request {
        data: json!({ column: pending }),
        asks_to_notify: false,
        refusal,
        queues: column,
    };
    let typed_pending = json!({"_type": "Name", "value": "Pending"});
    vec![
        Request {
            data: json!({"note": "Everything is on sale today."}),
            asks_to_notify: true,
            refusal: NO_PERMISSION_TO_NOTIFY_ABOUT_EDIT_MESSAGE,
            queues: NOTE_UPDATED,
        },
        direct(
            NOTE_CREATED,
            json!("Pending"),
            NO_PERMISSION_TO_RESEND_NOTE_MESSAGE,
        ),
        direct(
            NOTE_UPDATED,
            json!("Pending"),
            NO_PERMISSION_TO_NOTIFY_ABOUT_EDIT_MESSAGE,
        ),
        direct(
            NOTE_CREATED,
            typed_pending.clone(),
            NO_PERMISSION_TO_RESEND_NOTE_MESSAGE,
        ),
        direct(
            NOTE_UPDATED,
            typed_pending,
            NO_PERMISSION_TO_NOTIFY_ABOUT_EDIT_MESSAGE,
        ),
    ]
}

/// An incident, an episode or a maintenance event of the project.
async fn add_event(world: &World, kind: &NoteKind) -> TestResult<Uuid> {
    let state =
        |name: &str| json!({"name": name, "slug": name, "color": "#ff0000", "order": 1_i64});
    let slug = Uuid::new_v4().to_string();
    if kind.table == MAINTENANCE_NOTES.table {
        let current = world
            .insert("ScheduledMaintenanceState", state("scheduled"))
            .await?;
        return world
            .insert(
                "ScheduledMaintenance",
                json!({
                    "title": "Database upgrade", "slug": slug,
                    "currentScheduledMaintenanceStateId": current,
                    "startsAt": "2026-03-01T00:00:00.000Z", "endsAt": "2026-03-01T02:00:00.000Z",
                }),
            )
            .await;
    }
    let current = world.insert("IncidentState", state("identified")).await?;
    if kind.table == EPISODE_NOTES.table {
        let episode = json!({"title": "Checkout outage", "currentIncidentStateId": current});
        return world.insert("IncidentEpisode", episode).await;
    }
    let severity = world.insert("IncidentSeverity", state("critical")).await?;
    world
        .insert(
            "Incident",
            json!({
                "title": "Checkout is down", "slug": slug,
                "currentIncidentStateId": current, "incidentSeverityId": severity,
            }),
        )
        .await
}

/// A note that subscribers were told about when it was posted.
async fn add_note(world: &World, kind: &NoteKind, event: Uuid) -> TestResult<Uuid> {
    world
        .insert(
            kind.table,
            json!({
                kind.event_column: event, "note": "We are looking into it.",
                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
                NOTE_CREATED: "Success", "isPublished": true,
            }),
        )
        .await
}

fn with_rows(
    world: &World,
    mut props: InteractionProps,
    rows: Vec<UserPermission>,
) -> TestResult<InteractionProps> {
    let held = props
        .user_tenant_access_permission
        .get_mut(&world.project.to_string())
        .ok_or("no permissions in the project")?;
    held.permissions = rows;
    Ok(props)
}

/// The people and keys that may edit a note and not post one.
fn editors(world: &World, kind: &NoteKind) -> TestResult<Vec<(&'static str, InteractionProps)>> {
    let edit_alone = || {
        [kind.edit, kind.read[0], kind.read[1]]
            .map(UserPermission::allow)
            .to_vec()
    };
    let member = world.as_person(world.owner, "ProjectMember");
    let api_key = world.as_api_key();
    assert_eq!(api_key.user_type, UserType::Api);
    Ok(vec![
        (
            "a person with the edit permission alone",
            with_rows(world, member.clone(), edit_alone())?,
        ),
        (
            "a project member who is kept from posting",
            with_rows(
                world,
                member,
                vec![
                    UserPermission::allow("ProjectMember"),
                    UserPermission::block(kind.post),
                ],
            )?,
        ),
        (
            "an API key with the edit permission alone",
            with_rows(world, api_key, edit_alone())?,
        ),
    ])
}

async fn send(
    world: &World,
    kind: &NoteKind,
    note: Uuid,
    request: &Request,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let table = find_table(kind.table).ok_or_else(|| DbError::Database("no table".to_string()))?;
    let data = request.data.as_object().cloned().unwrap_or_default();
    let query = Map::from_iter([("_id".to_string(), json!(note))]);
    let mut update_by = UpdateBy::new(query, data, props.clone());
    if request.asks_to_notify {
        update_by
            .misc_data_props
            .insert(SUBSCRIBER_UPDATE_NOTIFY_KEY.to_string(), json!(true));
    }
    world.svc.update_by(table, update_by).await
}

async fn only_who_may_post_a_note_may_tell_subscribers_about_it(kind: &NoteKind) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let event = add_event(&world, kind).await?;

    for (who, props) in editors(&world, kind)? {
        let note = add_note(&world, kind, event).await?;
        let before = world.row(kind.table, note).await?;
        for request in requests() {
            let refused = send(&world, kind, note, &request, &props).await;
            assert!(
                matches!(&refused, Err(DbError::NotAuthorized(words)) if words == request.refusal),
                "{who}, {}, {}: {refused:?}",
                kind.table,
                request.data
            );
            assert_eq!(world.row(kind.table, note).await?, before, "{who}");
        }

        // Refused before the note is read: they do not learn that a notification is under way.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{}" SET "{NOTE_UPDATED}" = 'InProgress' WHERE "_id" = $1"#,
            kind.table
        )))
        .bind(note)
        .execute(&world.pool)
        .await?;
        for request in requests().iter().filter(|r| r.queues == NOTE_UPDATED) {
            let refused = send(&world, kind, note, request, &props).await;
            assert!(
                matches!(&refused, Err(DbError::NotAuthorized(words)) if words == request.refusal),
                "{who}: {refused:?}"
            );
        }

        // An edit that tells nobody is theirs to save.
        let quiet = world
            .update(kind.table, &[note], json!({"note": "Corrected."}), &props)
            .await?;
        assert_eq!(quiet, 1, "{who}");
        let after = world.row(kind.table, note).await?;
        assert_eq!(after["note"], "Corrected.", "{who}");
        assert_eq!(after[NOTE_CREATED], "Success", "{who}");
        assert_eq!(after[NOTE_UPDATED], "InProgress", "{who}");
    }

    let both = [kind.edit, kind.post, kind.read[0], kind.read[1]]
        .map(UserPermission::allow)
        .to_vec();
    let member = world.as_person(world.owner, "ProjectMember");
    let may_post = [
        ("a project member", member.clone()),
        (
            "a person who may post and edit",
            with_rows(&world, member, both.clone())?,
        ),
        (
            "an API key that may post and edit",
            with_rows(&world, world.as_api_key(), both)?,
        ),
    ];
    for (who, props) in &may_post {
        for request in requests() {
            let note = add_note(&world, kind, event).await?;
            let sent = send(&world, kind, note, &request, props).await?;
            assert_eq!(sent, 1, "{who}, {}", request.data);
            let row = world.row(kind.table, note).await?;
            assert_eq!(row[request.queues], "Pending", "{who}, {}", request.data);
            if request.asks_to_notify {
                assert_eq!(row["note"], request.data["note"], "{who}");
                assert_eq!(
                    row["subscriberNotificationStatusMessageOnNoteUpdated"],
                    SUBSCRIBER_UPDATE_QUEUED_MESSAGE,
                    "{who}"
                );
            }
        }
    }

    // While the update notification is being sent, it is not queued a second time.
    let note = add_note(&world, kind, event).await?;
    let root = InteractionProps::root();
    world
        .update(
            kind.table,
            &[note],
            json!({ NOTE_UPDATED: "InProgress" }),
            &root,
        )
        .await?;
    let before = world.row(kind.table, note).await?;
    for (who, props) in &may_post {
        for request in requests().iter().filter(|r| r.queues == NOTE_UPDATED) {
            assert_eq!(
                refusal(send(&world, kind, note, request, props).await),
                PUBLIC_NOTE_UPDATE_BEING_SENT_MESSAGE,
                "{who}, {}",
                request.data
            );
        }
    }
    assert_eq!(world.row(kind.table, note).await?, before);
    Ok(())
}

#[tokio::test]
async fn only_who_may_post_an_incident_note_may_tell_subscribers_about_it() -> TestResult {
    only_who_may_post_a_note_may_tell_subscribers_about_it(&INCIDENT_NOTES).await
}

#[tokio::test]
async fn only_who_may_post_an_episode_note_may_tell_subscribers_about_it() -> TestResult {
    only_who_may_post_a_note_may_tell_subscribers_about_it(&EPISODE_NOTES).await
}

#[tokio::test]
async fn only_who_may_post_a_maintenance_note_may_tell_subscribers_about_it() -> TestResult {
    only_who_may_post_a_note_may_tell_subscribers_about_it(&MAINTENANCE_NOTES).await
}

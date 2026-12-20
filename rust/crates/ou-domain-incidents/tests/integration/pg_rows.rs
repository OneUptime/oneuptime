//! The rows Node writes for incidents and on-call duty, read by the Rust stores, and the rows
//! the Rust stores write, as Node's entities define them and Node's code reads them (#13930).
//!
//! Each Node row below holds what Node's entity keeps in each column, as its service writes
//! it: the incident's states, severity, number and owners (`IncidentService`), a schedule
//! layer's rotation and hours as `Recurring` and `RestrictionTimes` keep them in the
//! database, and a team's members, an invitation not yet accepted among them
//! (`TeamMemberService`). The JSON a layer keeps, and the token Node encrypts, are what
//! Node's own code gave (`Recurring.toDatabase`, `RestrictionTimes.toDatabase` and
//! `Encryption.encrypt` with `ENCRYPTION_SECRET=probe-secret`, run under jest in
//! `packages/Common`).

use chrono::{DateTime, TimeZone, Utc};
use ou_domain_incidents::pg::{
    PgIncidentsStore, PgOnCallStore, PgTwilioAccounts, ServerTwilioEnvironment,
};
use ou_domain_incidents::schedule_math::{
    DailyRestriction, DayOfWeek, LayerConfig, RestrictionTimes, RestrictionType, RotationInterval,
    RotationUnit, WallClockTime, WeeklyRestriction,
};
use ou_domain_incidents::state::{
    CallSummaryStatus, DomainError, FeedItemRecord, HolidayCalendarRecord, IncidentsStore,
    MonitorSummary, NoteKind, OnCallScheduleRecord, OnCallStore, PagingLadderStep,
    PostmortemActionItemRecord, PrivacyScope, PublicNoteApprovalPolicy,
    PublicNoteApprovalPolicyStep, PublicNoteApprovalRequestRecord, PublicNoteApprovalStatus,
    PublicNoteApprovalStepRecord, StateDefinition, StateTimelineRecordKind, StateTimelineRow,
    StoredScheduleLayer, StoredScheduleLayerUser,
};
use ou_domain_incidents::twilio::TwilioAccountSource;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "0b9f6a52-2c3d-4e5f-8a6b-7c8d9e0f1a2b";
const ADA: &str = "6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";
const GRACE: &str = "7a2c9d3f-4e5b-4c6d-9e7f-8091a2b3c4d5";
const INVITED: &str = "8b3dae40-5f6c-4d7e-8f80-91a2b3c4d5e6";
const CREATED: &str = "1c2d3e4f-5a6b-4c7d-8e9f-0a1b2c3d4e5f";
const RESOLVED: &str = "2d3e4f5a-6b7c-4d8e-9f0a-1b2c3d4e5f6a";
const SEV1: &str = "3e4f5a6b-7c8d-4e9f-8a1b-2c3d4e5f6a7b";
const INCIDENT: &str = "4f5a6b7c-8d9e-4f0a-9b2c-3d4e5f6a7b8c";
const NOTE: &str = "5a6b7c8d-9e0f-4a1b-8c3d-4e5f6a7b8c9d";
const TEAM: &str = "6b7c8d9e-0f1a-4b2c-9d4e-5f6a7b8c9d0e";
const POLICY: &str = "7c8d9e0f-1a2b-4c3d-8e5f-6a7b8c9d0e1f";
const RULE: &str = "8d9e0f1a-2b3c-4d4e-9f6a-7b8c9d0e1f2a";
const SCHEDULE: &str = "9e0f1a2b-3c4d-4e5f-8a7b-8c9d0e1f2a3b";
const LAYER: &str = "af1a2b3c-4d5e-4f6a-9b8c-9d0e1f2a3b4c";
const PAGE: &str = "b0c1d2e3-f4a5-4b6c-8d7e-8f9a0b1c2d3e";

/// The `ENCRYPTION_SECRET` Node's token below was encrypted under.
const SECRET: &str = "probe-secret";

/// A layer's rotation of one day, as `Recurring.toDatabase` keeps it.
fn node_rotation() -> Value {
    json!({
        "_type": "Recurring",
        "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}
    })
}

/// A layer's hours of 09:00 to 17:00 each day, as `RestrictionTimes.toDatabase` keeps them:
/// each time a moment of a day the hours do not read.
fn node_restriction() -> Value {
    json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Daily",
            "dayRestrictionTimes": {
                "startTime": {"_type": "DateTime", "value": "2026-01-05T09:00:00.000Z"},
                "endTime": {"_type": "DateTime", "value": "2026-01-05T17:00:00.000Z"}
            },
            "weeklyRestrictionTimes": []
        }
    })
}

/// The Twilio auth token of a project's config, and what `Encryption.encrypt` made of it
/// under [`SECRET`].
fn node_twilio_token() -> String {
    ["node", "auth", "token"].join("-")
}
const NODE_ENCRYPTED_TWILIO_TOKEN: &str = "U2FsdGVkX1/sZ3uIPyx7W5BeIWA+2KG0t/9MY4VQB2w=";

fn at(y: i32, m: u32, d: u32, h: u32) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Utc.with_ymd_and_hms(y, m, d, h, 0, 0)
        .single()
        .ok_or_else(|| "no such time".into())
}

/// A project, its people, an incident's states and severity, as Node's sign-up and project
/// creation write them.
async fn node_writes_a_project(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ('{ADA}', 'Ada Lovelace', 'ada@example.com', 'ada-lovelace-1a2b', 1, 'System', now(), now()),
                  ('{GRACE}', 'Grace Hopper', 'grace@example.com', 'grace-hopper-3c4d', 1, 'System', now(), now()),
                  ('{INVITED}', NULL, 'invited@example.com', 'invited-5e6f', 1, 'System', now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "incidentNumberPrefix", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{PROJECT}', 'Acme', 'acme-7a8b', 'INC-', 1, 'User', now(), now());
           INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order",
               "isCreatedState", "isAcknowledgedState", "isResolvedState", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{CREATED}', '{PROJECT}', 'Identified', 'identified', '#dc2626', 1, true, false, false, 1, 'System', now(), now()),
                  ('{RESOLVED}', '{PROJECT}', 'Resolved', 'resolved', '#16a34a', 3, false, false, true, 1, 'System', now(), now());
           INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{SEV1}', '{PROJECT}', 'Critical Incident', 'critical-incident', '#dc2626', 1, 1, 'System', now(), now());
           INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ('{TEAM}', '{PROJECT}', 'Owners', 'owners', 1, 'System', now(), now());
           INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation",
               "invitationAcceptedAt", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{TEAM}', '{PROJECT}', '{ADA}', true, now(), 1, 'User', now(), now()),
                  (gen_random_uuid(), '{TEAM}', '{PROJECT}', '{GRACE}', true, now(), 1, 'User', now() + interval '1 second', now()),
                  (gen_random_uuid(), '{TEAM}', '{PROJECT}', '{INVITED}', false, NULL, 1, 'User', now() + interval '2 seconds', now());"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// An incident, as `IncidentService.create` writes it: its number and prefix, the state it
/// was declared in, the status page it told, its owner, the line of its first state, and a
/// note.
async fn node_writes_an_incident(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
               "incidentNumberWithPrefix", "declaredAt", "rootCause", "isVisibleOnStatusPage",
               "statusPagesNotifiedOnCreation", "isPrivate", "version", "createdByActorType",
               "createdByUserId", "createdAt", "updatedAt")
           VALUES ('{INCIDENT}', '{PROJECT}', 'Checkout is down', 'Payments fail.', 'checkout-is-down',
               '{CREATED}', '{SEV1}', 7, 'INC-7', '2026-06-01T10:00:00Z', 'A bad deploy.', true,
               '["{PAGE}"]', false, 1, 'User', '{ADA}', '2026-06-01T10:00:00Z', '2026-06-01T10:00:00Z');
           INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJECT}', '{INCIDENT}', '{GRACE}', 1, 'User', now(), now());
           INSERT INTO "IncidentStateTimeline" ("_id", "projectId", "incidentId", "incidentStateId",
               "startsAt", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJECT}', '{INCIDENT}', '{CREATED}', '2026-06-01T10:00:00Z', 1,
               'User', '2026-06-01T10:00:00Z', '2026-06-01T10:00:00Z');
           INSERT INTO "IncidentInternalNote" ("_id", "projectId", "incidentId", "note", "postedAt",
               "version", "createdByActorType", "createdByUserId", "createdAt", "updatedAt")
           VALUES ('{NOTE}', '{PROJECT}', '{INCIDENT}', 'Rolled back.', '2026-06-01T10:05:00Z', 1, 'User',
               '{ADA}', '2026-06-01T10:05:00Z', '2026-06-01T10:05:00Z');"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn database(
) -> Result<Option<(ou_testkit::TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    Ok(ou_db_pg::testing::fresh_pool().await?)
}

#[tokio::test]
async fn an_incident_node_wrote_is_read_by_rust() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    node_writes_an_incident(&pool).await?;

    let store = PgIncidentsStore::new(pool.clone());
    let incident = store.get_incident(INCIDENT).await?.ok_or("no incident")?;
    assert_eq!(incident.title, "Checkout is down");
    assert_eq!(incident.description, "Payments fail.");
    assert_eq!(incident.current_incident_state_id, CREATED);
    assert_eq!(incident.incident_severity_id.as_deref(), Some(SEV1));
    assert_eq!(incident.incident_number, 7);
    assert_eq!(incident.incident_number_with_prefix, "INC-7");
    assert_eq!(incident.declared_at, Some(at(2026, 6, 1, 10)?));
    assert_eq!(incident.root_cause.as_deref(), Some("A bad deploy."));
    assert!(incident.is_visible_on_status_page);
    assert_eq!(incident.status_pages_notified_on_creation, [PAGE]);
    assert_eq!(
        incident.privacy,
        PrivacyScope {
            is_private: false,
            owner_user_ids: vec![GRACE.to_string()],
            owner_team_ids: Vec::new(),
        }
    );
    let listed: Vec<String> = store
        .list_incidents(PROJECT)
        .await?
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(listed, [INCIDENT]);

    let states = store
        .list_states(PROJECT, StateTimelineRecordKind::Incident)
        .await?;
    let names: Vec<(&str, bool, bool)> = states
        .iter()
        .map(|s| (s.name.as_str(), s.is_created_state, s.is_resolved_state))
        .collect();
    assert_eq!(
        names,
        [("Identified", true, false), ("Resolved", false, true)]
    );
    let lines = store
        .list_timeline_rows(StateTimelineRecordKind::Incident, INCIDENT)
        .await?;
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].state_id, CREATED);
    assert_eq!(lines[0].starts_at, at(2026, 6, 1, 10)?);

    let note = store
        .get_note(NoteKind::IncidentInternalNote, NOTE)
        .await?
        .ok_or("no note")?;
    assert_eq!(note.note, "Rolled back.");
    assert_eq!(note.parent_id, INCIDENT);

    // An incident that told no status page as it was declared has none in the column.
    sqlx::query(r#"UPDATE "Incident" SET "statusPagesNotifiedOnCreation" = NULL WHERE "_id" = $1"#)
        .bind(INCIDENT.parse::<uuid::Uuid>()?)
        .execute(&pool)
        .await?;
    let incident = store.get_incident(INCIDENT).await?.ok_or("no incident")?;
    assert!(incident.status_pages_notified_on_creation.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_incident_rust_writes_is_what_node_reads() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    let store = PgIncidentsStore::new(pool.clone());
    let mut incident = ou_domain_incidents::state::IncidentRecord {
        id: INCIDENT.to_string(),
        project_id: PROJECT.to_string(),
        title: "Checkout is down".to_string(),
        description: "Payments fail.".to_string(),
        current_incident_state_id: CREATED.to_string(),
        incident_severity_id: Some(SEV1.to_string()),
        incident_number: 7,
        incident_number_with_prefix: "INC-7".to_string(),
        declared_at: Some(at(2026, 6, 1, 10)?),
        created_at: at(2026, 6, 1, 10)?,
        root_cause: None,
        postmortem_note: String::new(),
        postmortem_attachment_ids: Vec::new(),
        monitor_ids: Vec::new(),
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        status_page_ids: Vec::new(),
        status_pages_notified_on_creation: Vec::new(),
        privacy: PrivacyScope {
            is_private: true,
            owner_user_ids: vec![ADA.to_string(), GRACE.to_string()],
            owner_team_ids: vec![TEAM.to_string()],
        },
        is_visible_on_status_page: true,
    };
    store.upsert_incident(incident.clone()).await?;

    // The columns Node's `Incident` entity reads, as its service writes them.
    let row = sqlx::query(
        r#"SELECT "projectId"::text AS project, "title", "slug", "currentIncidentStateId"::text AS state,
               "incidentSeverityId"::text AS severity, "incidentNumber", "incidentNumberWithPrefix",
               "declaredAt", "isPrivate", "isVisibleOnStatusPage", "version", "createdByActorType",
               "deletedAt" IS NULL AS live
           FROM "Incident" WHERE "_id" = $1::uuid"#,
    )
    .bind(INCIDENT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("project")?, PROJECT);
    // `Slug.getSlug`: the title's words and a number of its own.
    let slug: String = row.try_get("slug")?;
    let number = slug
        .strip_prefix("checkout-is-down-")
        .ok_or("not the title's slug")?;
    assert!(!number.is_empty() && number.chars().all(|c| c.is_ascii_digit()));
    assert_eq!(row.try_get::<String, _>("state")?, CREATED);
    assert_eq!(row.try_get::<String, _>("severity")?, SEV1);
    assert_eq!(row.try_get::<i32, _>("incidentNumber")?, 7);
    assert_eq!(
        row.try_get::<String, _>("incidentNumberWithPrefix")?,
        "INC-7"
    );
    assert_eq!(
        row.try_get::<DateTime<Utc>, _>("declaredAt")?,
        at(2026, 6, 1, 10)?
    );
    assert!(row.try_get::<bool, _>("isPrivate")?);
    assert!(row.try_get::<bool, _>("isVisibleOnStatusPage")?);
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    assert_eq!(row.try_get::<String, _>("createdByActorType")?, "System");
    assert!(row.try_get::<bool, _>("live")?);
    // Its owners are rows of their own, as `IncidentOwnerUser` and `IncidentOwnerTeam` keep
    // them, in the order they were named.
    let users: Vec<String> = sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "IncidentOwnerUser" WHERE "incidentId" = $1::uuid
           AND "projectId" = $2::uuid AND "deletedAt" IS NULL ORDER BY "createdAt""#,
    )
    .bind(INCIDENT)
    .bind(PROJECT)
    .fetch_all(&pool)
    .await?;
    assert_eq!(users, [ADA, GRACE]);
    let teams: Vec<String> = sqlx::query_scalar(
        r#"SELECT "teamId"::text FROM "IncidentOwnerTeam" WHERE "incidentId" = $1::uuid
           AND "deletedAt" IS NULL"#,
    )
    .bind(INCIDENT)
    .fetch_all(&pool)
    .await?;
    assert_eq!(teams, [TEAM]);

    // Written again, it is the next version of the same row, and an owner left out is gone.
    incident.title = "Checkout is slow".to_string();
    incident.privacy.owner_user_ids = vec![GRACE.to_string()];
    store.upsert_incident(incident).await?;
    let (title, version): (String, i32) =
        sqlx::query_as(r#"SELECT "title", "version" FROM "Incident" WHERE "_id" = $1::uuid"#)
            .bind(INCIDENT)
            .fetch_one(&pool)
            .await?;
    assert_eq!((title.as_str(), version), ("Checkout is slow", 2));
    let users: Vec<String> = sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "IncidentOwnerUser" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(INCIDENT)
    .fetch_all(&pool)
    .await?;
    assert_eq!(users, [GRACE]);
    Ok(())
}

/// A write Node's tables refuse is refused: an incident with no severity is told so, as Node's
/// required-field check tells it, and one in a project that is not there is not written.
#[tokio::test]
async fn an_incident_node_s_tables_refuse_is_not_written() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    let store = PgIncidentsStore::new(pool.clone());
    let incident = ou_domain_incidents::state::IncidentRecord {
        id: INCIDENT.to_string(),
        project_id: PROJECT.to_string(),
        title: "Checkout is down".to_string(),
        description: String::new(),
        current_incident_state_id: CREATED.to_string(),
        incident_severity_id: None,
        incident_number: 1,
        incident_number_with_prefix: "INC-1".to_string(),
        declared_at: None,
        created_at: at(2026, 6, 1, 10)?,
        root_cause: None,
        postmortem_note: String::new(),
        postmortem_attachment_ids: Vec::new(),
        monitor_ids: Vec::new(),
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        status_page_ids: Vec::new(),
        status_pages_notified_on_creation: Vec::new(),
        privacy: PrivacyScope::default(),
        is_visible_on_status_page: true,
    };
    assert_eq!(
        store.upsert_incident(incident.clone()).await,
        Err(DomainError::BadData(
            "incidentSeverityId is required. Fill in incidentSeverityId, then try again."
                .to_string()
        ))
    );
    let elsewhere = ou_domain_incidents::state::IncidentRecord {
        project_id: "0c9f6a52-2c3d-4e5f-8a6b-7c8d9e0f1a2b".to_string(),
        incident_severity_id: Some(SEV1.to_string()),
        ..incident
    };
    assert_eq!(
        store.upsert_incident(elsewhere).await,
        Err(DomainError::ServiceUnavailable(
            ou_domain_incidents::pg::STORE_UNAVAILABLE_MESSAGE.to_string()
        ))
    );
    assert!(store.get_incident(INCIDENT).await?.is_none());
    Ok(())
}

fn schedule_record() -> Result<OnCallScheduleRecord, Box<dyn std::error::Error>> {
    let start = at(2026, 6, 1, 0)?;
    Ok(OnCallScheduleRecord {
        id: SCHEDULE.to_string(),
        project_id: PROJECT.to_string(),
        name: "Primary".to_string(),
        timezone: Some("UTC".to_string()),
        layers: vec![StoredScheduleLayer {
            id: LAYER.to_string(),
            name: "Weekdays".to_string(),
            order: 1,
            config: LayerConfig {
                start_date_time_of_layer: start,
                hand_off_time: start,
                rotation: RotationInterval::new(RotationUnit::Day, 1),
                restriction_times: RestrictionTimes {
                    restriction_type: RestrictionType::Daily,
                    day_restriction_times: Some(DailyRestriction {
                        start_time: WallClockTime::new(9, 0, 0),
                        end_time: WallClockTime::new(17, 0, 0),
                    }),
                    weekly_restriction_times: Vec::new(),
                },
                timezone: None,
            },
            layer_users: vec![
                StoredScheduleLayerUser {
                    id: "b01a2b3c-4d5e-4f6a-8b7c-8d9e0f1a2b3c".to_string(),
                    user_id: ADA.to_string(),
                    order: 1,
                },
                StoredScheduleLayerUser {
                    id: "b02a2b3c-4d5e-4f6a-8b7c-8d9e0f1a2b3c".to_string(),
                    user_id: GRACE.to_string(),
                    order: 2,
                },
            ],
            holiday_calendar_id: None,
        }],
        owner_team_ids: Vec::new(),
        covers_only_active_hours: false,
        roster_off_hours_until: None,
        ..OnCallScheduleRecord::default()
    })
}

#[tokio::test]
async fn a_schedule_node_wrote_is_read_by_rust_and_rust_s_is_node_s() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    // OnCallDutyPolicyScheduleLayerService.create: its rotation and hours as their database
    // transformers keep them, and its people in their order.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{SCHEDULE}', '{PROJECT}', 'Primary', 'primary', 'UTC', 1, 'User', now(), now())"#
    )))
    .execute(&pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{LAYER}', '{PROJECT}', '{SCHEDULE}', 'Weekdays', 1, '2026-06-01T00:00:00Z',
               '2026-06-01T00:00:00Z', $1, $2, 1, 'User', now(), now())"#
    )))
    .bind(node_rotation())
    .bind(node_restriction())
    .execute(&pool)
    .await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ('b01a2b3c-4d5e-4f6a-8b7c-8d9e0f1a2b3c', '{PROJECT}', '{SCHEDULE}', '{LAYER}', '{ADA}', 1, 1, 'User', now(), now()),
                  ('b02a2b3c-4d5e-4f6a-8b7c-8d9e0f1a2b3c', '{PROJECT}', '{SCHEDULE}', '{LAYER}', '{GRACE}', 2, 1, 'User', now(), now());"#
    )))
    .execute(&pool)
    .await?;

    let store = PgOnCallStore::new(pool.clone(), SECRET.to_string(), None);
    let read = store.get_schedule(SCHEDULE).await?.ok_or("no schedule")?;
    let expected = schedule_record()?;
    assert_eq!(read.layers.len(), 1);
    // A layer is on its schedule's clock: Node keeps no zone of a layer's own.
    let mut on_its_schedule_s_clock = expected.layers[0].config.clone();
    on_its_schedule_s_clock.timezone = Some("UTC".to_string());
    assert_eq!(read.layers[0].config, on_its_schedule_s_clock);
    assert_eq!(read.layers[0].layer_users, expected.layers[0].layer_users);
    assert_eq!(read.timezone.as_deref(), Some("UTC"));

    // What Rust writes is what Node's transformers read back.
    sqlx::query(r#"DELETE FROM "OnCallDutyPolicyScheduleLayerUser""#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "OnCallDutyPolicyScheduleLayer""#)
        .execute(&pool)
        .await?;
    store.upsert_schedule(expected).await?;
    let (rotation, restriction): (Value, Value) = sqlx::query_as(
        r#"SELECT "rotation", "restrictionTimes" FROM "OnCallDutyPolicyScheduleLayer"
           WHERE "_id" = $1::uuid"#,
    )
    .bind(LAYER)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rotation, node_rotation());
    assert_eq!(restriction, node_restriction());
    let people: Vec<(String, i32)> = sqlx::query_as(
        r#"SELECT "userId"::text, "order" FROM "OnCallDutyPolicyScheduleLayerUser"
           WHERE "onCallDutyPolicyScheduleLayerId" = $1::uuid ORDER BY "order""#,
    )
    .bind(LAYER)
    .fetch_all(&pool)
    .await?;
    assert_eq!(people, [(ADA.to_string(), 1), (GRACE.to_string(), 2)]);
    Ok(())
}

#[tokio::test]
async fn a_project_s_members_are_its_teams_members_invited_ones_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    let store = PgOnCallStore::new(pool.clone(), SECRET.to_string(), None);
    let stranger = "c0ffee00-0000-4000-8000-000000000000".to_string();
    let asked = [
        ADA.to_uppercase(),
        GRACE.to_string(),
        INVITED.to_string(),
        stranger,
    ];
    let members = store.find_project_member_ids(PROJECT, &asked).await?;
    let expected: std::collections::HashSet<String> = [ADA, GRACE, INVITED]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(members, expected);
    // A team lists who accepted.
    let team = store.get_team(TEAM).await?.ok_or("no team")?;
    assert_eq!(team.member_user_ids, [ADA, GRACE]);
    // A member removed (`TeamMemberService.deleteBy` deletes the row) is a member no more.
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1::uuid"#)
        .bind(GRACE)
        .execute(&pool)
        .await?;
    let members = store.find_project_member_ids(PROJECT, &asked).await?;
    assert!(!members.contains(GRACE));
    Ok(())
}

#[tokio::test]
async fn a_policy_and_its_rule_node_wrote_are_read_by_rust() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug",
               "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{POLICY}', '{PROJECT}', 'Payments', 'payments', true, 2, 1, 'User', now(), now());
           INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId",
               "name", "order", "escalateAfterInMinutes", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{RULE}', '{PROJECT}', '{POLICY}', 'First', 1, 15, 1, 'User', now(), now());
           INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "userId", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJECT}', '{POLICY}', '{RULE}', '{ADA}', 1, 'User', now(), now());
           INSERT INTO "OnCallDutyPolicyEscalationRuleTeam" ("_id", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "teamId", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJECT}', '{POLICY}', '{RULE}', '{TEAM}', 1, 'User', now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let store = PgOnCallStore::new(pool.clone(), SECRET.to_string(), None);
    let policy = store.get_policy(POLICY).await?.ok_or("no policy")?;
    assert_eq!(policy.name, "Payments");
    assert!(policy.repeat_policy_if_no_one_acknowledges);
    assert_eq!(policy.repeat_policy_if_no_one_acknowledges_no_of_times, 2);
    let rules = store.list_escalation_rules(POLICY).await?;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].order, 1);
    assert_eq!(rules[0].escalate_after_in_minutes, 15);
    assert_eq!(rules[0].user_ids, [ADA]);
    assert_eq!(rules[0].team_ids, [TEAM]);
    Ok(())
}

#[tokio::test]
async fn a_project_s_twilio_config_node_wrote_is_an_account_rust_signs_with() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    let sid = format!("A{}{}", "C", "1".repeat(32));
    // ProjectCallSMSConfigService.create, its token encrypted by its column.
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), $1::uuid, 'Twilio', 'twilio', $2, $3, '+14155550100', 1,
               'User', now(), now())"#,
    )
    .bind(PROJECT)
    .bind(&sid)
    .bind(NODE_ENCRYPTED_TWILIO_TOKEN)
    .execute(&pool)
    .await?;
    let accounts = PgTwilioAccounts::new(
        pool.clone(),
        SECRET.to_string(),
        None,
        ServerTwilioEnvironment::default(),
    );
    let found = accounts.project_accounts(PROJECT).await?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].account_sid, sid);
    assert_eq!(found[0].auth_token, node_twilio_token());
    Ok(())
}

const MAINTENANCE: &str = "c1d2e3f4-a5b6-4c7d-8e9f-0a1b2c3d4e5f";
const SCHEDULED: &str = "c2d3e4f5-a6b7-4c8d-9e0f-1a2b3c4d5e6f";
const ONGOING: &str = "c3d4e5f6-a7b8-4c9d-8e1f-2a3b4c5d6e7f";
const COMPLETED: &str = "c4d5e6f7-a8b9-4cad-9e2f-3a4b5c6d7e8f";
const POSTPONED: &str = "c5d6e7f8-a9ba-4cbd-8e3f-4a5b6c7d8e9f";
const LINE: &str = "c6d7e8f9-aabb-4ccd-9e4f-5a6b7c8d9eaf";
const ALERT: &str = "d1e2f3a4-b5c6-4d7e-8f9a-0b1c2d3e4f5a";
const ALERT_CREATED: &str = "d2e3f4a5-b6c7-4d8e-9f0a-1b2c3d4e5f6a";
const ALERT_SEV: &str = "d3e4f5a6-b7c8-4d9e-8f1a-2b3c4d5e6f7a";
const INCIDENT_EPISODE: &str = "d4e5f6a7-b8c9-4dae-9f2a-3b4c5d6e7f8a";
const ALERT_EPISODE: &str = "d5e6f7a8-b9ca-4dbe-8f3a-4b5c6d7e8f9a";

/// A feed item of a state change, as the state timeline writes one.
fn state_change(
    id: &str,
    record_kind: &str,
    record_id: &str,
) -> Result<FeedItemRecord, Box<dyn std::error::Error>> {
    Ok(FeedItemRecord {
        id: id.to_string(),
        project_id: PROJECT.to_string(),
        record_kind: record_kind.to_string(),
        record_id: record_id.to_string(),
        feed_info_in_markdown: "Moved on.".to_string(),
        user_id: None,
        event_type: "StateChanged".to_string(),
        created_at: at(2026, 6, 2, 2)?,
    })
}

/// A maintenance event's states and lines are Node's (`ScheduledMaintenanceState`: scheduled
/// is where it starts, ongoing where it is worked on), and each record's feed is a table of its
/// own, a state change in that table's words.
#[tokio::test]
async fn a_maintenance_event_s_states_and_lines_and_every_feed_are_node_s() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    // ScheduledMaintenanceStateService and ScheduledMaintenanceService.create, an alert and
    // the episodes their services write.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order",
               "isScheduledState", "isOngoingState", "isResolvedState", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ('{SCHEDULED}', '{PROJECT}', 'Scheduled', 'scheduled', '#6b7280', 1, true, false, false, 1, 'System', now(), now()),
                  ('{ONGOING}', '{PROJECT}', 'Ongoing', 'ongoing', '#f59e0b', 2, false, true, false, 1, 'System', now(), now()),
                  ('{COMPLETED}', '{PROJECT}', 'Completed', 'completed', '#16a34a', 3, false, false, true, 1, 'System', now(), now());
           INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug",
               "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ('{MAINTENANCE}', '{PROJECT}', 'Database upgrade', 'database-upgrade', '{SCHEDULED}',
               '2026-06-02T01:00:00Z', '2026-06-02T03:00:00Z', 1, 'User', now(), now());
           INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ALERT_CREATED}', '{PROJECT}', 'Created', '#dc2626', 1, true, 1, 'System', now(), now());
           INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ALERT_SEV}', '{PROJECT}', 'High', 'high', '#dc2626', 1, 1, 'System', now(), now());
           INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ALERT}', '{PROJECT}', 'CPU is high', '{ALERT_CREATED}', '{ALERT_SEV}', 1, 'System', now(), now());
           INSERT INTO "IncidentEpisode" ("_id", "projectId", "title", "currentIncidentStateId", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INCIDENT_EPISODE}', '{PROJECT}', 'Checkout outage', '{CREATED}', 1, 'System', now(), now());
           INSERT INTO "AlertEpisode" ("_id", "projectId", "title", "currentAlertStateId", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ALERT_EPISODE}', '{PROJECT}', 'CPU storm', '{ALERT_CREATED}', 1, 'System', now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let store = PgIncidentsStore::new(pool.clone());
    let kind = StateTimelineRecordKind::ScheduledMaintenance;
    let states = store.list_states(PROJECT, kind).await?;
    let read: Vec<(&str, bool, bool, bool)> = states
        .iter()
        .map(|s| {
            (
                s.name.as_str(),
                s.is_created_state,
                s.is_acknowledged_state,
                s.is_resolved_state,
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            ("Scheduled", true, false, false),
            ("Ongoing", false, true, false),
            ("Completed", false, false, true)
        ]
    );
    // A state Rust adds comes last, with a slug of its name.
    store
        .upsert_state(
            kind,
            StateDefinition {
                id: POSTPONED.to_string(),
                project_id: PROJECT.to_string(),
                name: "Postponed".to_string(),
                order: None,
                is_created_state: false,
                is_acknowledged_state: false,
                is_resolved_state: false,
            },
        )
        .await?;
    let (slug, order): (String, i16) = sqlx::query_as(
        r#"SELECT "slug", "order" FROM "ScheduledMaintenanceState" WHERE "_id" = $1::uuid"#,
    )
    .bind(POSTPONED)
    .fetch_one(&pool)
    .await?;
    // `Slug.getSlug`: its name's words and a number of its own.
    let number = slug
        .strip_prefix("postponed-")
        .ok_or("not the name's slug")?;
    assert!(!number.is_empty() && number.chars().all(|c| c.is_ascii_digit()));
    assert_eq!(order, 4);

    // Its lines, and the state it is in, in Node's columns.
    store
        .save_timeline_row(StateTimelineRow {
            id: LINE.to_string(),
            project_id: PROJECT.to_string(),
            record_kind: kind,
            record_id: MAINTENANCE.to_string(),
            state_id: ONGOING.to_string(),
            state_name: String::new(),
            is_created_state: false,
            is_resolved_state: false,
            starts_at: at(2026, 6, 2, 1)?,
            ends_at: None,
            deleted_at: None,
        })
        .await?;
    store
        .set_record_current_state(kind, MAINTENANCE, ONGOING, None)
        .await?;
    let lines = store.list_timeline_rows(kind, MAINTENANCE).await?;
    let lines: Vec<(&str, DateTime<Utc>)> = lines
        .iter()
        .map(|line| (line.state_name.as_str(), line.starts_at))
        .collect();
    assert_eq!(lines, [("Ongoing", at(2026, 6, 2, 1)?)]);
    let current: String = sqlx::query_scalar(
        r#"SELECT "currentScheduledMaintenanceStateId"::text FROM "ScheduledMaintenance"
           WHERE "_id" = $1::uuid"#,
    )
    .bind(MAINTENANCE)
    .fetch_one(&pool)
    .await?;
    assert_eq!(current, ONGOING);
    assert!(store.delete_timeline_row(kind, MAINTENANCE, LINE).await?);

    // Each record's feed, a state change in its own words, read back as a state change.
    let feeds = [
        (
            "ScheduledMaintenance",
            MAINTENANCE,
            "ScheduledMaintenanceFeed",
            "scheduledMaintenanceId",
            "scheduledMaintenanceFeedEventType",
            "ScheduledMaintenanceStateChanged",
        ),
        (
            "alert",
            ALERT,
            "AlertFeed",
            "alertId",
            "alertFeedEventType",
            "AlertStateChanged",
        ),
        (
            "Incident Episode",
            INCIDENT_EPISODE,
            "IncidentEpisodeFeed",
            "incidentEpisodeId",
            "incidentEpisodeFeedEventType",
            "EpisodeStateChanged",
        ),
        (
            "alert-episode",
            ALERT_EPISODE,
            "AlertEpisodeFeed",
            "alertEpisodeId",
            "alertEpisodeFeedEventType",
            "EpisodeStateChanged",
        ),
    ];
    for (n, (record_kind, record_id, table, record, event, words)) in feeds.into_iter().enumerate()
    {
        let id = format!("e{n}111111-1111-4111-8111-111111111111");
        store
            .append_feed_items(vec![state_change(&id, record_kind, record_id)?])
            .await?;
        let stored: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{event}" FROM "{table}" WHERE "{record}" = $1::uuid"#
        )))
        .bind(record_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, words);
        let listed = store.list_feed_items(record_kind, record_id).await?;
        let listed: Vec<(&str, &str)> = listed
            .iter()
            .map(|item| (item.id.as_str(), item.event_type.as_str()))
            .collect();
        assert_eq!(listed, [(id.as_str(), "StateChanged")]);
    }
    // A record with no feed is refused, and nothing of its batch is written.
    let refused = store
        .append_feed_items(vec![
            state_change("e9111111-1111-4111-8111-111111111111", "Alert", ALERT)?,
            state_change("e9222222-2222-4222-8222-222222222222", "Monitor", ALERT)?,
        ])
        .await;
    assert_eq!(
        refused,
        Err(DomainError::BadData("Monitor has no feed.".to_string()))
    );
    assert_eq!(store.list_feed_items("Alert", ALERT).await?.len(), 1);
    Ok(())
}

const ITEM_1: &str = "f1a2b3c4-d5e6-4f7a-8b9c-0d1e2f3a4b5c";
const ITEM_2: &str = "f2a3b4c5-d6e7-4f8a-9b0c-1d2e3f4a5b6c";
const ITEM_3: &str = "f3a4b5c6-d7e8-4f9a-8b1c-2d3e4f5a6b7c";
const CALL: &str = "f4a5b6c7-d8e9-4fab-9b2c-3d4e5f6a7b8c";
const PUBLIC_NOTE: &str = "f5a6b7c8-d9ea-4fbb-8b3c-4d5e6f7a8b9c";

/// The posts of what OneUptime AI read in a call, as `CallSummaryPosts.toValue` keeps them
/// (run under jest in `packages/Common`): a Slack message it can take back, a Microsoft
/// Teams message whose id the workspace did not give, and a reading posted only to the feed.
fn node_call_posts() -> Value {
    json!({"posts": [
        {"postedAt": "2026-06-01T10:30:00.000Z", "feedId": "f1000000-0000-4000-8000-000000000001",
         "messages": [
            {"workspaceType": "Slack", "channelId": "C024BE91L", "messageId": "1717236600.000100", "channelName": "#inc-7"},
            {"workspaceType": "MicrosoftTeams", "channelId": "19:abc@thread.tacv2", "messageId": "", "teamId": "team-1"}
         ]},
        {"postedAt": "2026-06-01T10:40:00.000Z", "feedId": "f1000000-0000-4000-8000-000000000002", "messages": []}
    ]})
}

async fn call_columns(
    pool: &PgPool,
) -> Result<(Option<String>, Option<Value>, Option<Value>), Box<dyn std::error::Error>> {
    Ok(sqlx::query_as(
        r#"SELECT "callSummaryStatus", "callSummary", "callSummaryPosts" FROM "IncidentVideoCall"
           WHERE "_id" = $1::uuid"#,
    )
    .bind(CALL)
    .fetch_one(pool)
    .await?)
}

/// An incident's action items, calls and public note approvals are kept as Node keeps them.
#[tokio::test]
async fn an_incident_s_action_items_calls_and_approvals_are_node_s() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    node_writes_an_incident(&pool).await?;
    let store = PgIncidentsStore::new(pool.clone());

    // A due date is a moment, or a day - its start, in UTC - and a blank one is none.
    let item = |id: &str, due: &str| PostmortemActionItemRecord {
        id: id.to_string(),
        project_id: PROJECT.to_string(),
        incident_id: INCIDENT.to_string(),
        title: "Add a canary".to_string(),
        due_date: Some(due.to_string()),
        is_completed: false,
    };
    store
        .upsert_action_item(item(ITEM_1, "2026-06-10T15:30:00+02:00"))
        .await?;
    store.upsert_action_item(item(ITEM_2, "2026-06-11")).await?;
    store.upsert_action_item(item(ITEM_3, "  ")).await?;
    let due: Vec<Option<String>> = store
        .list_action_items(INCIDENT)
        .await?
        .into_iter()
        .map(|item| item.due_date)
        .collect();
    assert_eq!(
        due,
        [
            Some("2026-06-10T13:30:00+00:00".to_string()),
            Some("2026-06-11T00:00:00+00:00".to_string()),
            None
        ]
    );
    assert_eq!(
        store.upsert_action_item(item(ITEM_3, "next week")).await,
        Err(DomainError::BadData(
            "\"next week\" is not a valid due date.".to_string()
        ))
    );

    // A call OneUptime AI is reading, and where it posted what it read before.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "projectId", "incidentId", "provider", "title",
               "joinUrl", "transcript", "transcriptSource", "callSummaryStatus", "callSummaryPosts",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{CALL}', '{PROJECT}', '{INCIDENT}', 'Zoom', 'Bridge', 'https://zoom.example/j/1',
               'Ada: it is the deploy.', 'Upload', 'Pending', $1, 1, 'User', now(), now())"#
    )))
    .bind(node_call_posts())
    .execute(&pool)
    .await?;
    let call = store.get_video_call(CALL).await?.ok_or("no call")?;
    assert_eq!(call.call_summary_status, CallSummaryStatus::Running);
    assert_eq!(call.posted_channel_names, ["#inc-7"]);
    assert_eq!(call.undeletable_channel_names, ["19:abc@thread.tacv2"]);
    // Written back as it is, the posts are Node's, every id kept.
    store.upsert_video_call(call.clone()).await?;
    let (status, _, posts) = call_columns(&pool).await?;
    assert_eq!(status.as_deref(), Some("Pending"));
    assert_eq!(posts, Some(node_call_posts()));

    // Its transcript taken away, the message OneUptime can take back goes with the reading
    // only the feed had; the one it cannot take back stays.
    let mut removed = call.clone();
    removed.transcript = None;
    removed.transcript_source = None;
    removed.posted_channel_names.clear();
    removed.call_summary_status = CallSummaryStatus::Failed;
    removed.call_summary_text = Some("They rolled back.".to_string());
    removed.suggested_root_cause = None;
    store.upsert_video_call(removed.clone()).await?;
    let (status, summary, posts) = call_columns(&pool).await?;
    assert_eq!(status.as_deref(), Some("Failed"));
    // A summary with no cause is one where the call did not say enough.
    assert_eq!(
        summary
            .as_ref()
            .and_then(|s| s.pointer("/rootCause/outcome")),
        Some(&json!("NotEnoughDiscussion"))
    );
    assert_eq!(
        posts,
        Some(json!({"posts": [
            {"postedAt": "2026-06-01T10:30:00.000Z", "feedId": "f1000000-0000-4000-8000-000000000001",
             "messages": [{"workspaceType": "MicrosoftTeams", "channelId": "19:abc@thread.tacv2",
                 "messageId": "", "teamId": "team-1"}]}
        ]}))
    );
    let read = store.get_video_call(CALL).await?.ok_or("no call")?;
    assert_eq!(read.call_summary_status, CallSummaryStatus::Failed);
    assert_eq!(read.call_summary_text.as_deref(), Some("They rolled back."));
    assert_eq!(read.suggested_root_cause, None);
    assert!(read.posted_channel_names.is_empty());
    // Read again, it is pending as Node words it; with no post left, it keeps none.
    removed.call_summary_status = CallSummaryStatus::Running;
    removed.undeletable_channel_names.clear();
    store.upsert_video_call(removed).await?;
    let (status, _, posts) = call_columns(&pool).await?;
    assert_eq!((status.as_deref(), posts), (Some("Pending"), None));

    // Only a public note is approved.
    let step = |order: u32, name: &str, user: &str| PublicNoteApprovalPolicyStep {
        order,
        name: name.to_string(),
        approver_user_ids: vec![user.to_string()],
        approver_team_ids: Vec::new(),
    };
    let policy = PublicNoteApprovalPolicy {
        project_id: PROJECT.to_string(),
        is_enabled: true,
        steps: vec![step(1, "Comms", ADA), step(2, "Legal", GRACE)],
    };
    let only_public = Err(DomainError::BadData(
        "Only public notes are approved.".to_string(),
    ));
    assert_eq!(
        store
            .upsert_approval_policy(NoteKind::IncidentInternalNote, policy.clone())
            .await,
        only_public
    );
    store
        .upsert_approval_policy(NoteKind::IncidentPublicNote, policy)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "IncidentPublicNote" ("_id", "projectId", "incidentId", "note", "isPublished",
               "approvalStatus", "version", "createdByActorType", "createdByUserId", "createdAt", "updatedAt")
           VALUES ('{PUBLIC_NOTE}', '{PROJECT}', '{INCIDENT}', 'We are on it.', false, 'WaitingForApproval',
               1, 'User', '{INVITED}', now(), now())"#
    )))
    .execute(&pool)
    .await?;
    let decided = |order: u32,
                   status: &str,
                   user: &str,
                   text: &str,
                   hour: u32|
     -> Result<PublicNoteApprovalStepRecord, Box<dyn std::error::Error>> {
        Ok(PublicNoteApprovalStepRecord {
            order,
            status: status.to_string(),
            decided_by_user_id: Some(user.to_string()),
            text: Some(text.to_string()),
            decided_at: Some(at(2026, 6, 1, hour)?),
        })
    };
    let mut request = PublicNoteApprovalRequestRecord {
        id: PUBLIC_NOTE.to_string(),
        project_id: PROJECT.to_string(),
        note_kind: NoteKind::IncidentInternalNote,
        note_id: PUBLIC_NOTE.to_string(),
        status: PublicNoteApprovalStatus::Rejected,
        current_step_order: 2,
        step_records: vec![
            decided(1, "Rejected", ADA, "Not yet.", 11)?,
            decided(1, "Approved", ADA, "Fine now.", 12)?,
            decided(2, "Rejected", GRACE, "Not our words.", 13)?,
        ],
        submitted_by_user_id: Some(INVITED.to_string()),
    };
    assert_eq!(
        store.upsert_approval_request(request.clone()).await,
        only_public
    );
    // Rejected again: Node keeps the round since the note was sent again, which ends in the
    // last rejection.
    request.note_kind = NoteKind::IncidentPublicNote;
    store.upsert_approval_request(request).await?;
    let read = store
        .get_approval_request(NoteKind::IncidentPublicNote, PUBLIC_NOTE)
        .await?
        .ok_or("no request")?;
    assert_eq!(read.status, PublicNoteApprovalStatus::Rejected);
    let records: Vec<(u32, &str, Option<&str>)> = read
        .step_records
        .iter()
        .map(|r| (r.order, r.status.as_str(), r.text.as_deref()))
        .collect();
    assert_eq!(
        records,
        [
            (1, "Approved", Some("Fine now.")),
            (2, "Rejected", Some("Not our words."))
        ]
    );
    Ok(())
}

const MONITOR: &str = "a7b8c9d0-e1f2-4a3b-8c4d-5e6f7a8b9c0d";
const NODE_MONITOR: &str = "a8b9c0d1-e2f3-4a4b-9c5d-6e7f8a9b0c1d";

/// What a monitor's criteria say an incident is declared with, read from Node's criteria, and
/// written as Node's reader takes them (`MonitorSteps.fromJSON` reads the policies and the
/// severity Rust writes, under jest in `packages/Common`).
#[tokio::test]
async fn a_monitor_s_criteria_name_its_policies_and_severity_as_node_s_do() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    let fixture: Value =
        serde_json::from_str(include_str!("../../fixtures/node_monitor_steps.json"))?;
    // MonitorService.create, with the criteria the Dashboard gives an API monitor.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority",
               "isOperationalState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('a1000000-0000-4000-8000-000000000001', '{PROJECT}', 'Operational', 'operational',
               '#16a34a', 1, true, 1, 'System', now(), now());
           "#
    )))
    .execute(&pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "monitorSteps",
               "currentMonitorStatusId", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{NODE_MONITOR}', '{PROJECT}', 'Checkout API', 'checkout-api', 'API', $1,
               'a1000000-0000-4000-8000-000000000001', 1, 'User', now(), now())"#
    )))
    .bind(&fixture["monitorSteps"])
    .execute(&pool)
    .await?;
    let store = PgIncidentsStore::new(pool.clone());
    store
        .upsert_monitor(MonitorSummary {
            id: MONITOR.to_string(),
            project_id: PROJECT.to_string(),
            name: "Payments API".to_string(),
            monitor_type: "API".to_string(),
            status_page_ids: Vec::new(),
            on_call_policy_ids: vec![POLICY.to_uppercase()],
            default_severity_id: Some(SEV1.to_string()),
            monitor_group_ids: Vec::new(),
            monitor_steps: None,
        })
        .await?;
    let listed = store.list_monitors(PROJECT).await?;
    let read: Vec<(&str, &[String], Option<&str>)> = listed
        .iter()
        .map(|m| {
            (
                m.name.as_str(),
                m.on_call_policy_ids.as_slice(),
                m.default_severity_id.as_deref(),
            )
        })
        .collect();
    let policies = [POLICY.to_string()];
    assert_eq!(
        read,
        [
            ("Checkout API", &policies[..], Some(SEV1)),
            ("Payments API", &policies[..], Some(SEV1))
        ]
    );
    // What Node's reader asks of the criteria Rust writes.
    let steps: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1::uuid"#)
            .bind(MONITOR)
            .fetch_one(&pool)
            .await?;
    let criteria = steps
        .pointer("/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value")
        .ok_or("no criteria")?;
    assert_eq!(criteria["filterCondition"], "Any");
    assert_eq!(criteria["filters"], json!([]));
    assert_eq!(
        criteria["incidents"][0]["onCallPolicyIds"],
        json!([{"_type": "ObjectID", "value": POLICY}])
    );
    assert_eq!(
        criteria["incidents"][0]["incidentSeverityId"],
        json!({"_type": "ObjectID", "value": SEV1})
    );

    // A policy that is no id makes no criteria Node could read: nothing is written.
    let refused = store
        .upsert_monitor(MonitorSummary {
            id: MONITOR.to_string(),
            project_id: PROJECT.to_string(),
            name: "Payments API".to_string(),
            monitor_type: "API".to_string(),
            status_page_ids: Vec::new(),
            on_call_policy_ids: vec!["not-a-policy".to_string()],
            default_severity_id: None,
            monitor_group_ids: Vec::new(),
            monitor_steps: None,
        })
        .await;
    assert!(refused.is_err());
    let kept: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1::uuid"#)
            .bind(MONITOR)
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept, steps);
    Ok(())
}

/// A layer's rotation of each length, as `Recurring.toDatabase` keeps it.
fn node_rotation_of(unit: &str, count: u32) -> Value {
    json!({"_type": "Recurring", "value": {"intervalType": unit,
        "intervalCount": {"_type": "PositiveNumber", "value": count}}})
}

/// A moment as a restriction keeps it.
fn moment(at: &str) -> Value {
    json!({"_type": "DateTime", "value": at})
}

/// On call from Friday 18:00 to Monday 08:00 in Berlin, as `RestrictionTimes.toDatabase` kept
/// it (run under jest in `packages/Common`), and as `WeeklyWindowDays.readWindowOnClock` read
/// it: each end on the day its moment falls on there.
fn node_weekend() -> Value {
    json!({"_type": "RestrictionTimes", "value": {"restrictionType": "Weekly",
        "dayRestrictionTimes": null,
        "weeklyRestrictionTimes": [{"startDay": "Friday", "endDay": "Monday",
            "startTime": moment("2026-01-09T17:00:00.000Z"),
            "endTime": moment("2026-01-05T07:00:00.000Z")}]}})
}

/// A window whose days and moments disagree, stored before writes were held to their days:
/// Node's engine reads its moments, Tuesday 09:00 to Wednesday 17:00 in Berlin.
fn dated_wrong_window() -> Value {
    json!({"startDay": "Monday", "endDay": "Monday",
        "startTime": moment("2026-01-06T08:00:00.000Z"),
        "endTime": moment("2026-01-07T16:00:00.000Z")})
}

fn clock(hour: u32) -> WallClockTime {
    WallClockTime::new(hour, 0, 0)
}

/// Every rotation Node keeps, and each way it has kept a layer's hours, read as Node's engine
/// reads them, and written as Node writes them.
#[tokio::test]
async fn layers_keep_every_rotation_and_their_hours_as_node_does() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{SCHEDULE}', '{PROJECT}', 'Primary', 'primary', 'Europe/Berlin', 1, 'User', now(), now())"#
    )))
    .execute(&pool)
    .await?;
    let older_spelling = json!({"_type": "RestrictionTimes", "value": {"restictionType": "Daily",
        "dayRestrictionTimes": {"startTime": moment("2026-01-05T08:00:00.000Z"),
            "endTime": moment("2026-01-05T16:00:00.000Z")},
        "weeklyRestrictionTimes": []}});
    let restriction = |value: Value| json!({"_type": "RestrictionTimes", "value": value});
    let layers: [(&str, Value, Value); 7] = [
        (LAYER, node_rotation_of("Hour", 2), node_weekend()),
        (
            "af2a2b3c-4d5e-4f6a-9b8c-9d0e1f2a3b4c",
            node_rotation_of("Week", 1),
            restriction(
                json!({"restrictionType": "Weekly", "dayRestrictionTimes": null,
                "weeklyRestrictionTimes": [dated_wrong_window()]}),
            ),
        ),
        (
            "af3a2b3c-4d5e-4f6a-9b8c-9d0e1f2a3b4c",
            node_rotation_of("Month", 3),
            older_spelling,
        ),
        // A layer on call around the clock, as `new RestrictionTimes()` is.
        (
            "af4a2b3c-4d5e-4f6a-9b8c-9d0e1f2a3b4c",
            node_rotation_of("Year", 1),
            restriction(
                json!({"restrictionType": "None", "dayRestrictionTimes": null,
                "weeklyRestrictionTimes": []}),
            ),
        ),
        // A type that is none and an older spelling that is one: the older one is read.
        (
            "af5a2b3c-4d5e-4f6a-9b8c-9d0e1f2a3b4c",
            node_rotation(),
            restriction(
                json!({"restrictionType": "Bogus", "restictionType": "Weekly",
                "weeklyRestrictionTimes": [dated_wrong_window()]}),
            ),
        ),
        // No type: windows of the week make it weekly, a day window open for no time none.
        (
            "af6a2b3c-4d5e-4f6a-9b8c-9d0e1f2a3b4c",
            node_rotation(),
            restriction(json!({"weeklyRestrictionTimes": [dated_wrong_window()]})),
        ),
        (
            "af7a2b3c-4d5e-4f6a-9b8c-9d0e1f2a3b4c",
            node_rotation(),
            restriction(json!({"dayRestrictionTimes": {
                "startTime": moment("2026-01-05T08:00:00.000Z"),
                "endTime": moment("2026-01-05T08:00:00.000Z")},
                "weeklyRestrictionTimes": []})),
        ),
    ];
    for (order, (id, rotation, restriction)) in layers.iter().enumerate() {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
                   "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{id}', '{PROJECT}', '{SCHEDULE}', 'Layer', $1, '2026-06-01T00:00:00Z',
                   '2026-06-01T00:00:00Z', $2, $3, 1, 'User', now(), now())"#
        )))
        .bind(i32::try_from(order)? + 1)
        .bind(rotation)
        .bind(restriction)
        .execute(&pool)
        .await?;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ('b01a2b3c-4d5e-4f6a-8b7c-8d9e0f1a2b3c', '{PROJECT}', '{SCHEDULE}', '{LAYER}', '{ADA}', 1, 1,
               'User', now(), now())"#
    )))
    .execute(&pool)
    .await?;

    let store = PgOnCallStore::new(pool.clone(), SECRET.to_string(), None);
    let schedule = store.get_schedule(SCHEDULE).await?.ok_or("no schedule")?;
    let rotations: Vec<(RotationUnit, u32)> = schedule
        .layers
        .iter()
        .map(|l| (l.config.rotation.unit, l.config.rotation.count))
        .collect();
    assert_eq!(
        rotations,
        [
            (RotationUnit::Hour, 2),
            (RotationUnit::Week, 1),
            (RotationUnit::Month, 3),
            (RotationUnit::Year, 1),
            (RotationUnit::Day, 1),
            (RotationUnit::Day, 1),
            (RotationUnit::Day, 1)
        ]
    );
    let window = |start_day, start, end_day, end| WeeklyRestriction {
        start_day,
        start_time: clock(start),
        end_day,
        end_time: clock(end),
    };
    let weekly = |w: WeeklyRestriction| RestrictionTimes {
        restriction_type: RestrictionType::Weekly,
        day_restriction_times: None,
        weekly_restriction_times: vec![w],
    };
    let tuesday_to_wednesday = window(DayOfWeek::Tuesday, 9, DayOfWeek::Wednesday, 17);
    let hours: Vec<&RestrictionTimes> = schedule
        .layers
        .iter()
        .map(|l| &l.config.restriction_times)
        .collect();
    assert_eq!(
        hours,
        [
            &weekly(window(DayOfWeek::Friday, 18, DayOfWeek::Monday, 8)),
            &weekly(tuesday_to_wednesday),
            &RestrictionTimes {
                restriction_type: RestrictionType::Daily,
                day_restriction_times: Some(DailyRestriction {
                    start_time: clock(9),
                    end_time: clock(17),
                }),
                weekly_restriction_times: Vec::new(),
            },
            &RestrictionTimes::default(),
            &weekly(tuesday_to_wednesday),
            &weekly(tuesday_to_wednesday),
            &RestrictionTimes {
                restriction_type: RestrictionType::None,
                day_restriction_times: Some(DailyRestriction {
                    start_time: clock(9),
                    end_time: clock(9),
                }),
                weekly_restriction_times: Vec::new(),
            },
        ]
    );

    // Written back, each rotation and each window is what Node writes: each end on the day
    // it names, its type under its name.
    store.upsert_schedule(schedule.clone()).await?;
    let stored: Vec<(Value, Value)> = sqlx::query_as(
        r#"SELECT "rotation", "restrictionTimes" FROM "OnCallDutyPolicyScheduleLayer"
           WHERE "onCallDutyPolicyScheduleId" = $1::uuid ORDER BY "order""#,
    )
    .bind(SCHEDULE)
    .fetch_all(&pool)
    .await?;
    let rotations: Vec<&Value> = stored.iter().map(|(rotation, _)| rotation).collect();
    assert_eq!(
        rotations,
        [
            &node_rotation_of("Hour", 2),
            &node_rotation_of("Week", 1),
            &node_rotation_of("Month", 3),
            &node_rotation_of("Year", 1),
            &node_rotation(),
            &node_rotation(),
            &node_rotation()
        ]
    );
    assert_eq!(stored[0].1, node_weekend());
    assert_eq!(
        stored[1].1["value"]["weeklyRestrictionTimes"],
        json!([{"startDay": "Tuesday", "endDay": "Wednesday",
            "startTime": moment("2026-01-06T08:00:00.000Z"),
            "endTime": moment("2026-01-07T16:00:00.000Z")}])
    );
    assert_eq!(
        stored[2].1,
        json!({"_type": "RestrictionTimes", "value": {"restrictionType": "Daily",
            "dayRestrictionTimes": {"startTime": moment("2026-01-05T08:00:00.000Z"),
                "endTime": moment("2026-01-05T16:00:00.000Z")},
            "weeklyRestrictionTimes": []}})
    );
    assert_eq!(
        stored[3].1,
        json!({"_type": "RestrictionTimes", "value": {"restrictionType": "None",
            "dayRestrictionTimes": null, "weeklyRestrictionTimes": []}})
    );

    // A layer, or a person of one, named by no id is refused, and nothing of it is written.
    let mut unnamed = schedule.clone();
    unnamed.layers[0].id = "not-a-layer".to_string();
    assert!(matches!(
        store.upsert_schedule(unnamed).await,
        Err(DomainError::BadData(_))
    ));
    let mut unnamed = schedule;
    unnamed.layers[0].layer_users[0].id = "not-a-row".to_string();
    assert!(matches!(
        store.upsert_schedule(unnamed).await,
        Err(DomainError::BadData(_))
    ));
    let layers: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "OnCallDutyPolicyScheduleLayer" WHERE "onCallDutyPolicyScheduleId" = $1::uuid"#,
    )
    .bind(SCHEDULE)
    .fetch_one(&pool)
    .await?;
    assert_eq!(layers, 7);
    Ok(())
}

const SMS_1: &str = "e1f2a3b4-c5d6-4e7f-8a9b-0c1d2e3f4a5b";
const SMS_2: &str = "e2f3a4b5-c6d7-4e8f-9a0b-1c2d3e4f5a6b";

/// A ladder step Node's rules page one number by is that number's step; one that names no way
/// OneUptime pages is refused.
#[tokio::test]
async fn a_ladder_step_names_the_number_node_s_rules_page() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    // UserSmsService.create and PagingLadderService: Ada's two numbers, her ladder pages one.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserSMS" ("_id", "projectId", "userId", "phone", "isVerified", "verificationCode",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{SMS_1}', '{PROJECT}', '{ADA}', '+14155550101', true, '123456', 1, 'User', now(), now()),
                  ('{SMS_2}', '{PROJECT}', '{ADA}', '+14155550102', true, '654321', 1, 'User', now(), now());
           INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "userSmsId",
               "notifyAfterMinutes", "incidentSeverityId", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJECT}', '{ADA}', 'When incident on-call policy is executed',
               '{SMS_2}', 5, '{SEV1}', 1, 'User', now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let store = PgOnCallStore::new(pool.clone(), SECRET.to_string(), None);
    let ladder = store.get_user_paging_ladder(PROJECT, ADA).await?;
    assert_eq!(
        ladder,
        [PagingLadderStep {
            start_after_minutes: 5,
            method_type: "SMS".to_string(),
            method_id: Some(SMS_2.to_string()),
        }]
    );
    let refused = store
        .set_user_paging_ladder(
            PROJECT,
            ADA,
            vec![PagingLadderStep {
                start_after_minutes: 0,
                method_type: "Carrier Pigeon".to_string(),
                method_id: None,
            }],
        )
        .await;
    assert_eq!(
        refused,
        Err(DomainError::BadData(
            "Carrier Pigeon is not a way OneUptime pages.".to_string()
        ))
    );
    // Nothing of the refused ladder is written: Node's rule stays.
    assert_eq!(store.get_user_paging_ladder(PROJECT, ADA).await?, ladder);
    Ok(())
}

const CALENDAR: &str = "e3f4a5b6-c7d8-4e9f-8a1b-2c3d4e5f6a7b";

/// A holiday calendar's link written under the secret before it rotated is read with the
/// previous secret while it rotates; an empty previous secret is none; and neither secret is
/// printed.
#[tokio::test]
async fn a_calendar_link_is_read_with_the_previous_secret_while_it_rotates() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    node_writes_a_project(&pool).await?;
    let before = concat!("secret", "-before");
    let after = concat!("secret", "-after");
    let link = "https://calendar.example/holidays.ics";
    PgOnCallStore::new(pool.clone(), before, None)
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: CALENDAR.to_string(),
            project_id: PROJECT.to_string(),
            name: "Public holidays".to_string(),
            calendar_url: Some(link.to_string()),
            calendar_host: Some("calendar.example".to_string()),
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await?;
    let rotating = PgOnCallStore::new(pool.clone(), after, Some(before.to_string()));
    let calendar = rotating
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_eq!(calendar.calendar_url.as_deref(), Some(link));
    let rotated = PgOnCallStore::new(pool.clone(), after, Some(String::new()));
    let calendar = rotated
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_ne!(calendar.calendar_url.as_deref(), Some(link));
    // Under a wrong secret, about one random salt in 256 leaves a last block that still
    // unpads, and the link then reads as a few bytes of noise rather than empty, as with
    // Node's `Encryption.decrypt`. Node wrote this one with a salt that is not one of them.
    sqlx::query(r#"UPDATE "HolidayCalendar" SET "calendarUrl" = $1 WHERE "_id" = $2::uuid"#)
        .bind(ou_crypto::encrypt_with_salt(link, before, b"saltsalt"))
        .bind(CALENDAR)
        .execute(&pool)
        .await?;
    let calendar = rotated
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_eq!(calendar.calendar_url.as_deref(), Some(""));
    let calendar = rotating
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_eq!(calendar.calendar_url.as_deref(), Some(link));
    let printed = format!("{rotating:?}");
    assert!(
        !printed.contains(before) && !printed.contains(after),
        "{printed}"
    );
    Ok(())
}

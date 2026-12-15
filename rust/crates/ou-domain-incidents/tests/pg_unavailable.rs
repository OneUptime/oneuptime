//! What the PostgreSQL stores answer when their database cannot be reached or when given
//! non-UUID identifiers: a gone database always says to try again later, and non-UUID read
//! identifiers find nothing without hitting PostgreSQL.

use chrono::Utc;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore, STORE_UNAVAILABLE_MESSAGE};
use ou_domain_incidents::state::{
    AffectedResourceEntry, AiActivityLogEntry, DomainError, EpisodeKind, IncidentsStore, NoteKind,
    OnCallStore, StateTimelineRecordKind, UserReadinessProfile, WhoWasToldEntry,
};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "0b9f6a52-2c3d-4e5f-8a6b-7c8d9e0f1a2b";
const USER: &str = "6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";

/// A pool whose database is gone: every query fails at once.
async fn gone() -> Result<PgPool, Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new().connect_lazy("postgres://nobody@localhost:1/none")?;
    pool.close().await;
    Ok(pool)
}

fn unavailable<T: std::fmt::Debug>(result: Result<T, DomainError>) -> Option<String> {
    match result {
        Err(DomainError::ServiceUnavailable(message)) => Some(message),
        _ => None,
    }
}

#[tokio::test]
async fn a_store_whose_database_is_gone_says_to_try_again_later() -> TestResult {
    let pool = gone().await?;
    let incidents = PgIncidentsStore::new(pool.clone());
    let oncall = PgOnCallStore::new(pool, "secret".to_string(), None);
    let try_again = Some(STORE_UNAVAILABLE_MESSAGE.to_string());
    let now = Utc::now();

    assert_eq!(
        unavailable(incidents.get_incident(PROJECT).await),
        try_again
    );
    assert_eq!(
        unavailable(incidents.list_incidents(PROJECT).await),
        try_again
    );
    assert_eq!(unavailable(oncall.list_policies(PROJECT).await), try_again);
    assert_eq!(
        unavailable(oncall.get_execution_log(PROJECT).await),
        try_again
    );

    // Every newly ported IncidentsStore and OnCallStore method hits PostgreSQL and maps a
    // gone database to STORE_UNAVAILABLE_MESSAGE rather than a stub or made-up answer.
    assert_eq!(
        unavailable(incidents.list_who_was_told(PROJECT, "incident", USER).await),
        try_again
    );
    assert_eq!(
        unavailable(
            incidents
                .add_who_was_told(WhoWasToldEntry {
                    id: USER.to_string(),
                    project_id: PROJECT.to_string(),
                    record_kind: "incident".to_string(),
                    record_id: USER.to_string(),
                    channel: "Email".to_string(),
                    recipient_label: "a***@example.com".to_string(),
                    status: "Sent".to_string(),
                    sent_at: now,
                    restricted: false,
                    ..WhoWasToldEntry::default()
                })
                .await
        ),
        try_again
    );
    assert_eq!(
        unavailable(incidents.list_ai_activity_logs(PROJECT).await),
        try_again
    );
    assert_eq!(
        unavailable(
            incidents
                .add_ai_activity_log(AiActivityLogEntry {
                    id: USER.to_string(),
                    project_id: PROJECT.to_string(),
                    subject_kind: "incident".to_string(),
                    subject_id: USER.to_string(),
                    kind: "Investigation".to_string(),
                    outcome: "Done".to_string(),
                    model: "model".to_string(),
                    summary: "Summary".to_string(),
                    created_at: now,
                    ..AiActivityLogEntry::default()
                })
                .await
        ),
        try_again
    );
    assert_eq!(
        unavailable(incidents.list_affected_resources(PROJECT).await),
        try_again
    );
    assert_eq!(
        unavailable(
            incidents
                .upsert_affected_resource(AffectedResourceEntry {
                    id: USER.to_string(),
                    project_id: PROJECT.to_string(),
                    kind: "Host".to_string(),
                    name: "web-1".to_string(),
                    subtitle: None,
                    ..AffectedResourceEntry::default()
                })
                .await
        ),
        try_again
    );

    assert_eq!(
        unavailable(oncall.get_user_readiness(PROJECT, USER).await),
        try_again
    );
    assert_eq!(
        unavailable(oncall.list_user_readiness(PROJECT).await),
        try_again
    );
    assert_eq!(
        unavailable(
            oncall
                .upsert_user_readiness(UserReadinessProfile {
                    user_id: USER.to_string(),
                    project_id: PROJECT.to_string(),
                    user_name: "Ada".to_string(),
                    user_email: "ada@example.com".to_string(),
                    user_profile_picture_id: None,
                    timezone: None,
                    methods: Vec::new(),
                    coverage: Vec::new(),
                    team_ids: Vec::new(),
                    last_setup_reminder_sent_at: None,
                })
                .await
        ),
        try_again
    );
    Ok(())
}

/// An id that is no UUID names no row of Node's: each read finds nothing, and no run is
/// claimed or given back, without the database being asked.
#[tokio::test]
async fn an_id_that_is_no_uuid_finds_nothing_without_asking_the_database() -> TestResult {
    let pool = gone().await?;
    let incidents = PgIncidentsStore::new(pool.clone());
    let oncall = PgOnCallStore::new(pool, "secret".to_string(), None);
    let bad = "not-an-id";
    let now = Utc::now();
    let incident = StateTimelineRecordKind::Incident;
    assert!(incidents.list_states(bad, incident).await?.is_empty());
    assert!(incidents
        .list_timeline_rows(incident, bad)
        .await?
        .is_empty());
    assert!(incidents
        .get_episode(EpisodeKind::Incident, bad)
        .await?
        .is_none());
    assert!(incidents
        .list_episodes(bad, EpisodeKind::Alert)
        .await?
        .is_empty());
    assert!(incidents
        .list_members_of_episode(EpisodeKind::Incident, bad)
        .await?
        .is_empty());
    assert!(incidents
        .get_note(NoteKind::IncidentInternalNote, bad)
        .await?
        .is_none());
    assert!(incidents.list_action_items(bad).await?.is_empty());
    assert!(incidents.get_action_item(bad).await?.is_none());
    assert!(incidents.get_video_call(bad).await?.is_none());
    assert!(incidents.list_status_pages(bad).await?.is_empty());
    assert!(incidents.list_affected_resources(bad).await?.is_empty());
    assert!(incidents
        .list_who_was_told(bad, "incident", USER)
        .await?
        .is_empty());
    assert!(incidents
        .list_who_was_told(PROJECT, "incident", bad)
        .await?
        .is_empty());
    assert!(incidents.list_ai_activity_logs(bad).await?.is_empty());
    assert!(oncall.list_policies(bad).await?.is_empty());
    assert!(oncall.list_escalation_rules(bad).await?.is_empty());
    assert!(oncall.get_schedule(bad).await?.is_none());
    assert!(oncall.list_schedules(bad).await?.is_empty());
    assert!(oncall
        .find_project_member_ids(bad, &[USER.to_string()])
        .await?
        .is_empty());
    assert!(oncall.list_overrides(bad).await?.is_empty());
    assert!(oncall.get_override(bad).await?.is_none());
    assert!(oncall.list_time_logs(bad).await?.is_empty());
    assert!(oncall.get_user_readiness(bad, USER).await?.is_none());
    assert!(oncall.get_user_readiness(PROJECT, bad).await?.is_none());
    assert!(oncall.list_user_readiness(bad).await?.is_empty());
    assert!(oncall.get_default_paging_ladder(bad).await?.is_empty());
    assert!(oncall.get_holiday_calendar(bad).await?.is_none());
    assert!(oncall.get_execution_log(bad).await?.is_none());
    assert!(oncall.list_execution_logs(bad).await?.is_empty());
    assert!(!oncall.claim_escalation_advance(bad, None, now).await?);
    assert!(!oncall.give_back_escalation_advance(bad, now, None).await?);
    assert!(oncall.list_execution_log_timelines(bad).await?.is_empty());
    assert!(oncall.get_user_on_call_log(bad).await?.is_none());
    assert!(oncall.list_user_on_call_logs(bad).await?.is_empty());
    assert!(oncall.get_user_on_call_log_timeline(bad).await?.is_none());
    assert!(oncall
        .list_user_on_call_log_timelines(bad)
        .await?
        .is_empty());
    Ok(())
}

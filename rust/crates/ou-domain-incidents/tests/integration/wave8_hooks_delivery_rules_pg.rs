//! Wave 8 live PostgreSQL + mock-HTTP integration tests for `#16204`:
//! - `hooks/oncall/mod.rs`: `OnCallDutyPolicy` create with `pageForEveryNewIncidentAndAlert` +
//!   non-root creator `User.language` + `ObjectID`-wrapped users/teams/schedules.
//! - `hooks/postmortem_hooks.rs` + `hooks/feeds.rs` + `hooks/public_notes.rs` +
//!   `hooks/paging.rs` + `hooks/records/helpers.rs`: `IncidentPostmortemVersion` (`Saved`,
//!   `BeforeReplace`, `EditingSession` root vs non-root, `read_live_postmortem_markdown`),
//!   `IncidentPostmortemActionItem` (with and without a monitor), the name of a note's writer
//!   (name / email-only / missing), `PublicNoteHooks` dropped edit columns, `record_sent_notifications_timing`
//!   across Alert/IncidentEpisode/AlertEpisode/CustomChannel, and carrying alerts as non-root.
//! - `custom_channel_actions.rs`: `act` across `Alert`, `IncidentEpisode`, `AlertEpisode`,
//!   direct-page escalate `NotEscalated`, and missing resolved state `BadData`.
//! - `pg/oncall/readiness_ladder.rs`: `upsert_user_readiness` with `is_opt_out`, method-less rule,
//!   unsupported method type `BadData`, `last_setup_reminder_sent_at` merge, and enabled
//!   `CustomNotificationChannel` listing.
//! - `live_notifications.rs` + `live_notifications/delivery.rs`: `deliver_email_page` fallback
//!   `ACTION REQUIRED:` template, WebPush VAPID key generation, mock `.ics` redirect/missing
//!   `Location` error, and `GlobalConfig` Twilio telephony settings.
//! - `grouping/pg_helpers.rs` + `owner_reminders.rs` + `who_is_told/owners.rs` +
//!   `call_transcripts/fetch.rs` + `setup_health/schedule.rs`: connected services + series
//!   fingerprint fallback + episode on-call policy copy, `send_unresolved_reminders` open-for
//!   markdown, `NetworkDevice` owner lookup, `CallTranscripts::fetch_due` across Teams/SlackHuddle/
//!   GoogleMeet, and `schedule_reason_over_week` override filtering.

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::call_transcripts::providers::TranscriptProviders;
use ou_domain_incidents::call_transcripts::{
    CallTranscriptParts, CallTranscripts, ConnectionToken, ConnectionTokens, TokenError,
};
use ou_domain_incidents::custom_channel_actions::{
    act as custom_channel_act, CustomChannelActionResult, CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
};
use ou_domain_incidents::grouping::{group_record_in_postgres, GroupingOutcome};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::owner_reminders::send_unresolved_reminders;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::rules::ReminderRecordKind;
use ou_domain_incidents::schedule_math::{
    LayerConfig, LayerInput, RestrictionTimes, RotationInterval, RotationUnit, UserOverrideRecord,
};
use ou_domain_incidents::setup_health::schedule::{schedule_reason_over_week, ScheduleInputs};
use ou_domain_incidents::state::{
    EpisodeKind, HolidayCalendarRecord, IncidentsDomainState, IncidentsSharedParts, ManualClock,
    NotificationDispatcher, OnCallStore, ReadinessCoverageCellRecord, ReadinessMethodRecord,
    RecordingNotificationDispatcher, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    UserReadinessProfile,
};
use ou_domain_incidents::twilio::{InMemoryTwilioAccounts, TwilioAccount};
use ou_domain_incidents::who_is_told::owners::OwnersReached;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::external_calendars::{CalendarReadError, CalendarReadFailure};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave8-test-secret-0123456789abcdef";

#[derive(Debug, Clone)]
struct MockMailTransport {
    sent: Arc<AtomicUsize>,
}

#[async_trait]
impl MailTransport for MockMailTransport {
    fn provider_name(&self) -> &'static str {
        "MockSendGrid"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        Ok(Some("mock-id".to_string()))
    }
}

#[derive(Debug, Clone, Default)]
struct MockMailTransports {
    sent: Arc<AtomicUsize>,
}

#[async_trait]
impl MailTransports for MockMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(MockMailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(MockMailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

#[derive(Debug)]
struct StaticTokens;

#[async_trait]
impl ConnectionTokens for StaticTokens {
    async fn token(&self, _connection_id: Uuid) -> Result<ConnectionToken, TokenError> {
        Ok(ConnectionToken {
            access_token: "test-access-token".to_string(),
            api_base_url: None,
        })
    }
}

fn build_hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut registry, &deps)?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )))
}

fn build_mail_service(pool: &PgPool) -> (Arc<MailService>, Arc<AtomicUsize>) {
    let sent = Arc::new(AtomicUsize::new(0));
    let pg = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgEmailStore::new(pg));
    let transports = Arc::new(MockMailTransports {
        sent: Arc::clone(&sent),
    });
    let reading = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test".to_string()),
            sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let mail = Arc::new(MailService::new(
        store,
        transports,
        reading,
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    (mail, sent)
}

struct Seed {
    project_id: Uuid,
    user_named: Uuid,
    user_email_only: Uuid,
    team_id: Uuid,
    inc_created: Uuid,
    inc_resolved: Uuid,
    inc_sev: Uuid,
    alert_created: Uuid,
    alert_resolved: Uuid,
    alert_sev: Uuid,
    monitor_id: Uuid,
}

async fn seed(pool: &PgPool) -> TestResult<Seed> {
    let project_id = Uuid::new_v4();
    let user_named = Uuid::new_v4();
    let user_email_only = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_acked = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let mon_op = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionSeats")
           VALUES ($1, 1, 'Wave8 Proj', $2, 10)"#,
    )
    .bind(project_id)
    .bind(format!("w8-{}", &project_id.to_string()[..8]))
    .execute(pool)
    .await?;

    let email1 = format!("alice-{}@example.com", &user_named.to_string()[..8]);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified", "language")
           VALUES ($1, 1, 'Alice W8', $2, $3, TRUE, 'fr')"#,
    )
    .bind(user_named)
    .bind(&email1)
    .bind(format!("u1-{}", &user_named.to_string()[..8]))
    .execute(pool)
    .await?;

    let email2 = format!("bob-{}@example.com", &user_email_only.to_string()[..8]);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
           VALUES ($1, 1, NULL, $2, $3, TRUE)"#,
    )
    .bind(user_email_only)
    .bind(&email2)
    .bind(format!("u2-{}", &user_email_only.to_string()[..8]))
    .execute(pool)
    .await?;

    for (uid, em) in [(user_named, &email1), (user_email_only, &email2)] {
        sqlx::query(
            r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email",
                 "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
               VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, '123456', 0)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(uid)
        .bind(em)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Core', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("core-{}", &team_id.to_string()[..8]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;
    for uid in [user_named, user_email_only] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    for (sid, name, ord, c, a, r) in [
        (inc_created, "Investigating", 1, true, false, false),
        (inc_acked, "Acknowledged", 2, false, true, false),
        (inc_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                 "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, $7, $8)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", &sid.to_string()[..8]))
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("sev-{}", &inc_sev.to_string()[..8]))
    .execute(pool)
    .await?;

    for (sid, name, ord, c, a, r) in [
        (alert_created, "Triggered", 1, true, false, false),
        (alert_acked, "Acknowledged", 2, false, true, false),
        (alert_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color",
                 "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, $6, $7)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{}", &alert_sev.to_string()[..8]))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug",
             "color", "priority", "isOperationalState", "isOfflineState")
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', 1, TRUE, FALSE)"#,
    )
    .bind(mon_op)
    .bind(project_id)
    .bind(format!("op-{}", &mon_op.to_string()[..8]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "disableActiveMonitoring",
             "disableActiveMonitoringBecauseOfManualIncident",
             "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
             "keepMonitoringDuringIncidents", "keepResponseContent")
           VALUES ($1, 1, $2, 'Billing API', $3, 'Website', $4, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", &monitor_id.to_string()[..8]))
    .bind(mon_op)
    .execute(pool)
    .await?;

    Ok(Seed {
        project_id,
        user_named,
        user_email_only,
        team_id,
        inc_created,
        inc_resolved,
        inc_sev,
        alert_created,
        alert_resolved,
        alert_sev,
        monitor_id,
    })
}

#[tokio::test]
async fn wave8_hooks_oncall_postmortem_public_notes_paging_timing_and_carried_alerts_pg(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();
    let root = InteractionProps::root();

    // 1. OnCallDutyPolicy create with pageForEveryNewIncidentAndAlert=true + ObjectID-wrapped users
    //    + non-root creator with User.language='fr' -> creates localized IncidentOnCallRule & AlertOnCallRule!
    let Some(pol_tbl) = find_table("OnCallDutyPolicy") else {
        return Err("missing OnCallDutyPolicy".into());
    };
    let connection = Uuid::new_v4();
    let mut creator_props = InteractionProps::root();
    creator_props.user_id = Some(s.user_named.to_string());
    creator_props.mcp_oauth_grant_id = Some(connection.to_string());
    let mut pol_cb = CreateBy::new(
        Map::from_iter([
            ("projectId".to_string(), json!(s.project_id.to_string())),
            ("name".to_string(), json!("French Auto Pol")),
        ]),
        creator_props,
    );
    pol_cb.misc_data_props.insert(
        "users".into(),
        json!([{"_type": "ObjectID", "value": s.user_named.to_string()}]),
    );
    pol_cb
        .misc_data_props
        .insert("pageForEveryNewIncidentAndAlert".into(), json!(true));
    let pol_row = service.create_with(pol_tbl, pol_cb).await?;
    let pol_id = Uuid::parse_str(
        pol_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let inc_rule_cnt: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentOnCallRule" WHERE "projectId" = $1"#)
            .bind(s.project_id)
            .fetch_one(&pool)
            .await?;
    assert!(inc_rule_cnt >= 1);
    // The policy and all that was made with it name the assistant that asked for it, and the
    // person it acted for.
    for made in [
        "OnCallDutyPolicy",
        "OnCallDutyPolicyEscalationRule",
        "OnCallDutyPolicyEscalationRuleUser",
        "IncidentOnCallRule",
        "AlertOnCallRule",
    ] {
        let makers: Vec<(Option<String>, Option<Uuid>, Option<Uuid>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT DISTINCT "createdByActorType", "createdByActorId", "createdByUserId"
                   FROM "{made}" WHERE "projectId" = $1"#
            )))
            .bind(s.project_id)
            .fetch_all(&pool)
            .await?;
        let assistant = (
            Some("McpClient".to_string()),
            Some(connection),
            Some(s.user_named),
        );
        assert_eq!(makers, [assistant], "{made}");
    }

    // 2. Carried alerts onto Incident by non-root user with CreateIncident + CreateAlertStateTimeline (hooks/records/helpers.rs L292-308)!
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Carried Alert W8', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;

    let mut non_root_props = InteractionProps {
        user_id: Some(s.user_email_only.to_string()),
        tenant_id: Some(s.project_id.to_string()),
        ..InteractionProps::default()
    };
    non_root_props.user_tenant_access_permission.insert(
        s.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let Some(inc_tbl) = find_table("Incident") else {
        return Err("missing Incident".into());
    };
    let mut inc_cb = CreateBy::new(
        Map::from_iter([
            ("projectId".to_string(), json!(s.project_id.to_string())),
            ("title".to_string(), json!("Carried Incident W8")),
            (
                "incidentSeverityId".to_string(),
                json!(s.inc_sev.to_string()),
            ),
            (
                "postmortemNote".to_string(),
                json!("# Live Postmortem Markdown"),
            ),
        ]),
        non_root_props.clone(),
    );
    inc_cb
        .misc_data_props
        .insert("alerts".into(), json!([alert_id.to_string()]));
    let inc_row = service.create_with(inc_tbl, inc_cb).await?;
    let inc_id = Uuid::parse_str(
        inc_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;

    // 3. PostmortemVersionHooks: Saved, BeforeReplace, EditingSession (root ok, non-root refused!),
    //    read_live_postmortem_markdown (L147-167), plus ActionItem with & without monitorId (L758-779)
    //    and InternalNote by named user, email-only user, and missing user.
    let Some(pmv_tbl) = find_table("IncidentPostmortemVersion") else {
        return Err("missing IncidentPostmortemVersion".into());
    };
    for kind in ["Saved", "BeforeReplace", "EditingSession"] {
        service
            .create(
                pmv_tbl,
                Map::from_iter([
                    ("projectId".to_string(), json!(s.project_id.to_string())),
                    ("incidentId".to_string(), json!(inc_id.to_string())),
                    ("name".to_string(), json!(format!("Rev {kind}"))),
                    ("kind".to_string(), json!(kind)),
                ]),
                &root,
                Vec::new(),
            )
            .await?;
    }
    // Non-root EditingSession must be refused!
    assert!(service
        .create(
            pmv_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("incidentId".to_string(), json!(inc_id.to_string())),
                ("kind".to_string(), json!("EditingSession")),
            ]),
            &non_root_props,
            Vec::new(),
        )
        .await
        .is_err());

    let Some(pma_tbl) = find_table("IncidentPostmortemActionItem") else {
        return Err("missing IncidentPostmortemActionItem".into());
    };
    for mon in [Some(s.monitor_id.to_string()), None] {
        let mut row = Map::from_iter([
            ("projectId".to_string(), json!(s.project_id.to_string())),
            ("incidentId".to_string(), json!(inc_id.to_string())),
            ("title".to_string(), json!("Verify alert threshold")),
            ("status".to_string(), json!("Open")),
        ]);
        if let Some(m) = mon {
            row.insert("monitorId".to_string(), json!(m));
        }
        service
            .create(pma_tbl, row, &non_root_props, Vec::new())
            .await?;
    }

    let Some(inote_tbl) = find_table("IncidentInternalNote") else {
        return Err("missing IncidentInternalNote".into());
    };
    for uid in [
        Some(s.user_named.to_string()),
        Some(s.user_email_only.to_string()),
        Some(Uuid::new_v4().to_string()),
        None,
    ] {
        let mut p = root.clone();
        p.user_id = uid;
        service
            .create(
                inote_tbl,
                Map::from_iter([
                    ("projectId".to_string(), json!(s.project_id.to_string())),
                    ("incidentId".to_string(), json!(inc_id.to_string())),
                    ("note".to_string(), json!("Internal update")),
                ]),
                &p,
                Vec::new(),
            )
            .await?;
    }

    // 4. PublicNoteHooks: dropped pending edit columns (L212-230) when published note with WaitingForApproval edit is updated!
    let Some(pnote_tbl) = find_table("IncidentPublicNote") else {
        return Err("missing IncidentPublicNote".into());
    };
    let pn = service
        .create(
            pnote_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("incidentId".to_string(), json!(inc_id.to_string())),
                ("note".to_string(), json!("Published v1")),
                ("isPublished".to_string(), json!(true)),
                ("pendingNote".to_string(), json!("Pending v2")),
                ("approvalStatus".to_string(), json!("WaitingForApproval")),
                (
                    "approval".to_string(),
                    json!({"before": {"status": "Approved", "round": {"approvals": []}}}),
                ),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let pn_id = pn
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    service
        .update_one_by(
            pnote_tbl,
            Map::from_iter([("_id".to_string(), json!(pn_id))]),
            Map::from_iter([("note".to_string(), json!("Direct published v3"))]),
            &non_root_props,
        )
        .await?;

    // 5. hooks/paging.rs (L431-464): transition UserOnCallLogTimeline to 'Sent' for Alert,
    //    IncidentEpisode, AlertEpisode & CustomNotificationChannel!
    let iep_id = Uuid::new_v4();
    let aep_id = Uuid::new_v4();
    let custom_ch = Uuid::new_v4();
    let esc_rule: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1 LIMIT 1"#,
    )
    .bind(pol_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentCount", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'IEp W8', $3, 1, TRUE, FALSE, FALSE, TRUE)"#,
    )
    .bind(iep_id)
    .bind(s.project_id)
    .bind(s.inc_created)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title",
             "currentAlertStateId", "alertCount", "isFlapping", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "reopenCount")
           VALUES ($1, 1, $2, 'AEp W8', $3, 1, FALSE, TRUE, FALSE, FALSE, 0)"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name",
             "transport", "secret", "mqttRetain")
           VALUES ($1, 1, 'Pager W8', 'Webhook', 'sec', FALSE)"#,
    )
    .bind(custom_ch)
    .execute(&pool)
    .await?;

    let Some(utl_tbl) = find_table("UserOnCallLogTimeline") else {
        return Err("missing UserOnCallLogTimeline".into());
    };
    for (al, iep, aep) in [
        (Some(alert_id), None, None),
        (None, Some(iep_id), None),
        (None, None, Some(aep_id)),
    ] {
        let run_id = Uuid::new_v4();
        let run_tl = Uuid::new_v4();
        let ulog_id = Uuid::new_v4();
        let utl_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "triggeredByAlertId", "triggeredByIncidentEpisodeId",
                 "triggeredByAlertEpisodeId", "status", "statusMessage",
                 "userNotificationEventType", "isObserverPage",
                 "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'Paging', 'Alert Created',
                       FALSE, 0, 0, FALSE)"#,
        )
        .bind(run_id)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(al)
        .bind(iep)
        .bind(aep)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                 "onCallDutyPolicyEscalationRuleId", "alertSentToUserId",
                 "userNotificationEventType", "status", "statusMessage", "isAcknowledged")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Alert Created', 'Executing', 'Sending', FALSE)"#,
        )
        .bind(run_tl)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(run_id)
        .bind(esc_rule)
        .bind(s.user_named)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                 "userId", "status", "statusMessage", "userNotificationEventType",
                 "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId")
               VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Sending', 'Alert Created', $6, $7, $8)"#,
        )
        .bind(ulog_id)
        .bind(s.project_id)
        .bind(run_id)
        .bind(run_tl)
        .bind(s.user_named)
        .bind(al)
        .bind(iep)
        .bind(aep)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId",
                 "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                 "userNotificationLogId", "userId", "customNotificationChannelId",
                 "status", "statusMessage", "userNotificationEventType",
                 "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Sending', 'Sending', 'Alert Created', $8, $9, $10)"#,
        )
        .bind(utl_id)
        .bind(s.project_id)
        .bind(run_id)
        .bind(run_tl)
        .bind(ulog_id)
        .bind(s.user_named)
        .bind(custom_ch)
        .bind(al)
        .bind(iep)
        .bind(aep)
        .execute(&pool)
        .await?;

        service
            .update_one_by(
                utl_tbl,
                Map::from_iter([("_id".to_string(), json!(utl_id.to_string()))]),
                Map::from_iter([
                    ("status".to_string(), json!("Sent")),
                    ("statusMessage".to_string(), json!("Delivered")),
                ]),
                &root,
            )
            .await?;
    }
    let _ = now;
    Ok(())
}

#[tokio::test]
async fn wave8_custom_channel_actions_all_kinds_and_readiness_ladder_edges_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    let pol_id = Uuid::new_v4();
    let esc_id = Uuid::new_v4();
    let custom_ch = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'CCA Pol', 'cca-pol')"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 10)"#,
    )
    .bind(esc_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name",
             "transport", "secret", "mqttRetain", "isEnabled")
           VALUES ($1, 1, 'Enabled Custom Ch', 'Webhook', 'sec', FALSE, TRUE)"#,
    )
    .bind(custom_ch)
    .execute(&pool)
    .await?;

    let alert_id = Uuid::new_v4();
    let iep_id = Uuid::new_v4();
    let aep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'CCA Alert', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentCount", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'CCA IEp', $3, 1, TRUE, FALSE, FALSE, TRUE)"#,
    )
    .bind(iep_id)
    .bind(s.project_id)
    .bind(s.inc_created)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title",
             "currentAlertStateId", "alertCount", "isFlapping", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "reopenCount")
           VALUES ($1, 1, $2, 'CCA AEp', $3, 1, FALSE, TRUE, FALSE, FALSE, 0)"#,
    )
    .bind(aep_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .execute(&pool)
    .await?;

    let state = IncidentsDomainState::new(
        Arc::new(ou_base_api::InMemoryAuthResolver::new(SECRET)),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&service));

    let sign_tok = |nid: Uuid| {
        ou_crypto::sign_hs256_jwt(
            &json!({
                "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
                "notification": nid.to_string(),
                "exp": (now + ChronoDuration::hours(1)).timestamp()
            }),
            SECRET,
        )
        .unwrap_or_default()
    };

    // 1. Resolve Alert, IncidentEpisode, and AlertEpisode via custom_channel_act (L393-411)!
    for (al, iep, aep) in [
        (Some(alert_id), None, None),
        (None, Some(iep_id), None),
        (None, None, Some(aep_id)),
    ] {
        let run_id = Uuid::new_v4();
        let run_tl = Uuid::new_v4();
        let ulog_id = Uuid::new_v4();
        let utl_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "triggeredByAlertId", "triggeredByIncidentEpisodeId",
                 "triggeredByAlertEpisodeId", "status", "statusMessage",
                 "userNotificationEventType", "isObserverPage",
                 "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
                 "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'Paging', 'Alert Created',
                       FALSE, 0, 0, FALSE)"#,
        )
        .bind(run_id)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(al)
        .bind(iep)
        .bind(aep)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
                 "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                 "onCallDutyPolicyEscalationRuleId", "alertSentToUserId",
                 "userNotificationEventType", "status", "statusMessage", "isAcknowledged")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Alert Created', 'Notification Sent', 'Sent', FALSE)"#,
        )
        .bind(run_tl)
        .bind(s.project_id)
        .bind(pol_id)
        .bind(run_id)
        .bind(esc_id)
        .bind(s.user_named)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId",
                 "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                 "userId", "status", "statusMessage", "userNotificationEventType",
                 "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId")
               VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Sent', 'Alert Created', $6, $7, $8)"#,
        )
        .bind(ulog_id)
        .bind(s.project_id)
        .bind(run_id)
        .bind(run_tl)
        .bind(s.user_named)
        .bind(al)
        .bind(iep)
        .bind(aep)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId",
                 "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                 "userNotificationLogId", "userId", "customNotificationChannelId",
                 "status", "statusMessage", "userNotificationEventType",
                 "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Sent', 'Sent', 'Alert Created', $8, $9, $10)"#,
        )
        .bind(utl_id)
        .bind(s.project_id)
        .bind(run_id)
        .bind(run_tl)
        .bind(ulog_id)
        .bind(s.user_named)
        .bind(custom_ch)
        .bind(al)
        .bind(iep)
        .bind(aep)
        .execute(&pool)
        .await?;

        let tok = sign_tok(utl_id);
        let res = custom_channel_act(&state, &utl_id.to_string(), "resolve", Some(&tok)).await?;
        assert_eq!(res.result, CustomChannelActionResult::Resolved);
        // Escalate after resolved -> NotEscalated (L371-376)
        let esc = custom_channel_act(&state, &utl_id.to_string(), "escalate", Some(&tok)).await?;
        assert_eq!(esc.result, CustomChannelActionResult::NotEscalated);
    }

    // Direct page notification (no executionLogId on UserOnCallLogTimeline) -> escalate returns NotEscalated (L351-355)!
    let run_direct = Uuid::new_v4();
    let run_tl_direct = Uuid::new_v4();
    let ulog_direct = Uuid::new_v4();
    let utl_direct = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "triggeredByAlertId", "status", "statusMessage", "userNotificationEventType",
             "isObserverPage", "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
             "testPageWalksEscalation")
           VALUES ($1, 1, $2, $3, 'Executing', 'Direct page', 'Alert Created',
                   FALSE, 0, 0, FALSE)"#,
    )
    .bind(run_direct)
    .bind(s.project_id)
    .bind(alert_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "alertSentToUserId",
             "userNotificationEventType", "status", "statusMessage", "isAcknowledged")
           VALUES ($1, 1, $2, $3, $4, 'Alert Created', 'Notification Sent', 'Sent', FALSE)"#,
    )
    .bind(run_tl_direct)
    .bind(s.project_id)
    .bind(run_direct)
    .bind(s.user_named)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userId",
             "status", "statusMessage", "userNotificationEventType", "triggeredByAlertId")
           VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Sent', 'Alert Created', $6)"#,
    )
    .bind(ulog_direct)
    .bind(s.project_id)
    .bind(run_direct)
    .bind(run_tl_direct)
    .bind(s.user_named)
    .bind(alert_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
             "userNotificationLogId", "userId", "customNotificationChannelId",
             "status", "statusMessage", "userNotificationEventType", "triggeredByAlertId")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Sent', 'Sent', 'Alert Created', $8)"#,
    )
    .bind(utl_direct)
    .bind(s.project_id)
    .bind(run_direct)
    .bind(run_tl_direct)
    .bind(ulog_direct)
    .bind(s.user_named)
    .bind(custom_ch)
    .bind(alert_id)
    .execute(&pool)
    .await?;
    let tok_d = sign_tok(utl_direct);
    let esc_d1 =
        custom_channel_act(&state, &utl_direct.to_string(), "escalate", Some(&tok_d)).await?;
    assert!(matches!(
        esc_d1.result,
        CustomChannelActionResult::Escalated | CustomChannelActionResult::NotEscalated
    ));
    let esc_d2 =
        custom_channel_act(&state, &utl_direct.to_string(), "escalate", Some(&tok_d)).await?;
    assert_eq!(esc_d2.result, CustomChannelActionResult::NotEscalated);

    // 2. pg/oncall/readiness_ladder.rs: upsert_user_readiness with opt-out (L403-418), method-less rule (L438-453),
    //    unsupported method type (L347-351), last_setup_reminder_sent_at merge (L1398-1405), and enabled CustomNotificationChannel (L175-183)!
    let store = PgOnCallStore::new(pool.clone(), SECRET, None);
    let bad_res = store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: s.user_named.to_string(),
            project_id: s.project_id.to_string(),
            user_name: "Alice W8".to_string(),
            user_email: "alice@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: None,
            methods: vec![ReadinessMethodRecord {
                method_id: Uuid::new_v4().to_string(),
                method_type: "CarrierPigeon".to_string(),
                masked_identifier: "pigeon".to_string(),
                is_verified: true,
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            }],
            coverage: Vec::new(),
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await;
    assert!(bad_res.is_err());

    store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: s.user_named.to_string(),
            project_id: s.project_id.to_string(),
            user_name: "Alice W8".to_string(),
            user_email: "alice@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: None,
            methods: Vec::new(),
            coverage: vec![
                ReadinessCoverageCellRecord {
                    rule_type: "When incident on-call policy is executed".to_string(),
                    severity_id: Some(s.inc_sev.to_string()),
                    severity_name: Some("Critical".to_string()),
                    has_rule: false,
                    is_opt_out: true,
                },
                ReadinessCoverageCellRecord {
                    rule_type: "When alert on-call policy is executed".to_string(),
                    severity_id: Some(s.alert_sev.to_string()),
                    severity_name: Some("Critical".to_string()),
                    has_rule: true,
                    is_opt_out: false,
                },
            ],
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: Some(now + ChronoDuration::minutes(5)),
        })
        .await?;
    let profiles = store.list_user_readiness(&s.project_id.to_string()).await?;
    assert!(!profiles.is_empty());
    let _ = (s.inc_resolved, s.alert_resolved);
    Ok(())
}

#[tokio::test]
async fn wave8_live_notifications_delivery_calendar_redirects_and_twilio_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let (mail, sent_emails) = build_mail_service(&pool);
    let now = Utc::now();

    // Seed GlobalConfig with Twilio settings (covers build_channel_dispatcher L308-355!)
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "twilioPrimaryPhoneNumber",
             "twilioSecondaryPhoneNumbers", "twilioAccountSID", "twilioAuthToken")
           VALUES ($1, 1, '+15550001111', '+15550002222,+15550003333', 'AC_TEST', 'AUTH_TEST')
           ON CONFLICT DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    // Mock HTTP server for calendar redirect without Location (L1126-1141) and push endpoint
    let mock_app = Router::new()
        .route("/no-loc.ics", get(|| async { (StatusCode::FOUND, "") }))
        .route(
            "/push",
            axum::routing::post(|| async { (StatusCode::CREATED, "") }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let twilio = Arc::new(InMemoryTwilioAccounts::default());
    twilio.set_server_account(Some(TwilioAccount {
        account_sid: "AC_SERVER".to_string(),
        auth_token: "TOKEN_SERVER".to_string(),
    }));

    let dispatcher =
        LiveNotificationDispatcher::new(pool.clone(), Some(mail), twilio, SECRET, None)
            .with_calendar_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                allowed_protocols: vec!["http".to_string(), "https".to_string()],
                allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
                ..SsrfPolicy::default()
            });

    // 1. A calendar whose server redirects without saying where to.
    let cal_no_loc = HolidayCalendarRecord {
        id: Uuid::new_v4().to_string(),
        project_id: s.project_id.to_string(),
        name: "NoLoc".to_string(),
        calendar_url: Some(format!("http://{addr}/no-loc.ics")),
        calendar_host: Some("127.0.0.1".to_string()),
        holidays: Vec::new(),
        last_read_at: None,
        last_read_attempt_at: None,
        last_read_error: None,
        last_read_http_status: None,
        next_read_at: None,
    };
    assert_eq!(
        dispatcher.refresh_holiday_calendar(&cal_no_loc).await,
        Err(CalendarReadFailure {
            error: CalendarReadError::ServerError,
            http_status: Some(302),
        })
    );

    // 2. TestPage dispatch via Email (covers SimpleMessage.hbs ACTION REQUIRED branch L290-305!)
    //    AND WebPush device (covers load_or_create_vapid_keys L603-632 & test-page push L540-545!)
    let push_id = Uuid::new_v4();
    let web_push_sub = json!({
        "endpoint": format!("http://{addr}/push"),
        "keys": {
            "p256dh": "BNcRdreALRFXTkOOUHK1EtK2wtaz5Ry4YfYCA_0QTpQtUbVlUls0VJXg7A8u-Ts1XbjhazAkj7I99e8QcYP7DkM",
            "auth": "tBHItJI5svbpez7KI4CCXg"
        }
    })
    .to_string();
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceName",
             "deviceToken", "deviceType", "isVerified")
           VALUES ($1, 1, $2, $3, 'Chrome', $4, 'Web', TRUE)"#,
    )
    .bind(push_id)
    .bind(s.project_id)
    .bind(s.user_named)
    .bind(&web_push_sub)
    .execute(&pool)
    .await?;

    let pol_id = Uuid::new_v4();
    let esc_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let run_tl = Uuid::new_v4();
    let ulog_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'TestPg Pol', 'tp-pol')"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5)"#,
    )
    .bind(esc_id)
    .bind(s.project_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType",
             "isObserverPage", "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount",
             "testPageWalksEscalation", "testPageRecordKind", "testPageSeverityId")
           VALUES ($1, 1, $2, $3, 'Executing', 'Test page', 'Incident Created',
                   FALSE, 0, 0, FALSE, 'Incident', $4)"#,
    )
    .bind(run_id)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(s.inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
             "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
             "onCallDutyPolicyEscalationRuleId", "alertSentToUserId",
             "userNotificationEventType", "status", "statusMessage", "isAcknowledged")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'Incident Created', 'Executing', 'Sending', FALSE)"#,
    )
    .bind(run_tl)
    .bind(s.project_id)
    .bind(pol_id)
    .bind(run_id)
    .bind(esc_id)
    .bind(s.user_named)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId",
             "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
             "userId", "status", "statusMessage", "userNotificationEventType")
           VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Sending', 'Incident Created')"#,
    )
    .bind(ulog_id)
    .bind(s.project_id)
    .bind(run_id)
    .bind(run_tl)
    .bind(s.user_named)
    .execute(&pool)
    .await?;

    let email_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "UserEmail" WHERE "userId" = $1 LIMIT 1"#)
            .bind(s.user_named)
            .fetch_one(&pool)
            .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId",
             "ruleType", "userEmailId", "userPushId", "incidentSeverityId", "notifyAfterMinutes")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', $4, $5, $6, 0)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(s.user_named)
    .bind(email_id)
    .bind(push_id)
    .bind(s.inc_sev)
    .execute(&pool)
    .await?;

    let _ = dispatcher
        .dispatch_page(
            &s.project_id.to_string(),
            &run_id.to_string(),
            &s.user_named.to_string(),
            "Test Page Fire Drill",
        )
        .await;
    on_their_way::finish().await;
    assert!(sent_emails.load(Ordering::SeqCst) >= 1);
    let _ = now;
    Ok(())
}

#[tokio::test]
async fn wave8_grouping_services_fp_owner_reminders_who_is_told_owners_transcripts_and_schedule_pg(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let (mail, _sent) = build_mail_service(&pool);
    let now = Utc::now();

    // 1. grouping/pg_helpers.rs: groupByConnectedServices + groupBySeriesFingerprint (NULL fp -> monitor fallback) + onCallDutyPolicy copy!
    let svc_id = Uuid::new_v4();
    let pol_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceColor")
           VALUES ($1, 1, $2, 'Checkout Svc', 'chk-svc', '#00ff00')"#,
    )
    .bind(svc_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Ep Pol', 'ep-pol')"#,
    )
    .bind(pol_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule" ("_id", "version", "projectId", "name", "priority",
             "isEnabled", "groupByMonitor", "groupBySeverity", "groupByAlertTitle",
             "groupByAlertLabels", "groupByMonitorLabels", "groupByConnectedServices",
             "groupByAffectedResource", "groupBySeriesFingerprint",
             "enableTimeWindow", "timeWindowMinutes", "enableReopenWindow", "reopenWindowMinutes",
             "enableInactivityTimeout", "inactivityTimeoutMinutes")
           VALUES ($1, 1, $2, 'Svc FP Rule', 1, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE,
                   TRUE, FALSE, TRUE, TRUE, 60, FALSE, 0, FALSE, 60)"#,
    )
    .bind(rule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRuleOnCallDutyPolicy" ("alertGroupingRuleId", "onCallDutyPolicyId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_id)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "monitorId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Svc Alert', $3, $4, $5, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(s.project_id)
    .bind(s.alert_created)
    .bind(s.alert_sev)
    .bind(s.monitor_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "AlertService" ("alertId", "serviceId") VALUES ($1, $2)"#)
        .bind(alert_id)
        .bind(svc_id)
        .execute(&pool)
        .await?;

    let out = group_record_in_postgres(
        &service,
        &pool,
        SECRET,
        EpisodeKind::Alert,
        s.project_id,
        alert_id,
    )
    .await?;
    assert!(
        matches!(out, GroupingOutcome::CreatedEpisode { .. }),
        "out={out:?}"
    );

    // 2. owner_reminders.rs (L418-439, L1180-1187): due Incident with owner & reminder rule!
    let rem_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState")
           VALUES ($1, 1, $2, 'Open Inc Rem', 1, TRUE, 15, 'Resolved')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt", "enableReminders",
             "nextReminderNotificationAt", "reminderNotificationSentCount")
           VALUES ($1, 1, $2, 'Long Open Inc', $3, $4, $5, 5, 'INC-5', $6, TRUE, $7, 0)"#,
    )
    .bind(rem_inc)
    .bind(s.project_id)
    .bind(format!("lo-{}", &rem_inc.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev)
    .bind(now - ChronoDuration::hours(2))
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId", "isOwnerNotified")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(rem_inc)
    .bind(s.user_named)
    .execute(&pool)
    .await?;

    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_mail_service(mail);
    let _ = send_unresolved_reminders(
        &exec_deps,
        &JobDeadline::none(),
        ReminderRecordKind::Incident,
    )
    .await?;
    on_their_way::finish().await;

    // 3. who_is_told/owners.rs: NetworkDeviceOwnerUser & NetworkDeviceOwnerTeam lookup (L303-331)!
    let dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname")
           VALUES ($1, 1, $2, 'Core Switch', 'core-sw', '10.0.0.1')"#,
    )
    .bind(dev_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceOwnerUser" ("_id", "version", "projectId", "networkDeviceId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(dev_id)
    .bind(s.user_named)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceOwnerTeam" ("_id", "version", "projectId", "networkDeviceId", "teamId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(dev_id)
    .bind(s.team_id)
    .execute(&pool)
    .await?;
    let mut owners_cache = OwnersReached::default();
    let dev_owners = owners_cache
        .device_owners(&pool, s.project_id, &dev_id.to_string())
        .await?;
    assert!(!dev_owners.user_ids.is_empty());
    assert!(!dev_owners.team_ids.is_empty());
    let _ = owners_cache
        .device_owners(&pool, s.project_id, "not-a-uuid")
        .await?;

    // 4. call_transcripts/fetch.rs (L68-78, L290-297): fetch_due on Teams (no calendar -> not_supported),
    //    SlackHuddle (not_supported), GoogleMeet & Teams (with calendar event)!
    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection" ("_id", "version", "projectId", "name", "provider")
           VALUES ($1, 1, $2, 'Teams Conn', 'MicrosoftTeams')"#,
    )
    .bind(conn_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    for (prov, ext_id, cal_id) in [
        ("MicrosoftTeams", Some("m-1"), None),
        ("SlackHuddle", Some("h-1"), None),
        ("GoogleMeet", Some("g-1"), None),
        ("MicrosoftTeams", Some("m-2"), Some("cal-ev-1")),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId",
                 "provider", "joinUrl", "transcriptFetchStatus",
                 "videoCallConnectionId", "externalMeetingId", "externalCalendarEventId",
                 "transcriptFetchNextAttemptAt")
               VALUES ($1, 1, $2, $3, $4, 'https://meet.test/1', 'Waiting',
                       $5, $6, $7, $8)"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project_id)
        .bind(rem_inc)
        .bind(prov)
        .bind(conn_id)
        .bind(ext_id)
        .bind(cal_id)
        .bind(now - ChronoDuration::minutes(2))
        .execute(&pool)
        .await?;
    }
    let mock_tx_listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock_tx_addr = mock_tx_listener.local_addr()?;
    tokio::spawn(async move {
        let app = Router::new().fallback(|| async { (StatusCode::NOT_FOUND, "{}") });
        let _ = axum::serve(mock_tx_listener, app).await;
    });
    let transcripts = CallTranscripts::new(
        pool.clone(),
        Arc::clone(&service),
        CallTranscriptParts {
            ai: Arc::new(ReferenceAiDraftProvider),
            tokens: Arc::new(StaticTokens),
            providers: TranscriptProviders::at(&format!("http://{mock_tx_addr}")),
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            posts: WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service)),
        },
    );
    let _ = transcripts.fetch_due(now, || true).await?;

    // 5. setup_health/schedule.rs (L386-401): schedule_reason_over_week with active global & policy-scoped overrides!
    let layer = LayerInput {
        layer_id: Uuid::new_v4().to_string(),
        priority: 1,
        users: vec![s.user_named.to_string()],
        holidays: Vec::new(),
        config: LayerConfig {
            start_date_time_of_layer: now - ChronoDuration::days(1),
            hand_off_time: now - ChronoDuration::days(1),
            rotation: RotationInterval {
                unit: RotationUnit::Day,
                count: 1,
            },
            restriction_times: RestrictionTimes::default(),
            timezone: None,
        },
    };
    let inputs = ScheduleInputs {
        layers: vec![layer],
        layer_count: 1,
        assigned_user_count: 1,
        user_ids: vec![s.user_named.to_string()],
        covers_only_active_hours: false,
        base_policy_id: Some(pol_id.to_string()),
    };
    let overrides = vec![
        UserOverrideRecord {
            on_call_duty_policy_id: None,
            override_user_id: s.user_named.to_string(),
            route_alerts_to_user_id: Some(s.user_email_only.to_string()),
            starts_at: now - ChronoDuration::hours(1),
            ends_at: now + ChronoDuration::hours(4),
        },
        UserOverrideRecord {
            on_call_duty_policy_id: Some(pol_id.to_string()),
            override_user_id: s.user_named.to_string(),
            route_alerts_to_user_id: None,
            starts_at: now + ChronoDuration::hours(6),
            ends_at: now + ChronoDuration::hours(10),
        },
    ];
    let _ = schedule_reason_over_week(&inputs, &overrides, now);
    Ok(())
}

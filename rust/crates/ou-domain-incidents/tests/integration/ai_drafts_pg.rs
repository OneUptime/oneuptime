//! "Generate with AI" writes from the record (#14462): each route's draft is asked for with
//! the record, its state timeline, its notes as the caller may read them and the rest Node's
//! context builders read, under Node's prompt; and the AI log names what was drafted, by
//! Node's feature label. Over the real routes, on live PostgreSQL, with a model that only
//! records what it is asked. And what OneUptime AI does by itself when an incident or an alert
//! resolves: its postmortem draft, and the grade of its investigation.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::llm_provider_choice::RuleLlmProviderChoice;
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::usage::AiUsage;
use ou_ai::{
    AiLogRequest, AiLogResponse, AiService, LLMClient, ProjectLlm,
    INTERACTIVE_AI_GENERATION_TIMEOUT_MS,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceUpdateKind};
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PermissionScope, PgHookRegistry, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::draft_context::DraftContextReader;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::postmortem_drafts::PostmortemDrafter;
use ou_domain_incidents::state::{
    AiDraftProvider, DraftKind, DraftRequest, IncidentsDomainState, IncidentsSharedParts,
    ManualClock, NoteAudience, RecordingNotificationDispatcher, ReferenceTranscriptProvider,
};
use ou_domain_incidents::{build_router, LiveAiDraftProvider};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::DashboardUrl;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type DrafterWithChannels = (Arc<PgService>, PostmortemDrafter, Arc<RecordedChannels>);
/// A version in a postmortem's history: its name, its kind and its text.
type PostmortemVersion = (Option<String>, String, Option<String>);

const PROJ: &str = "11111111-1111-4111-8111-111111111111";
const ADA: &str = "22222222-2222-4222-8222-222222222222";
const GRACE: &str = "33333333-3333-4333-8333-333333333333";
const TEAM_1: &str = "99999999-9999-4999-8999-999999999991";
const MON_STATUS: &str = "88888888-8888-4888-8888-888888888883";
const INC_STATE: &str = "77777777-7777-4777-8777-777777777771";
const INC_RESOLVED: &str = "77777777-7777-4777-8777-777777777773";
const ALERT_STATE: &str = "77777777-7777-4777-8777-777777777772";
const INC_SEV: &str = "88888888-8888-4888-8888-888888888881";
const ALERT_SEV: &str = "88888888-8888-4888-8888-888888888882";
const SM_STATE: &str = "77777777-7777-4777-8777-777777777774";
const MON_1: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1";
const LABEL_1: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2";
const SLO_1: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb3";
/// An incident with a timeline, notes, calls, monitors, labels and an SLO.
const INC_1: &str = "55555555-5555-4555-8555-555555555551";
/// A private incident nobody owns.
const INC_2: &str = "55555555-5555-4555-8555-555555555552";
/// An incident with nothing recorded but its title.
const INC_3: &str = "55555555-5555-4555-8555-555555555553";
const INC_4: &str = "55555555-5555-4555-8555-555555555554";
const INC_5: &str = "55555555-5555-4555-8555-555555555555";
const ALERT_1: &str = "66666666-6666-4666-8666-666666666661";
const EP_1: &str = "cccccccc-cccc-4ccc-8ccc-ccccccccccc1";
const SM_1: &str = "dddddddd-dddd-4ddd-8ddd-ddddddddddd1";
const GLOBAL_CONFIG_ID: &str = "00000000-0000-0000-0000-000000000000";

const REPLY: &str = "Drafted by the model.";

/// The project's AI context, as its team wrote it.
const AI_CONTEXT: &str = "Payments run on pg-main; the SRE team owns checkout.";

/// A model that answers every request with [`REPLY`], or what a test tells it to, and records
/// what it was asked. The LLM provider a rule picks is decided as the server's AI service
/// decides it, on the test database.
#[derive(Debug, Default)]
struct RecordingLlm {
    requests: Mutex<Vec<AiLogRequest>>,
    decider: Mutex<Option<Arc<AiService>>>,
    reply: Mutex<Option<String>>,
    /// What people do, in SQL, while the model writes its next answer.
    meanwhile: Mutex<Option<(PgPool, String)>>,
    /// What they do that is not seen before the answer is being saved.
    as_it_is_saved: Mutex<Option<(PgPool, String)>>,
}

/// Runs `sql` in a transaction that is committed once another write waits for it.
async fn commit_once_waited_for(pool: PgPool, sql: String) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(&mut *transaction)
        .await?;
    tokio::spawn(async move {
        for _ in 0..1_000 {
            let is_waited_for: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                    WHERE datname = current_database() AND wait_event_type = 'Lock')"#,
            )
            .fetch_one(&pool)
            .await?;
            if is_waited_for {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        transaction.commit().await
    });
    Ok(())
}

impl RecordingLlm {
    fn taken(&self) -> Vec<AiLogRequest> {
        std::mem::take(&mut *self.requests.lock())
    }
}

#[async_trait]
impl ProjectLlm for RecordingLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn decide_llm_provider(
        &self,
        project_id: Uuid,
        picked_provider_id: Option<Uuid>,
    ) -> RuleLlmProviderChoice {
        let decider = self.decider.lock().clone();
        match decider {
            Some(decider) => {
                decider
                    .decide_llm_provider(project_id, picked_provider_id)
                    .await
            }
            None => RuleLlmProviderChoice::as_picked(picked_provider_id),
        }
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.feature = Some(request.feature.clone());
        self.requests.lock().push(request);
        let meanwhile = self.meanwhile.lock().take();
        if let Some((pool, sql)) = meanwhile {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&pool)
                .await
                .map_err(|error| DbError::BadData(error.to_string()))?;
        }
        let as_it_is_saved = self.as_it_is_saved.lock().take();
        if let Some((pool, sql)) = as_it_is_saved {
            commit_once_waited_for(pool, sql)
                .await
                .map_err(|error| DbError::BadData(error.to_string()))?;
        }
        let reply = self.reply.lock().clone();
        Ok(AiLogResponse {
            content: reply.unwrap_or_else(|| REPLY.to_string()),
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// The server's AI service on the test database, for what it decides before a call.
fn ai_service_on(pool: &PgPool) -> AiService {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgAiStore::new(pool.clone(), service));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    AiService::new(
        store.clone(),
        store.clone(),
        store,
        usage,
        billing,
        Arc::new(LLMClient::new()),
    )
}

async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{ADA}', 'Ada Lovelace', 'ada@example.com', 'ada-1', 1, now(), now()),
                  ('{GRACE}', NULL, 'grace@example.com', 'grace-2', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "aiContext", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Acme Corp', 'acme-corp-1', '  {AI_CONTEXT}  ', 1, now(), now());
           INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{TEAM_1}', '{PROJ}', 'SRE Primary', 'sre-primary-1', 1, now(), now());
           INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{TEAM_1}', '{PROJ}', '{ADA}', true, now(), 1, now(), now());
           INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version", "createdAt", "updatedAt")
           VALUES ('{MON_STATUS}', '{PROJ}', 'Operational', 'operational-1', '#16a34a', 1, true, 1, now(), now());
           INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES ('{INC_STATE}', '{PROJ}', 'Investigating', 'investigating-1', '#dc2626', 1, true, false, false, 1, now(), now()),
                  ('{INC_RESOLVED}', '{PROJ}', 'Resolved', 'resolved-1', '#16a34a', 3, false, false, true, 1, now(), now());
           INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES ('{ALERT_STATE}', '{PROJ}', 'Triggered', '#dc2626', 1, true, false, false, 1, now(), now());
           INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ('{INC_SEV}', '{PROJ}', 'Critical Incident', 'crit-inc-1', '#dc2626', 1, 1, now(), now());
           INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ('{ALERT_SEV}', '{PROJ}', 'Critical Alert', 'crit-alt-1', '#dc2626', 1, 1, now(), now());
           INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order", "isOngoingState", "version", "createdAt", "updatedAt")
           VALUES ('{SM_STATE}', '{PROJ}', 'Ongoing', 'ongoing-1', '#f59e0b', 2, true, 1, now(), now());
           INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version", "createdAt", "updatedAt")
           VALUES ('{MON_1}', '{PROJ}', 'Checkout API', 'checkout-api-1', 'Manual', '{MON_STATUS}', 1, now(), now());
           INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
           VALUES ('{LABEL_1}', '{PROJ}', 'payments', 'payments-1', '#000000', 1, now(), now());
           INSERT INTO "ServiceLevelObjective" ("_id", "projectId", "name", "slug", "targetPercentage", "version", "createdAt", "updatedAt")
           VALUES ('{SLO_1}', '{PROJ}', 'Checkout availability', 'checkout-availability-1', 99.9, 1, now(), now());

           INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "rootCause", "remediationNotes", "isPrivate", "version", "createdAt", "updatedAt")
           VALUES ('{INC_1}', '{PROJ}', 'API Outage', 'Elevated 500s on checkout', 'api-outage-1', '{INC_RESOLVED}', '{INC_SEV}', 1, 'INC-1', 'Connection pool exhausted', 'Raised the pool size', false, 1, '2026-03-05T05:10:00Z', now()),
                  ('{INC_2}', '{PROJ}', 'Replica lag', 'Replica 3 behind', 'replica-lag-2', '{INC_STATE}', '{INC_SEV}', 2, 'INC-2', NULL, NULL, true, 1, '2026-03-05T05:12:00Z', now()),
                  ('{INC_3}', '{PROJ}', 'Mystery blip', NULL, 'mystery-blip-3', '{INC_STATE}', '{INC_SEV}', 3, 'INC-3', NULL, NULL, false, 1, '2026-03-01T09:00:00Z', now());
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{INC_1}', '{MON_1}');
           INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ('{INC_1}', '{LABEL_1}');
           INSERT INTO "IncidentServiceLevelObjective" ("incidentId", "serviceLevelObjectiveId") VALUES ('{INC_1}', '{SLO_1}');
           INSERT INTO "IncidentStateTimeline" ("_id", "projectId", "incidentId", "incidentStateId", "createdByUserId", "rootCause", "startsAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{INC_1}', '{INC_STATE}', '{ADA}', NULL, '2026-03-05T05:14:00Z', 1, now(), now()),
                  (gen_random_uuid(), '{PROJ}', '{INC_1}', '{INC_RESOLVED}', NULL, 'Pool limit reached', '2026-03-05T05:40:00Z', 1, now(), now());
           INSERT INTO "IncidentInternalNote" ("_id", "projectId", "incidentId", "createdByUserId", "note", "postedAt", "savedFromChatMessage", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{INC_1}', '{ADA}', 'Rolled back deploy 42', '2026-03-05T05:20:00Z', NULL, 1, '2026-03-05T05:20:00Z', now()),
                  (gen_random_uuid(), '{PROJ}', '{INC_1}', '{ADA}', 'DB pool at 100% on pg-main', '2026-03-05T05:18:00Z', '{{"workspaceType": "Slack", "authorName": "Priya Shah"}}', 1, '2026-03-05T05:30:00Z', now());
           INSERT INTO "IncidentPublicNote" ("_id", "projectId", "incidentId", "createdByUserId", "note", "postedAt", "isPublished", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{INC_1}', '{ADA}', 'We are investigating elevated errors', '2026-03-05T05:25:00Z', true, 1, '2026-03-05T05:25:00Z', now()),
                  (gen_random_uuid(), '{PROJ}', '{INC_1}', '{ADA}', 'Waiting for approval: blame the vendor', '2026-03-05T05:26:00Z', false, 1, '2026-03-05T05:26:00Z', now());
           INSERT INTO "IncidentVideoCall" ("_id", "projectId", "incidentId", "provider", "joinUrl", "transcript", "transcriptAddedAt", "callSummary", "callSummaryStatus", "rootCauseSuggestionStatus", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{INC_1}', 'Zoom', 'https://zoom.us/j/1',
                   E'00:00:05\tPriya\tPool is at 100%\n00:01:10\tSam\tRaising the limit', now(),
                   '{{"version": 1, "runId": "r1", "generatedAt": "2026-03-05T06:00:00Z",
                     "rootCause": {{"outcome": "Suggested", "summary": "The pool ran out of connections.", "basis": "StatedOnCall",
                                   "citations": [{{"line": 1, "time": "00:00:05", "speaker": "Priya", "text": "Pool is at 100%"}}]}},
                     "findings": [{{"text": "Pool at 100%", "kind": "Confirmed", "citations": [{{"line": 1, "text": "Pool is at 100%"}}]}}],
                     "stepsTried": [], "decisions": [{{"text": "Raise the pool limit", "citations": []}}],
                     "actions": [{{"text": "Add pool alerts", "owner": "Sam", "citations": []}}],
                     "openQuestions": [], "linesRead": 2, "partsRead": 1}}',
                   'Ready', 'Accepted', 1, '2026-03-05T05:15:00Z', now()),
                  (gen_random_uuid(), '{PROJ}', '{INC_1}', 'GoogleMeet', 'https://meet.google.com/abc',
                   E'00:00:01\tSam\tChecking replicas', now(), NULL, 'Failed', NULL, 1, '2026-03-05T05:16:00Z', now()),
                  (gen_random_uuid(), '{PROJ}', '{INC_1}', 'Zoom', 'https://zoom.us/j/2',
                   NULL, NULL, NULL, NULL, NULL, 1, '2026-03-05T05:17:00Z', now());

           INSERT INTO "Alert" ("_id", "projectId", "title", "description", "monitorId", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "version", "createdAt", "updatedAt")
           VALUES ('{ALERT_1}', '{PROJ}', 'High Latency', 'p99 > 2s', '{MON_1}', '{ALERT_STATE}', '{ALERT_SEV}', 1, 'ALT-1', 1, '2026-03-06T08:00:00Z', now());
           INSERT INTO "AlertLabel" ("alertId", "labelId") VALUES ('{ALERT_1}', '{LABEL_1}');
           INSERT INTO "AlertStateTimeline" ("_id", "projectId", "alertId", "alertStateId", "createdByUserId", "rootCause", "startsAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ALERT_1}', '{ALERT_STATE}', NULL, 'Cache misses after deploy', '2026-03-06T08:00:00Z', 1, now(), now());
           INSERT INTO "AlertInternalNote" ("_id", "projectId", "alertId", "createdByUserId", "note", "postedAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ALERT_1}', '{ADA}', 'Warming the cache by hand', '2026-03-06T08:05:00Z', 1, now(), now());

           INSERT INTO "IncidentEpisode" ("_id", "projectId", "title", "description", "currentIncidentStateId", "incidentSeverityId", "episodeNumber", "episodeNumberWithPrefix", "rootCause", "version", "createdAt", "updatedAt")
           VALUES ('{EP_1}', '{PROJ}', 'Checkout degradation', 'Several checkout incidents', '{INC_STATE}', '{INC_SEV}', 7, 'EP-7', 'Shared database saturation', 1, '2026-03-05T05:11:00Z', now());
           INSERT INTO "IncidentEpisodeLabel" ("incidentEpisodeId", "labelId") VALUES ('{EP_1}', '{LABEL_1}');
           INSERT INTO "IncidentEpisodeMember" ("_id", "projectId", "incidentEpisodeId", "incidentId", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{EP_1}', '{INC_1}', 1, '2026-03-05T05:11:00Z', now()),
                  (gen_random_uuid(), '{PROJ}', '{EP_1}', '{INC_2}', 1, '2026-03-05T05:13:00Z', now());
           INSERT INTO "IncidentEpisodeStateTimeline" ("_id", "projectId", "incidentEpisodeId", "incidentStateId", "createdByUserId", "startsAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{EP_1}', '{INC_STATE}', '{GRACE}', '2026-03-05T05:11:00Z', 1, now(), now());
           INSERT INTO "IncidentEpisodeInternalNote" ("_id", "projectId", "incidentEpisodeId", "createdByUserId", "note", "postedAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{EP_1}', '{ADA}', 'Paged the database on-call', '2026-03-05T05:21:00Z', 1, now(), now());

           INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "description", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version", "createdAt", "updatedAt")
           VALUES ('{SM_1}', '{PROJ}', 'Database upgrade', 'Upgrading pg-main to 17', 'database-upgrade-1', '{SM_STATE}', '2026-03-10T02:00:00Z', '2026-03-10T04:00:00Z', 1, '2026-03-08T12:00:00Z', now());
           INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId") VALUES ('{SM_1}', '{MON_1}');
           INSERT INTO "ScheduledMaintenanceLabel" ("scheduledMaintenanceId", "labelId") VALUES ('{SM_1}', '{LABEL_1}');
           INSERT INTO "ScheduledMaintenanceStateTimeline" ("_id", "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId", "createdByUserId", "startsAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{SM_1}', '{SM_STATE}', '{ADA}', '2026-03-10T02:00:00Z', 1, now(), now());
           INSERT INTO "ScheduledMaintenanceInternalNote" ("_id", "projectId", "scheduledMaintenanceId", "createdByUserId", "note", "postedAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{SM_1}', '{ADA}', 'Replica promoted', '2026-03-10T02:30:00Z', 1, now(), now());
           INSERT INTO "ScheduledMaintenancePublicNote" ("_id", "projectId", "scheduledMaintenanceId", "createdByUserId", "note", "postedAt", "isPublished", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{SM_1}', '{ADA}', 'Maintenance has started', '2026-03-10T02:01:00Z', true, 1, '2026-03-10T02:01:00Z', now()),
                  (gen_random_uuid(), '{PROJ}', '{SM_1}', '{ADA}', 'Waiting for approval: extended window', '2026-03-10T02:02:00Z', false, 1, '2026-03-10T02:02:00Z', now());"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// The routes on `pool`, drafting with `llm`; Ada owns the project, and Grace may read
/// incidents, episodes with their state changes and public notes, write public notes and edit
/// episodes, but not read internal notes or the state changes of an incident.
struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    router: Router,
    llm: Arc<RecordingLlm>,
    products: ServerProducts,
    ada: String,
    grace: String,
}

impl World {
    async fn new() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        seed(&pool).await?;

        let auth = Arc::new(InMemoryAuthResolver::new("ai-drafts-jwt-secret"));
        auth.add_project(ProjectAuthState {
            project_id: PROJ.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let global = UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        };
        auth.set_user_global_permissions(ADA, global.clone());
        auth.set_user_global_permissions(GRACE, global);
        auth.set_user_tenant_permissions(
            ADA,
            PROJ,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            vec![TEAM_1.to_string()],
        );
        auth.set_user_tenant_permissions(
            GRACE,
            PROJ,
            UserTenantAccessPermission {
                permissions: [
                    "ReadProjectIncident",
                    "CreateIncidentPublicNote",
                    "ReadIncidentPublicNote",
                    "ReadIncidentEpisode",
                    "ReadIncidentEpisodeStateTimeline",
                    "EditIncidentEpisode",
                ]
                .into_iter()
                .map(UserPermission::allow)
                .collect(),
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = |user_id: &str| {
            auth.sign_user_jwt(&UserSessionClaims {
                user_id: user_id.to_string(),
                session_id: None,
                is_master_admin: false,
                exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
            })
        };
        let (ada, grace) = (token(ADA)?, token(GRACE)?);

        let llm = Arc::new(RecordingLlm::default());
        *llm.decider.lock() = Some(Arc::new(ai_service_on(&pool)));
        let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None));
        let state = IncidentsDomainState::new(
            auth,
            Arc::new(PgIncidentsStore::new(pool.clone())),
            oncall_store.clone(),
            Arc::new(
                LiveAiDraftProvider::new(llm.clone(), pool.clone())
                    .with_encryption_secret("test-secret"),
            ),
            Arc::new(ReferenceTranscriptProvider::default()),
            Arc::new(RecordingNotificationDispatcher::paging_through(
                oncall_store,
            )),
            "test-secret",
            Arc::new(ManualClock::new(Utc::now())),
            IncidentsSharedParts::in_process(),
        );
        let products = ServerProducts::new(
            Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            )),
            "",
            false,
        );
        state.set_server_products(products.clone());
        Ok(Some(Self {
            _db: db,
            pool,
            router: build_router(state),
            llm,
            products,
            ada,
            grace,
        }))
    }

    async fn post(
        &self,
        uri: &str,
        token: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .header(HEADER_PROJECT_ID, PROJ)
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})),
        ))
    }

    /// The one request the model was asked, since the last.
    fn asked(&self) -> Result<AiLogRequest, Box<dyn std::error::Error>> {
        let mut taken = self.llm.taken();
        if taken.len() != 1 {
            return Err(format!("the model was asked {} times", taken.len()).into());
        }
        Ok(taken.remove(0))
    }
}

/// The system prompt and the data the model was given.
fn prompt_of(request: &AiLogRequest) -> (&str, &str) {
    (
        request.messages.first().map_or("", |m| m.content.as_str()),
        request.messages.get(1).map_or("", |m| m.content.as_str()),
    )
}

fn uuid(text: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(text)
}

const AI_CONTEXT_SECTION: &str = "<project_ai_context source=\"project\">\nPayments run on pg-main; the SRE team owns checkout.\n</project_ai_context>\n\n---\n\n";

#[tokio::test]
async fn an_incident_postmortem_is_written_from_its_timeline_notes_calls_and_ai_context(
) -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };

    // The Dashboard's postmortem workspace, with no template picked.
    let (status, body) = w
        .post(
            &format!("/incident/generate-postmortem-from-ai/{INC_1}"),
            &w.ada,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "postmortemNote": REPLY }));

    let asked = w.asked()?;
    assert_eq!(asked.feature, "Incident Postmortem");
    assert_eq!(asked.incident_id, Some(uuid(INC_1)?));
    assert_eq!(asked.alert_id, None);
    assert_eq!(asked.user_id, Some(uuid(ADA)?));
    assert_eq!(asked.project_id, uuid(PROJ)?);
    assert_eq!(asked.max_tokens, Some(8192));
    assert_eq!(asked.temperature, Some(0.2));
    assert_eq!(
        asked.request_timeout_in_ms,
        Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS)
    );
    assert_eq!(asked.request_retries, Some(0));
    assert!(!asked.store_content_previews);

    let (system, data) = prompt_of(&asked);
    // The project's AI context first, then Node's postmortem prompt with its grounding rules.
    assert!(
        system.starts_with("# About this project, from its team\n\n"),
        "{system}"
    );
    assert!(system.contains(AI_CONTEXT_SECTION), "{system}");
    assert!(system.ends_with(
        "- If a section needs information the data does not contain, write \"Not available in the incident record\" instead of guessing.\n- A root cause marked as suggested by AI and not confirmed by a responder is a hypothesis: say so, and never present it as the confirmed cause.\n- Never fabricate numbers or state confidence levels."
    ), "{system}");

    assert!(data.starts_with(
        "Based on the following incident data, please generate a comprehensive incident postmortem:\n\n# Incident Information\n\n**Title:** API Outage\n\n**Description:** Elevated 500s on checkout\n\n**Severity:** Critical Incident\n\n**Current State:** Resolved\n\n**Created At:** Mar 5, 2026, 05:10 UTC\n\n**Affected Monitors:** Checkout API\n\n**Affected SLOs:** Checkout availability\n\n**Labels:** payments\n\n**Root Cause:** Connection pool exhausted\n\n**Remediation Notes:** Raised the pool size\n\n"
    ), "{data}");
    // Its state changes, who made each and the cause noted with it.
    assert!(data.contains(
        "# State Timeline\n\n- **Mar 5, 2026, 05:14 UTC**: State changed to **Investigating** by Ada Lovelace\n- **Mar 5, 2026, 05:40 UTC**: State changed to **Resolved** by System\n  - Root cause noted: Pool limit reached\n\n"
    ), "{data}");
    // Its internal notes in the order they belong in, a saved chat message as its author's.
    assert!(data.contains(
        "# Internal Notes (Private)\n\n**[Mar 5, 2026, 05:18 UTC] Priya Shah (via Slack, saved by Ada Lovelace):**\nDB pool at 100% on pg-main\n\n**[Mar 5, 2026, 05:20 UTC] Ada Lovelace:**\nRolled back deploy 42\n\n"
    ), "{data}");
    // What subscribers were told; a note waiting for approval was told to nobody.
    assert!(data.contains(
        "# Public Notes\n\n**[Mar 5, 2026, 05:25 UTC] Ada Lovelace:**\nWe are investigating elevated errors\n\n"
    ), "{data}");
    assert!(!data.contains("blame the vendor"), "{data}");
    // What the calls said: the summary when there is one, else the transcript; a call with no
    // transcript is not one.
    assert!(data.ends_with(
        "# Incident Calls\n\n## Zoom meeting (1 minute, 2 speakers, 2 remarks)\n\nWhat OneUptime AI read in the call's transcript:\n\n- Root cause from the call (used as the root cause by a responder; stated on the call): The pool ran out of connections.\n  - [00:00:05] Priya: Pool is at 100%\n- Findings:\n  - (confirmed on the call) Pool at 100%\n- Decisions:\n  - Raise the pool limit\n- Follow-up actions:\n  - Add pool alerts (owner: Sam)\n\n## Google Meet call (1 speaker, 1 remark)\n\nThe call's transcript (OneUptime AI has not read it):\n\n[00:00:01] Sam: Checking replicas\n\n"
    ), "{data}");

    // A template is filled in from the same data, and nothing else.
    let (status, body) = w
        .post(
            &format!("/incident/generate-postmortem-from-ai/{INC_1}"),
            &w.ada,
            json!({ "template": "## Root Cause\n\n## Timeline\n" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = w.asked()?;
    let (system, data) = prompt_of(&asked);
    assert!(system.contains(AI_CONTEXT_SECTION), "{system}");
    assert!(
        system.ends_with(
            "TEMPLATE TO FILL (use this exact structure):\n\n## Root Cause\n\n## Timeline\n"
        ),
        "{system}"
    );
    assert!(data.starts_with(
        "Fill in the template above using ONLY the following incident data. Output only the filled template, nothing else:\n\n# Incident Information\n\n**Title:** API Outage\n\n"
    ), "{data}");
    assert!(data.contains("Rolled back deploy 42"), "{data}");
    Ok(())
}

#[tokio::test]
async fn an_incident_with_only_a_title_is_drafted_under_rules_that_say_so() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let (status, body) = w
        .post(
            &format!("/incident/generate-postmortem-from-ai/{INC_3}"),
            &w.ada,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = w.asked()?;
    let (system, data) = prompt_of(&asked);
    // All there is: no timeline, notes or calls are made up for it...
    assert_eq!(
        data,
        "Based on the following incident data, please generate a comprehensive incident postmortem:\n\n# Incident Information\n\n**Title:** Mystery blip\n\n**Description:** N/A\n\n**Severity:** Critical Incident\n\n**Current State:** Investigating\n\n**Created At:** Mar 1, 2026, 09:00 UTC\n\n"
    );
    // ...and the model is told to say what the record does not hold, not to guess it.
    assert!(system.contains(
        "- Use ONLY facts that appear in the provided incident data. Do NOT invent root causes, timelines, metrics, customer impact, or actions the data does not support.\n- If a section needs information the data does not contain, write \"Not available in the incident record\" instead of guessing."
    ), "{system}");

    // A public note of it says what is not known is still being investigated.
    let (status, body) = w
        .post(
            &format!("/incident/generate-note-from-ai/{INC_3}"),
            &w.ada,
            json!({ "noteType": "public" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = w.asked()?;
    let (system, _) = prompt_of(&asked);
    assert!(system.contains(
        "- If something is not known from the data, say it is still being investigated rather than guessing."
    ), "{system}");
    Ok(())
}

#[tokio::test]
async fn incident_notes_are_written_from_what_their_writer_may_read() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };

    // The owner's internal note, from the Dashboard's note form.
    let (status, body) = w
        .post(
            &format!("/incident/generate-note-from-ai/{INC_1}"),
            &w.ada,
            json!({ "noteType": "internal", "template": "" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "note": REPLY }));
    let asked = w.asked()?;
    assert_eq!(asked.feature, "Incident Internal Note");
    assert_eq!(asked.incident_id, Some(uuid(INC_1)?));
    assert_eq!(asked.user_id, Some(uuid(ADA)?));
    assert_eq!(asked.max_tokens, Some(4096));
    let (system, data) = prompt_of(&asked);
    // A note's prompt has no AI context, and its data no remediation notes or calls.
    assert!(system.starts_with(
        "You are an expert Site Reliability Engineer (SRE). Your task is to generate an internal incident note for the response team."
    ), "{system}");
    assert!(data.starts_with(
        "Based on the following incident data, please generate an internal technical incident note:\n\n# Incident Information\n\n**Title:** API Outage\n\n"
    ), "{data}");
    assert!(
        data.contains("**Root Cause:** Connection pool exhausted\n\n# State Timeline\n\n"),
        "{data}"
    );
    assert!(
        data.contains("Root cause noted: Pool limit reached"),
        "{data}"
    );
    assert!(data.contains("DB pool at 100% on pg-main"), "{data}");
    assert!(
        data.contains("We are investigating elevated errors"),
        "{data}"
    );
    assert!(!data.contains("Remediation"), "{data}");
    assert!(!data.contains("# Incident Calls"), "{data}");

    // Grace may write public notes but not read internal ones, nor the incident's state changes:
    // her draft is written without them, and the AI log names her.
    let (status, body) = w
        .post(
            &format!("/incident/generate-note-from-ai/{INC_1}"),
            &w.grace,
            json!({ "noteType": "public" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = w.asked()?;
    assert_eq!(asked.feature, "Incident Public Note");
    assert_eq!(asked.incident_id, Some(uuid(INC_1)?));
    assert_eq!(asked.user_id, Some(uuid(GRACE)?));
    let (system, data) = prompt_of(&asked);
    assert!(system.starts_with(
        "You are an expert incident communicator. Your task is to generate a public incident note"
    ), "{system}");
    assert!(data.starts_with(
        "Based on the following incident data, please generate a customer-facing public incident note:\n\n"
    ), "{data}");
    assert!(!data.contains("# Internal Notes (Private)"), "{data}");
    assert!(!data.contains("Rolled back deploy 42"), "{data}");
    assert!(!data.contains("DB pool at 100%"), "{data}");
    assert!(data.contains(
        "# Public Notes\n\n**[Mar 5, 2026, 05:25 UTC] Ada Lovelace:**\nWe are investigating elevated errors\n\n"
    ), "{data}");
    assert!(!data.contains("State changed to"), "{data}");
    Ok(())
}

/// The state changes and the calls of an incident each have a permission of their own: a draft is
/// written from the parts that its writer may read.
#[tokio::test]
async fn a_draft_reads_the_parts_of_an_incident_that_its_writer_may_read() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(w.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let incident = uuid(INC_1)?;
    for (roles, has_state_changes, has_calls) in [
        (&["ReadProjectIncident"][..], false, false),
        (
            &["ReadProjectIncident", "ReadIncidentStateTimeline"][..],
            true,
            false,
        ),
        (
            &["ReadProjectIncident", "ReadIncidentVideoCall"][..],
            false,
            true,
        ),
        (&["IncidentViewer"][..], true, true),
    ] {
        let held = UserTenantAccessPermission {
            permissions: roles
                .iter()
                .map(|role| UserPermission::allow(*role))
                .collect(),
            is_sso_sign_in_awaited: false,
        };
        let reader = InteractionProps {
            tenant_id: Some(PROJ.to_string()),
            user_id: Some(GRACE.to_string()),
            user_tenant_access_permission: HashMap::from([(PROJ.to_string(), held)]),
            ..InteractionProps::default()
        };
        let read = DraftContextReader::for_everyone(&w.pool, &service, &reader);
        let data = read.incident(incident, true).await?.ok_or("no incident")?;
        assert_eq!(data.title.as_deref(), Some("API Outage"));
        assert_eq!(
            (!data.state_timeline.is_empty(), !data.calls.is_empty()),
            (has_state_changes, has_calls),
            "{roles:?}"
        );
    }
    Ok(())
}

/// A draft is read, and gone on with in the Dashboard's editor, before anybody checked it: a
/// picture in it is asked for nowhere, and a link says where it leads. Code stays as it is where
/// the editor shows it as code.
#[tokio::test]
async fn a_draft_loads_no_picture_and_hides_no_address() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let code = "```rust\nhandlers[name](event);\n```";
    let drafted = format!(
        "See ![the graph](https://example.com/graph.png) and [the runbook](https://example.com/runbook).\n\n{code}\n\n~~~\n![the graph](https://example.com/graph.png)\n~~~"
    );
    let kept = format!(
        "See \\![the graph]\u{2060}(https://example.com/graph.png) and [the runbook]\u{2060}(https://example.com/runbook).\n\n{code}\n\n~~~\n![the graph]\u{2060}(https://example.com/graph.png)\n~~~"
    );
    *w.llm.reply.lock() = Some(drafted);
    for (uri, column) in [
        (
            format!("/incident/generate-postmortem-from-ai/{INC_1}"),
            "postmortemNote",
        ),
        (format!("/incident/generate-note-from-ai/{INC_1}"), "note"),
        (
            format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
            "postmortemNote",
        ),
        (format!("/alert/generate-note-from-ai/{ALERT_1}"), "note"),
        (
            format!("/scheduled-maintenance/generate-note-from-ai/{SM_1}"),
            "note",
        ),
    ] {
        let (status, body) = w.post(&uri, &w.ada, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body[column], kept, "{uri}");
    }

    // So is the postmortem it drafts by itself.
    let (_, drafter) = w.drafter()?;
    w.want_draft(INC_RESOLVED).await?;
    assert_eq!(drafter.write_wanted().await?, 1);
    assert_eq!(w.postmortem_of(INC_3).await?.0, kept);
    Ok(())
}

#[tokio::test]
async fn an_alert_note_is_written_from_the_alert_and_logged_as_one() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let (status, body) = w
        .post(
            &format!("/alert/generate-note-from-ai/{ALERT_1}"),
            &w.ada,
            json!({ "template": "" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "note": REPLY }));
    let asked = w.asked()?;
    assert_eq!(asked.feature, "Alert Internal Note");
    assert_eq!(asked.alert_id, Some(uuid(ALERT_1)?));
    assert_eq!(asked.incident_id, None);
    assert_eq!(asked.user_id, Some(uuid(ADA)?));
    assert_eq!(asked.max_tokens, Some(4096));
    let (system, data) = prompt_of(&asked);
    assert!(system.ends_with(
        "- If something a section needs is not in the data, write \"Not available in the alert record\" instead of guessing.\n- Never fabricate numbers or state confidence levels."
    ), "{system}");
    assert_eq!(
        data,
        "Based on the following alert data, please generate an internal technical alert note:\n\n# Alert Information\n\n**Title:** High Latency\n\n**Description:** p99 > 2s\n\n**Severity:** Critical Alert\n\n**Current State:** Triggered\n\n**Created At:** Mar 6, 2026, 08:00 UTC\n\n**Monitor:** Checkout API\n\n**Labels:** payments\n\n# State Timeline\n\n- **Mar 6, 2026, 08:00 UTC**: State changed to **Triggered** by System\n  - Root cause noted: Cache misses after deploy\n\n# Internal Notes (Private)\n\n**[Mar 6, 2026, 08:05 UTC] Ada Lovelace:**\nWarming the cache by hand\n\n"
    );
    Ok(())
}

#[tokio::test]
async fn an_episode_postmortem_reads_the_incidents_its_writer_may_read() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let (status, body) = w
        .post(
            &format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
            &w.grace,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "postmortemNote": REPLY }));
    let asked = w.asked()?;
    // The AI log has no column for an episode: it names the person, by Node's label.
    assert_eq!(asked.feature, "Incident Episode Postmortem");
    assert_eq!(asked.incident_id, None);
    assert_eq!(asked.alert_id, None);
    assert_eq!(asked.scheduled_maintenance_id, None);
    assert_eq!(asked.user_id, Some(uuid(GRACE)?));
    assert_eq!(asked.max_tokens, Some(8192));
    let (system, data) = prompt_of(&asked);
    assert!(system.contains(AI_CONTEXT_SECTION), "{system}");
    assert!(
        system.contains("An incident episode is a grouping of related incidents"),
        "{system}"
    );
    // Its incidents: the private one nobody let Grace read is left out; its timeline, by
    // whoever changed it; and no internal notes, which she may not read.
    assert_eq!(
        data,
        "Based on the following incident episode data, please generate a comprehensive postmortem:\n\n# Incident Episode Information\n\n**Episode Number:** EP-7\n\n**Title:** Checkout degradation\n\n**Description:** Several checkout incidents\n\n**Severity:** Critical Incident\n\n**Current State:** Investigating\n\n**Created At:** Mar 5, 2026, 05:11 UTC\n\n**Labels:** payments\n\n**Root Cause:** Shared database saturation\n\n# Member Incidents\n\nThis episode contains 1 incident(s):\n\n## Incident INC-1: API Outage\n\n- **Severity:** Critical Incident\n- **State:** Resolved\n- **Created:** Mar 5, 2026, 05:10 UTC\n- **Description:** Elevated 500s on checkout\n- **Affected Monitors:** Checkout API\n- **Root Cause:** Connection pool exhausted\n- **Remediation:** Raised the pool size\n\n# Episode State Timeline\n\n- **Mar 5, 2026, 05:11 UTC**: State changed to **Investigating** by grace@example.com\n\n"
    );

    // The owner reads both incidents and the episode's internal notes.
    let (status, body) = w
        .post(
            &format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
            &w.ada,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = w.asked()?;
    let (_, data) = prompt_of(&asked);
    assert!(
        data.contains("This episode contains 2 incident(s):"),
        "{data}"
    );
    assert!(data.contains("## Incident INC-2: Replica lag"), "{data}");
    assert!(data.contains(
        "# Internal Notes (Private)\n\n**[Mar 5, 2026, 05:21 UTC] Ada Lovelace:**\nPaged the database on-call\n\n"
    ), "{data}");
    Ok(())
}

#[tokio::test]
async fn a_maintenance_note_is_served_from_the_event_and_its_notes() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let uri = format!("/scheduled-maintenance/generate-note-from-ai/{SM_1}");

    // The Dashboard's public note form.
    let (status, body) = w
        .post(&uri, &w.ada, json!({ "noteType": "public" }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "note": REPLY }));
    let asked = w.asked()?;
    assert_eq!(asked.feature, "Scheduled Maintenance Public Note");
    assert_eq!(asked.scheduled_maintenance_id, Some(uuid(SM_1)?));
    assert_eq!(asked.incident_id, None);
    assert_eq!(asked.user_id, Some(uuid(ADA)?));
    assert_eq!(asked.max_tokens, Some(4096));
    assert_eq!(asked.temperature, Some(0.2));
    assert_eq!(asked.request_retries, Some(0));
    assert!(!asked.store_content_previews);
    let (system, data) = prompt_of(&asked);
    assert!(system.ends_with(
        "- If something is not known from the data, say it will be confirmed rather than guessing.\n- Never fabricate numbers or specific timings the data does not support."
    ), "{system}");
    assert_eq!(
        data,
        "Based on the following scheduled maintenance data, please generate a customer-facing public maintenance note:\n\n# Scheduled Maintenance Information\n\n**Title:** Database upgrade\n\n**Description:** Upgrading pg-main to 17\n\n**Current State:** Ongoing\n\n**Scheduled Start:** Mar 10, 2026, 02:00 UTC\n\n**Scheduled End:** Mar 10, 2026, 04:00 UTC\n\n**Created At:** Mar 8, 2026, 12:00 UTC\n\n**Affected Monitors:** Checkout API\n\n**Labels:** payments\n\n# State Timeline\n\n- **Mar 10, 2026, 02:00 UTC**: State changed to **Ongoing** by Ada Lovelace\n\n# Internal Notes (Private)\n\n**[Mar 10, 2026, 02:30 UTC] Ada Lovelace:**\nReplica promoted\n\n# Public Notes\n\n**[Mar 10, 2026, 02:01 UTC] Ada Lovelace:**\nMaintenance has started\n\n"
    );

    // An internal note, from a template.
    let (status, body) = w
        .post(
            &uri,
            &w.ada,
            json!({ "noteType": "internal", "template": "## Progress\n" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = w.asked()?;
    assert_eq!(asked.feature, "Scheduled Maintenance Internal Note");
    let (system, data) = prompt_of(&asked);
    assert!(system.starts_with(
        "You are an expert Site Reliability Engineer (SRE). Your task is to fill in an internal scheduled maintenance note template"
    ), "{system}");
    assert!(
        system.ends_with("TEMPLATE TO FILL (use this exact structure):\n\n## Progress\n"),
        "{system}"
    );
    assert!(data.starts_with(
        "Fill in the template above using ONLY the following scheduled maintenance data. Output only the filled template, nothing else:\n\n# Scheduled Maintenance Information\n\n"
    ), "{data}");

    // The refusals, before the model is asked.
    let (status, body) = w
        .post(&uri, &w.ada, json!({ "noteType": "Public" }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], "Note type must be 'public' or 'internal'");
    let (status, body) = w.post(&uri, &w.grace, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "You do not have permission to generate an internal note for this maintenance event. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Scheduled Maintenance Admin, Scheduled Maintenance Member, Create Scheduled Maintenance Internal Note."
    );
    let (status, body) = w
        .post(
            &format!(
                "/scheduled-maintenance/generate-note-from-ai/{}",
                Uuid::new_v4()
            ),
            &w.ada,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["message"], "Scheduled Maintenance not found");
    let (status, body) = w
        .post(
            "/scheduled-maintenance/generate-note-from-ai/not-an-id",
            &w.ada,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], "Invalid Scheduled Maintenance ID");

    // A project that switched AI off is refused, and no tokens are spent.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = $1"#)
        .bind(uuid(PROJ)?)
        .execute(&w.pool)
        .await?;
    let (status, body) = w.post(&uri, &w.ada, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "AI features are disabled for this project. Enable them in Project Settings → AI → AI Features."
    );
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = $1"#)
        .bind(uuid(PROJ)?)
        .execute(&w.pool)
        .await?;

    // Scheduled Maintenance switched off on the server: refused before anything is read.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "GlobalConfig" ("_id", "serverProducts", "version", "createdAt", "updatedAt")
           VALUES ('{GLOBAL_CONFIG_ID}', $1, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "serverProducts" = EXCLUDED."serverProducts""#
    )))
    .bind(json!({ "off": ["scheduled-maintenance"] }))
    .execute(&w.pool)
    .await?;
    w.products.forget();
    let (status, body) = w
        .post(&uri, &w.ada, json!({ "noteType": "public" }))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Scheduled Maintenance is switched off on this server"),
        "{body}"
    );
    assert!(w.llm.taken().is_empty());
    Ok(())
}

impl World {
    /// The database with the hooks a server's writes run, the AI service handed to them.
    fn hooked_service(&self) -> Result<Arc<PgService>, Box<dyn std::error::Error>> {
        let mut hooks = PgHookRegistry::new();
        let deps = IncidentsHookDeps::new(false)
            .with_postgres(self.pool.clone())
            .with_encryption_secret("test-secret");
        deps.project_llm
            .set(Arc::clone(&self.llm) as Arc<dyn ProjectLlm>);
        register_model_hooks(&mut hooks, &deps)?;
        Ok(Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: "test-secret".to_string(),
                ..PgServiceConfig::default()
            },
        )))
    }

    /// The database with the hooks a server's writes run, the drafter of its worker, and the
    /// recording workspace channels wired to the drafter's `RecordFeeds`.
    fn drafter_with_channels(&self) -> Result<DrafterWithChannels, Box<dyn std::error::Error>> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false)
                .with_postgres(self.pool.clone())
                .with_encryption_secret("test-secret"),
        )?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                // The secret the drafts read with: what this service encrypts, they decrypt.
                encryption_secret: "test-secret".to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let channels = Arc::new(RecordedChannels::default());
        let drafter = PostmortemDrafter::new(
            self.pool.clone(),
            Arc::clone(&service),
            Arc::clone(&self.llm) as Arc<dyn ProjectLlm>,
            "test-secret",
        )
        .with_feeds(RecordFeeds::new(
            DashboardUrl::default(),
            Arc::clone(&channels) as _,
        ));
        Ok((service, drafter, channels))
    }

    /// The database with the hooks a server's writes run, and the drafter of its worker.
    fn drafter(&self) -> Result<(Arc<PgService>, PostmortemDrafter), Box<dyn std::error::Error>> {
        let (service, drafter, _) = self.drafter_with_channels()?;
        Ok((service, drafter))
    }

    async fn run(&self, sql: &str) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The incident's postmortem, whether its draft is still waited for, and what its feed
    /// says of the draft.
    async fn postmortem_of(
        &self,
        incident: &str,
    ) -> Result<(String, bool, Vec<String>), Box<dyn std::error::Error>> {
        let (note, waits): (String, bool) = sqlx::query_as(
            r#"SELECT COALESCE("postmortemNote", ''), "postmortemDraftWaitingSince" IS NOT NULL
                 FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(incident)?)
        .fetch_one(&self.pool)
        .await?;
        let feed = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
                WHERE "incidentId" = $1 AND "feedInfoInMarkdown" LIKE '%Draft Postmortem%'"#,
        )
        .bind(Uuid::parse_str(incident)?)
        .fetch_all(&self.pool)
        .await?;
        Ok((note, waits, feed))
    }
}

#[tokio::test]
async fn a_resolved_incident_gets_its_postmortem_by_itself() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let (service, drafter, channels) = w.drafter_with_channels()?;
    // An incident is resolved as a person resolves it: a new entry of its state timeline. A
    // resolved incident does not move back to an earlier state, so each step has its own.
    let resolve = |incident: &'static str| {
        let service = Arc::clone(&service);
        async move {
            let table = ou_db_pg::find_table("IncidentStateTimeline").ok_or("no table")?;
            let data = json!({
                "projectId": PROJ, "incidentId": incident, "incidentStateId": INC_RESOLVED,
                "startsAt": Utc::now().to_rfc3339(),
            });
            service
                .create(
                    table,
                    data.as_object().cloned().unwrap_or_default(),
                    &InteractionProps::root(),
                    Vec::new(),
                )
                .await?;
            Ok::<_, Box<dyn std::error::Error>>(())
        }
    };

    // The project does not draft them: nothing is waited for.
    resolve(INC_3).await?;
    assert_eq!(drafter.write_wanted().await?, 0);
    assert!(!w.postmortem_of(INC_3).await?.1);

    // Two more open incidents, the second with a postmortem a person wrote.
    w.run(&format!(
        r#"UPDATE "Project" SET "enableAutomaticPostmortemDraft" = TRUE WHERE "_id" = '{PROJ}';
           INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "postmortemNote", "isPrivate", "version", "createdAt", "updatedAt")
           VALUES ('{INC_4}', '{PROJ}', 'Queue backlog', 'queue-backlog-4', '{INC_STATE}', '{INC_SEV}', 4, 'INC-4', NULL, false, 1, now(), now()),
                  ('{INC_5}', '{PROJ}', 'Disk full', 'disk-full-5', '{INC_STATE}', '{INC_SEV}', 5, 'INC-5', 'Written by the on-call engineer', false, 1, now(), now());"#
    ))
    .await?;
    resolve(INC_4).await?;
    assert!(w.postmortem_of(INC_4).await?.1);
    assert_eq!(drafter.write_wanted().await?, 1);
    let (note, waits, feed) = w.postmortem_of(INC_4).await?;
    assert_eq!((note.as_str(), waits), (REPLY, false));
    assert_eq!(
        feed,
        vec!["## 🧠 AI — Draft Postmortem\n\nOneUptime AI drafted a postmortem for incident #4 from the incident timeline, its notes and the project's AI context. It has been saved on the incident for you to review and edit."]
    );
    // Node's `IncidentPostmortemRunner.ts` passes `workspaceNotification: { sendWorkspaceNotification: true }`,
    // dispatching the draft announcement to Slack/Teams/Mattermost/Matrix under `Postmortem`.
    let posted = channels.take();
    assert_eq!(
        posted.len(),
        1,
        "expected workspace post for drafted postmortem: {posted:?}"
    );
    assert_eq!(posted[0].record.project_id, PROJ);
    assert_eq!(posted[0].record.event_type, WorkspaceEventType::Incident);
    assert_eq!(posted[0].record.id, INC_4);
    assert_eq!(
        posted[0].update_kinds,
        Some(vec![WorkspaceUpdateKind::Postmortem])
    );
    assert!(posted[0].markdown.contains("AI — Draft Postmortem"));
    let asked = w.llm.taken();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].feature, "Incident Postmortem");
    assert_eq!(asked[0].incident_id, Some(Uuid::parse_str(INC_4)?));
    assert!(asked[0].user_id.is_none());

    // One that has a postmortem already keeps it.
    resolve(INC_5).await?;
    assert_eq!(drafter.write_wanted().await?, 0);
    assert!(w.llm.taken().is_empty());
    assert_eq!(
        w.postmortem_of(INC_5).await?.0,
        "Written by the on-call engineer"
    );
    Ok(())
}

#[tokio::test]
async fn postmortem_rules_and_calls_decide_what_is_drafted_and_when() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let (_, drafter) = w.drafter()?;
    let provider = Uuid::new_v4();
    let want = |incident: &'static str, hours: i64| {
        let w = &w;
        async move {
            w.run(&format!(
                r#"UPDATE "Incident" SET "currentIncidentStateId" = '{INC_RESOLVED}', "postmortemNote" = NULL,
                          "postmortemDraftWaitingSince" = now() - interval '{hours} hours' WHERE "_id" = '{incident}'"#
            ))
            .await
        }
    };
    w.run(&format!(
        r#"UPDATE "Project" SET "enableAutomaticPostmortemDraft" = TRUE WHERE "_id" = '{PROJ}';
           INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "isGlobalLlm")
           VALUES ('{provider}', 1, '{PROJ}', 'Writer', 'writer-1', 'OpenAI', FALSE);
           INSERT INTO "IncidentPostmortemTemplate" ("_id", version, "projectId", "templateName", "templateDescription", "postmortemNote")
           VALUES ('eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee1', 1, '{PROJ}', 'Outage', 'An outage', '## Customer impact'),
                  ('eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee2', 1, '{PROJ}', 'Security', 'A breach', '## Exposure');
           INSERT INTO "AIPostmortemRule" ("_id", version, "projectId", name, "order", "titlePattern", "llmProviderId")
           VALUES ('eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee3', 1, '{PROJ}', 'API incidents', 1, '^API', '{provider}');
           INSERT INTO "AIPostmortemRuleIncidentPostmortemTemplate" ("aiPostmortemRuleId", "incidentPostmortemTemplateId")
           VALUES ('eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee3', 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee1'),
                  ('eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee3', 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee2');
           UPDATE "IncidentVideoCall" SET "transcriptFetchStatus" = 'Waiting'
            WHERE "incidentId" = '{INC_1}' AND "transcriptAddedAt" IS NULL;"#
    ))
    .await?;

    // No rule matches this one: no draft, and it is not waited for any more.
    want(INC_3, 0).await?;
    assert_eq!(drafter.write_wanted().await?, 0);
    assert!(!w.postmortem_of(INC_3).await?.1);

    // A call's transcript may still come: an hour at most.
    want(INC_1, 0).await?;
    assert_eq!(drafter.write_wanted().await?, 0);
    assert!(w.postmortem_of(INC_1).await?.1);
    assert!(w.llm.taken().is_empty());
    want(INC_1, 2).await?;
    assert_eq!(drafter.write_wanted().await?, 1);

    // The model is asked which template fits; it names none, so the first is filled in, with
    // the rule's LLM provider.
    let asked = w.llm.taken();
    assert_eq!(asked.len(), 2);
    assert!(asked
        .iter()
        .all(|request| request.llm_provider_id == Some(provider)));
    let prompt = |request: &AiLogRequest| -> String {
        request
            .messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(prompt(&asked[0]).contains("## 2. Security\nWhat it is for: A breach"));
    assert!(prompt(&asked[1]).contains("## Customer impact"));
    let (note, _, feed) = w.postmortem_of(INC_1).await?;
    assert_eq!(note, REPLY);
    assert!(
        feed[0].contains("what was said on its calls and the project's AI context, following the postmortem template **Outage**. It was written with **Writer**, the LLM provider of postmortem rule **API incidents**."),
        "{}",
        feed[0]
    );

    // Open again before the draft was due: no postmortem.
    want(INC_1, 2).await?;
    w.run(&format!(
        r#"UPDATE "Incident" SET "currentIncidentStateId" = '{INC_STATE}' WHERE "_id" = '{INC_1}'"#
    ))
    .await?;
    assert_eq!(drafter.write_wanted().await?, 0);
    assert_eq!(w.postmortem_of(INC_1).await?.0, "");
    assert!(w.llm.taken().is_empty());

    // The rule's provider is gone: the project's default writes the draft - each call finds it
    // itself - and the feed says why.
    let default = Uuid::new_v4();
    w.run(&format!(
        r#"UPDATE "LlmProvider" SET "deletedAt" = now() WHERE "_id" = '{provider}';
           INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "isGlobalLlm", "isDefault")
           VALUES ('{default}', 1, '{PROJ}', 'Team default', 'team-default-1', 'OpenAI', FALSE, TRUE);"#
    ))
    .await?;
    want(INC_1, 2).await?;
    assert_eq!(drafter.write_wanted().await?, 1);
    let asked = w.llm.taken();
    assert_eq!(asked.len(), 2);
    assert!(asked
        .iter()
        .all(|request| request.llm_provider_id.is_none()));
    let (note, _, feed) = w.postmortem_of(INC_1).await?;
    assert_eq!(note, REPLY);
    assert!(
        feed.iter().any(|item| item.contains("It was written with **Team default**, the project's default LLM provider, because the LLM provider of postmortem rule **API incidents** is no longer available.")),
        "{feed:?}"
    );
    Ok(())
}

/// However many incidents wait for the transcript of their call, an incident without one gets its
/// draft in the next run (#17569).
#[tokio::test]
async fn incidents_that_wait_for_a_call_hold_up_no_other_draft() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let (_, drafter) = w.drafter()?;
    w.run(&format!(
        r#"UPDATE "Project" SET "enableAutomaticPostmortemDraft" = TRUE WHERE "_id" = '{PROJ}';
           INSERT INTO "Incident" ("_id", "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "postmortemDraftWaitingSince", version)
           SELECT gen_random_uuid(), '{PROJ}', 'Outage ' || n, 'outage-' || n, '{INC_RESOLVED}', '{INC_SEV}', 100 + n, now() - n * interval '1 minute', 1
             FROM generate_series(1, 25) n;
           INSERT INTO "IncidentVideoCall" ("_id", "projectId", "incidentId", provider, "joinUrl", "transcriptFetchStatus", version)
           SELECT gen_random_uuid(), '{PROJ}', "_id", 'Zoom', 'https://zoom.us/j/3', 'Waiting', 1
             FROM "Incident" WHERE "incidentNumber" > 100;
           UPDATE "Incident" SET "currentIncidentStateId" = '{INC_RESOLVED}', "postmortemDraftWaitingSince" = now()
            WHERE "_id" = '{INC_3}';"#
    ))
    .await?;
    let waiting = || {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "Incident" WHERE "postmortemDraftWaitingSince" IS NOT NULL"#,
        )
        .fetch_one(&w.pool)
    };

    assert_eq!(drafter.write_wanted().await?, 1);
    let (note, waits, _) = w.postmortem_of(INC_3).await?;
    assert_eq!((note.as_str(), waits), (REPLY, false));
    assert_eq!(waiting().await?, 25);
    assert_eq!(drafter.write_wanted().await?, 0);

    // An hour on no transcript is expected any more: theirs are written too, in two runs.
    w.run(
        r#"UPDATE "Incident" SET "postmortemDraftWaitingSince" = "postmortemDraftWaitingSince" - interval '1 hour'"#,
    )
    .await?;
    assert_eq!(drafter.write_wanted().await?, 20);
    assert_eq!(drafter.write_wanted().await?, 5);
    assert_eq!(waiting().await?, 0);
    Ok(())
}

/// What became of an incident since it was resolved decides about its draft, also while the model
/// writes it.
#[tokio::test]
async fn a_draft_is_saved_on_an_incident_that_still_is_resolved_and_without_a_postmortem(
) -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let (_, drafter, channels) = w.drafter_with_channels()?;
    let closed = w.a_state_after_resolved().await?;

    // Moved on to the project's own state after Resolved, before the draft or while the model
    // writes it, it is resolved as before.
    w.want_draft(&closed).await?;
    assert_eq!(drafter.write_wanted().await?, 1);
    assert_eq!(w.postmortem_of(INC_3).await?.0, REPLY);
    w.want_draft(INC_RESOLVED).await?;
    let moves_on = format!(r#""currentIncidentStateId" = '{closed}'"#);
    w.meanwhile(&on_incident(&moves_on));
    assert_eq!(drafter.write_wanted().await?, 1);
    assert_eq!(w.postmortem_of(INC_3).await?.0, REPLY);
    assert_eq!((w.llm.taken().len(), channels.take().len()), (2, 2));

    // Opened again by then, or in a project that drafts none any more, it gets none, and nothing
    // is said of one.
    let announced = w.postmortem_of(INC_3).await?.2.len();
    for change in [
        on_incident(&format!(r#""currentIncidentStateId" = '{INC_STATE}'"#)),
        on_project(r#""enableAutomaticPostmortemDraft" = FALSE"#),
        on_project(r#""enableAi" = FALSE"#),
    ] {
        w.want_draft(INC_RESOLVED).await?;
        w.meanwhile(&change);
        assert_eq!(drafter.write_wanted().await?, 0, "{change}");
        assert_eq!(w.llm.taken().len(), 1, "{change}");
        let (note, waits, feed) = w.postmortem_of(INC_3).await?;
        assert_eq!((note.as_str(), waits), ("", false), "{change}");
        assert_eq!(feed.len(), announced, "{change}");
        assert!(w.versions_of(INC_3).await?.is_empty(), "{change}");
        assert!(channels.take().is_empty(), "{change}");
    }
    Ok(())
}

/// A postmortem people wrote, are writing or put on the status page while the model drafted one
/// stays as it is: the draft is kept beside it, in its version history, and the incident's feed
/// says so.
#[tokio::test]
async fn a_draft_is_kept_beside_the_postmortem_people_worked_on_meanwhile() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let (_, drafter, channels) = w.drafter_with_channels()?;
    let written = "Written by the on-call engineer";
    for (change, note) in [
        (
            on_incident(&format!(r#""postmortemNote" = '{written}'"#)),
            written,
        ),
        // Empty as it is, it would go on the status page unreviewed.
        (on_incident(r#""showPostmortemOnStatusPage" = TRUE"#), ""),
        // Typed into the shared editor, it reaches the incident once its writers pause.
        (
            format!(
                r#"INSERT INTO "IncidentPostmortemDocument" (version, "projectId", "incidentId",
                          "state", "writtenMarkdown", "isWriteBackPending", "pendingEditBytes",
                          "pendingEditCount")
                   VALUES (1, '{PROJ}', '{INC_3}', 'AAA=', '', TRUE, 2, 1)"#
            ),
            "",
        ),
    ] {
        w.want_draft(INC_RESOLVED).await?;
        w.meanwhile(&change);
        w.beside_what_people_wrote(&drafter, note).await?;
    }

    // Written in the very moment the draft is saved, it stays too.
    w.want_draft(INC_RESOLVED).await?;
    let change = on_incident(&format!(r#""postmortemNote" = '{written}'"#));
    *w.llm.as_it_is_saved.lock() = Some((w.pool.clone(), change));
    w.beside_what_people_wrote(&drafter, written).await?;

    // The channels hear of a draft that is the incident's postmortem.
    assert!(channels.take().is_empty());
    Ok(())
}

/// A change of the incident of these tests, in SQL.
fn on_incident(change: &str) -> String {
    format!(r#"UPDATE "Incident" SET {change} WHERE "_id" = '{INC_3}'"#)
}

/// A change of the project, in SQL.
fn on_project(change: &str) -> String {
    format!(r#"UPDATE "Project" SET {change} WHERE "_id" = '{PROJ}'"#)
}

impl World {
    /// A state of the project's own after Resolved.
    async fn a_state_after_resolved(&self) -> Result<String, Box<dyn std::error::Error>> {
        let closed = Uuid::new_v4().to_string();
        self.run(&format!(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", name, slug, color, "order", version)
               VALUES ('{closed}', '{PROJ}', 'Closed', 'closed-1', '#64748b', 4, 1);"#
        ))
        .await?;
        Ok(closed)
    }

    /// An incident in `state` that has no postmortem and waits for its draft, in a project that
    /// drafts them.
    async fn want_draft(&self, state: &str) -> TestResult {
        let project = on_project(r#""enableAi" = TRUE, "enableAutomaticPostmortemDraft" = TRUE"#);
        let incident = on_incident(&format!(
            r#""currentIncidentStateId" = '{state}', "postmortemNote" = NULL,
               "showPostmortemOnStatusPage" = FALSE, "postmortemDraftWaitingSince" = now()"#
        ));
        self.run(&format!(
            r#"{project}; {incident};
               DELETE FROM "IncidentPostmortemDocument" WHERE "incidentId" = '{INC_3}';
               DELETE FROM "IncidentPostmortemVersion" WHERE "incidentId" = '{INC_3}';"#
        ))
        .await
    }

    /// Has people do this, in SQL, while the model writes its next answer.
    fn meanwhile(&self, change: &str) {
        *self.llm.meanwhile.lock() = Some((self.pool.clone(), change.to_string()));
    }

    /// The versions the incident's postmortem has in its history.
    async fn versions_of(&self, incident: &str) -> Result<Vec<PostmortemVersion>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT name, kind, markdown FROM "IncidentPostmortemVersion"
                WHERE "incidentId"::text = $1 ORDER BY "createdAt""#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await
    }

    /// Writes the draft that is wanted, beside the postmortem that says `note` by then.
    async fn beside_what_people_wrote(
        &self,
        drafter: &PostmortemDrafter,
        note: &str,
    ) -> TestResult {
        let said_before = self.postmortem_of(INC_3).await?.2.len();
        assert_eq!(drafter.write_wanted().await?, 1);
        let (kept, waits, feed) = self.postmortem_of(INC_3).await?;
        assert_eq!((kept.as_str(), waits), (note, false));
        assert_eq!(
            self.versions_of(INC_3).await?,
            [(
                Some("Draft by OneUptime AI".to_string()),
                "Saved".to_string(),
                Some(REPLY.to_string())
            )]
        );
        assert_eq!(feed.len(), said_before + 1);
        let said = "Your team wrote or published the postmortem in the meantime, so it stays as it is. The draft is in its **Version History**, as **Draft by OneUptime AI**, for you to read or restore.";
        assert!(feed.iter().any(|line| line.contains(said)), "{feed:?}");
        Ok(())
    }
}

/// The requests made of a stand-in for Slack, each after the token it was made with.
type SlackRequests = Arc<Mutex<Vec<String>>>;

impl World {
    /// Drafts of a project whose Slack has the channel C1, to which `records`, each a table and
    /// an id, post; and what Slack is asked.
    async fn drafts_with_slack(
        &self,
        records: &[(&str, &str)],
    ) -> Result<(LiveAiDraftProvider, SlackRequests), Box<dyn std::error::Error>> {
        // Slack's API: two pages of the channel's history, the newest message first.
        let asked = SlackRequests::default();
        let seen = Arc::clone(&asked);
        let slack = Router::new().route(
            "/conversations.history",
            axum::routing::post(move |headers: axum::http::HeaderMap, form: String| {
                let seen = Arc::clone(&seen);
                async move {
                    let token = headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default();
                    let is_second_page = form.contains("cursor=next");
                    seen.lock().push(format!("{token} {form}"));
                    axum::Json(if is_second_page {
                        json!({ "ok": true, "messages": [
                            { "ts": "1772687700.000100", "user": "U1", "username": "Priya", "text": "Pool at 100%" },
                        ] })
                    } else {
                        json!({ "ok": true, "response_metadata": { "next_cursor": "next" }, "messages": [
                            { "ts": "1772688000.000200", "user": "U2", "text": "", "attachments": [{ "text": "Raised the limit" }] },
                            { "ts": "1772687900.000200", "user": "U2", "text": " " },
                        ] })
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let api = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, slack).await;
        });

        let (service, _) = self.drafter()?;
        let table = ou_db_pg::find_table("WorkspaceProjectAuthToken").ok_or("no table")?;
        let token = json!({
            "projectId": PROJ, "authToken": "xoxb-1", "workspaceType": "Slack",
            "workspaceProjectId": "T1", "miscData": { "botUserId": "B1" },
        });
        service
            .create(
                table,
                token.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        for (table, record) in records {
            self.run(&format!(
                r#"UPDATE "{table}" SET "postUpdatesToWorkspaceChannels" = '[{{"workspaceType": "Slack", "id": "C1", "name": "inc-1"}}]'
                    WHERE "_id" = '{record}'"#
            ))
            .await?;
        }
        let drafts = LiveAiDraftProvider::new(self.llm.clone(), self.pool.clone())
            .with_encryption_secret("test-secret")
            .with_slack_client(ou_notifications::slack::SlackClient::new(api, false));
        Ok((drafts, asked))
    }

    /// The data of the draft of `kind` of `record` that `drafts` writes for `reader`.
    async fn data_of_draft(
        &self,
        drafts: &LiveAiDraftProvider,
        kind: DraftKind,
        record: &str,
        reader: InteractionProps,
    ) -> Result<String, Box<dyn std::error::Error>> {
        drafts
            .generate_draft(&DraftRequest {
                project_id: PROJ.to_string(),
                kind,
                record_id: record.to_string(),
                record_title: "API Outage".to_string(),
                template: None,
                reader,
                llm_provider_id: None,
            })
            .await?;
        Ok(prompt_of(&self.asked()?).1.to_string())
    }
}

/// What people said in the incident's Slack channel since it began is in its drafts, for a
/// reader of its internal notes.
#[tokio::test]
async fn a_draft_reads_what_was_said_in_the_incidents_channel() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let (drafts, asked) = w.drafts_with_slack(&[("Incident", INC_1)]).await?;
    let postmortem = DraftKind::IncidentPostmortem;
    let root = InteractionProps::root();
    let data = w.data_of_draft(&drafts, postmortem, INC_1, root).await?;
    let first = data
        .find("Priya: Pool at 100%")
        .ok_or("the first message")?;
    let second = data
        .find("User U2: Raised the limit")
        .ok_or("the second message")?;
    assert!(first < second, "{data}");
    // With the project's own token, from when the incident began.
    let requests = asked.lock().clone();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(
        requests[0].starts_with("Bearer xoxb-1 ")
            && requests[0].contains("channel=C1")
            && requests[0].contains("oldest=1772687400.000"),
        "{requests:?}"
    );

    // Someone who may not read the incident's internal notes gets a draft without it.
    let grace = InteractionProps {
        user_id: Some(GRACE.to_string()),
        tenant_id: Some(PROJ.to_string()),
        ..InteractionProps::default()
    };
    let data = w.data_of_draft(&drafts, postmortem, INC_1, grace).await?;
    assert!(!data.contains("Priya: Pool at 100%"));
    assert_eq!(asked.lock().len(), 2);
    Ok(())
}

/// A permission to read internal notes may reach those of some incidents alone, and never those of
/// a private one that the reader does not own. The channel of an incident, and of an episode, is in
/// the drafts of those who may read its internal notes, and Slack is asked for nobody else. Here
/// neither has an internal note that would tell.
#[tokio::test]
async fn a_records_channel_is_drafted_from_only_for_readers_of_its_internal_notes() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let posting = [("Incident", INC_1), ("IncidentEpisode", EP_1)];
    let (drafts, asked) = w.drafts_with_slack(&posting).await?;
    w.run(&format!(
        r#"DELETE FROM "IncidentInternalNote";
           DELETE FROM "IncidentEpisodeInternalNote";
           INSERT INTO "IncidentOwnerUser" ("projectId", "incidentId", "userId", "version")
           VALUES ('{PROJ}', '{INC_1}', '{ADA}', 1);
           INSERT INTO "IncidentEpisodeOwnerUser" ("projectId", "incidentEpisodeId", "userId", "version")
           VALUES ('{PROJ}', '{EP_1}', '{ADA}', 1);"#
    ))
    .await?;
    let other_label = Uuid::new_v4().to_string();
    let of_incident = (
        "Incident",
        INC_1,
        "ReadProjectIncident",
        "ReadIncidentInternalNote",
    );
    let of_episode = (
        "IncidentEpisode",
        EP_1,
        "ReadIncidentEpisode",
        "ReadIncidentEpisodeInternalNote",
    );
    for (kind, (table, record, of_record, permission)) in [
        (DraftKind::IncidentPostmortem, of_incident),
        (DraftKind::IncidentNote(NoteAudience::Public), of_incident),
        (DraftKind::IncidentNote(NoteAudience::Internal), of_incident),
        (DraftKind::EpisodePostmortem, of_episode),
    ] {
        let every = UserPermission::allow(permission);
        let labelled = |label: &str| every.clone().with_labels([label.to_string()]);
        let but_labelled = UserPermission::block(permission).with_labels([LABEL_1.to_string()]);
        let owned = every.clone().with_scope(PermissionScope::Owned);
        for (is_private, user, mut permissions, is_read) in [
            (false, GRACE, vec![every.clone()], true),
            (false, GRACE, vec![labelled(LABEL_1)], true),
            (false, ADA, vec![owned.clone()], true),
            (false, GRACE, vec![labelled(&other_label)], false),
            (false, GRACE, vec![every.clone(), but_labelled], false),
            (false, GRACE, vec![owned], false),
            (false, GRACE, Vec::new(), false),
            (true, GRACE, vec![every.clone()], false),
            (true, ADA, vec![every], true),
        ] {
            w.run(&format!(
                r#"UPDATE "{table}" SET "isPrivate" = {is_private} WHERE "_id" = '{record}'"#
            ))
            .await?;
            permissions.push(UserPermission::allow(of_record));
            let held = UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            };
            let reader = InteractionProps {
                tenant_id: Some(PROJ.to_string()),
                user_id: Some(user.to_string()),
                user_tenant_access_permission: HashMap::from([(PROJ.to_string(), held.clone())]),
                ..InteractionProps::default()
            };
            asked.lock().clear();
            let data = w.data_of_draft(&drafts, kind, record, reader).await?;
            let is_in_draft = data.contains("Priya: Pool at 100%");
            let is_asked = !asked.lock().is_empty();
            assert_eq!(
                (is_in_draft, is_asked),
                (is_read, is_read),
                "{kind:?} of a private record: {is_private}, for {user} with {held:?}"
            );
        }
    }
    Ok(())
}

const ALERT_RESOLVED: &str = "77777777-7777-4777-8777-777777777775";
/// The incidents' state timeline: its table, its record's column and its state's.
const INCIDENT_TIMELINE: (&str, &str, &str) =
    ("IncidentStateTimeline", "incidentId", "incidentStateId");
/// The alerts' state timeline.
const ALERT_TIMELINE: (&str, &str, &str) = ("AlertStateTimeline", "alertId", "alertStateId");
const RUN_INC_3: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee1";
const RUN_ALERT_1: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee2";
const RUN_ALERT_2: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee3";
const ALERT_2: &str = "66666666-6666-4666-8666-666666666662";
const ANALYSIS: &str =
    "## Root cause\n\nThe database connection pool ran out of connections after deploy 42.";

impl World {
    /// The grade kept on a run, waited for: the grade is worked out off the resolve.
    async fn grade_of(&self, run: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        for _ in 0..100 {
            let grade: Option<String> =
                sqlx::query_scalar(r#"SELECT "autoGrade" FROM "AIRun" WHERE "_id" = $1"#)
                    .bind(Uuid::parse_str(run)?)
                    .fetch_one(&self.pool)
                    .await?;
            if grade.is_some() {
                return Ok(grade);
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        Ok(None)
    }

    /// Moves `record` along `timeline` - its table, its record's column and its state's - into
    /// `state` as a person does, with the root cause the Resolve dialog wrote, if any.
    async fn move_to(
        &self,
        service: &PgService,
        (timeline, record_column, state_column): (&str, &str, &str),
        record: &str,
        state: &str,
        written_root_cause: Option<&str>,
    ) -> TestResult {
        let table = ou_db_pg::find_table(timeline).ok_or("no table")?;
        let data = json!({
            "projectId": PROJ, record_column: record, state_column: state,
            "startsAt": Utc::now().to_rfc3339(),
        });
        let mut create = CreateBy::new(
            data.as_object().cloned().unwrap_or_default(),
            InteractionProps::root(),
        );
        if let Some(cause) = written_root_cause {
            create
                .misc_data_props
                .insert("writtenRootCause".to_string(), json!(cause));
        }
        service.create_with(table, create).await?;
        Ok(())
    }
}

/// A completed investigation of a record, with the analysis it posted on the record's feed.
fn investigation_sql(run: &str, column: &str, record: &str, feed: &str, analysis: &str) -> String {
    let (feed_column, type_column) = match feed {
        "IncidentFeed" => ("incidentId", "incidentFeedEventType"),
        _ => ("alertId", "alertFeedEventType"),
    };
    format!(
        r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "{column}", "completedAt", "version", "createdAt", "updatedAt")
           VALUES ('{run}', '{PROJ}', 'Investigation', 'Completed', '{record}', now() - interval '10 minutes', 1, now() - interval '20 minutes', now());
           INSERT INTO "{feed}" ("_id", "projectId", "{feed_column}", "{type_column}", "feedInfoInMarkdown", "displayColor", "aiRunId", "postedAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{record}', 'RootCause', '{analysis}', '#000000', '{run}', now() - interval '10 minutes', 1, now() - interval '10 minutes', now());"#
    )
}

#[tokio::test]
async fn an_investigation_is_graded_against_the_root_cause_written_as_its_incident_resolves(
) -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let service = w.hooked_service()?;
    w.run(&investigation_sql(
        RUN_INC_3,
        "triggeredByIncidentId",
        INC_3,
        "IncidentFeed",
        ANALYSIS,
    ))
    .await?;
    *w.llm.reply.lock() = Some("MATCH".to_string());

    w.move_to(
        &service,
        INCIDENT_TIMELINE,
        INC_3,
        INC_RESOLVED,
        Some("The connection pool was exhausted by deploy 42."),
    )
    .await?;
    assert_eq!(w.grade_of(RUN_INC_3).await?.as_deref(), Some("Match"));
    let graded_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "autoGradeAt" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(uuid(RUN_INC_3)?)
            .fetch_one(&w.pool)
            .await?;
    assert!(graded_at.is_some());

    // One short call, on the fast model, part of the run, its prompt not kept.
    let asked = w.asked()?;
    assert_eq!(asked.feature, "AI Investigation Grading");
    assert_eq!(asked.incident_id, Some(uuid(INC_3)?));
    assert_eq!(asked.alert_id, None);
    assert_eq!(asked.ai_run_id, Some(uuid(RUN_INC_3)?));
    assert!(asked.use_fast_model);
    assert!(!asked.store_content_previews);
    assert_eq!(asked.temperature, Some(0.0));
    assert_eq!(asked.max_tokens, Some(20));
    assert_eq!(asked.messages.len(), 2);
    assert!(asked.messages[0]
        .content
        .contains("MISMATCH \u{2014} the investigation pointed somewhere else."));
    let question = &asked.messages[1].content;
    assert!(
        question.contains("\"\"\"\nThe connection pool was exhausted by deploy 42.\n\"\"\""),
        "{question}"
    );
    assert!(question.contains(ANALYSIS), "{question}");
    Ok(())
}

#[tokio::test]
async fn an_alert_is_graded_only_against_a_root_cause_people_wrote() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let service = w.hooked_service()?;
    w.run(&format!(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdAt", "updatedAt")
           VALUES ('{ALERT_RESOLVED}', '{PROJ}', 'Resolved', '#16a34a', 3, false, false, true, 1, now(), now());
           UPDATE "Alert" SET "rootCause" = E'\n**Created because the following criteria was met**:\n\n**Criteria Name**: p99 over 2s' WHERE "_id" = '{ALERT_1}';
           INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "rootCause", "createdByUserId", "version", "createdAt", "updatedAt")
           VALUES ('{ALERT_2}', '{PROJ}', 'Checkout slow', '{ALERT_STATE}', '{ALERT_SEV}', 2, 'ALT-2', 'Cache misses after the deploy', '{ADA}', 1, now(), now());
           INSERT INTO "AlertStateTimeline" ("_id", "projectId", "alertId", "alertStateId", "startsAt", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ALERT_2}', '{ALERT_STATE}', now() - interval '1 hour', 1, now(), now());
           {}
           {}"#,
        investigation_sql(RUN_ALERT_1, "triggeredByAlertId", ALERT_1, "AlertFeed", ANALYSIS),
        investigation_sql(RUN_ALERT_2, "triggeredByAlertId", ALERT_2, "AlertFeed", ANALYSIS),
    ))
    .await?;
    *w.llm.reply.lock() = Some("I would call this PARTIAL.".to_string());

    // A monitor opened the alert and wrote its root cause: nothing people wrote to grade against.
    w.move_to(&service, ALERT_TIMELINE, ALERT_1, ALERT_RESOLVED, None)
        .await?;
    // A person declared this one, and its root cause is theirs.
    w.move_to(&service, ALERT_TIMELINE, ALERT_2, ALERT_RESOLVED, None)
        .await?;
    assert_eq!(w.grade_of(RUN_ALERT_2).await?.as_deref(), Some("Partial"));
    let asked = w.asked()?;
    assert_eq!(asked.alert_id, Some(uuid(ALERT_2)?));
    assert_eq!(asked.incident_id, None);
    assert!(asked.messages[1]
        .content
        .contains("\"\"\"\nCache misses after the deploy\n\"\"\""));
    let monitors: Option<String> =
        sqlx::query_scalar(r#"SELECT "autoGrade" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(uuid(RUN_ALERT_1)?)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(monitors, None);
    Ok(())
}

#[tokio::test]
async fn a_run_graded_before_or_an_answer_that_is_no_one_grade_keeps_what_it_had() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let service = w.hooked_service()?;
    const RUN_INC_2: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeee4";
    w.run(&format!(
        r#"{}
           {}
           UPDATE "AIRun" SET "autoGrade" = 'Mismatch', "autoGradeAt" = now() WHERE "_id" = '{RUN_INC_3}';"#,
        investigation_sql(RUN_INC_3, "triggeredByIncidentId", INC_3, "IncidentFeed", ANALYSIS),
        investigation_sql(RUN_INC_2, "triggeredByIncidentId", INC_2, "IncidentFeed", ANALYSIS),
    ))
    .await?;
    *w.llm.reply.lock() = Some("MATCH or PARTIAL".to_string());

    // A run is graded once.
    w.move_to(
        &service,
        INCIDENT_TIMELINE,
        INC_3,
        INC_RESOLVED,
        Some("The pool ran out."),
    )
    .await?;
    // An answer with two grades in it is no grade.
    w.move_to(
        &service,
        INCIDENT_TIMELINE,
        INC_2,
        INC_RESOLVED,
        Some("A replica fell behind."),
    )
    .await?;
    for _ in 0..100 {
        if !w.llm.requests.lock().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let asked = w.asked()?;
    assert_eq!(asked.incident_id, Some(uuid(INC_2)?));
    let grades: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "autoGrade" FROM "AIRun" WHERE "_id" IN ($1, $2) ORDER BY "_id""#,
    )
    .bind(uuid(RUN_INC_3)?)
    .bind(uuid(RUN_INC_2)?)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        grades,
        vec![
            (uuid(RUN_INC_3)?, Some("Mismatch".to_string())),
            (uuid(RUN_INC_2)?, None)
        ]
    );
    Ok(())
}

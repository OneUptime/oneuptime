//! The Wave 3 HTTP routes (`incidents_api`) and the postmortem and public note
//! approval engines (`postmortem`), route by route: what each answers, who it
//! refuses, and what it stores, pinned to what Node's `packages/Common/Server`
//! does.

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use chrono::{DateTime, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_ai::incidents_tool_reads::{props_of_oneuptime, run, IncidentsToolReader};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader;
use ou_domain_incidents::escalation::{
    ExecutionLogRecord, ExecutionLogTimelineRecord, OnCallDutyPolicyStatus, TriggeredRecordKind,
    UserNotificationExecutionStatus, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use ou_domain_incidents::state::{
    AffectedResourceEntry, AiActivityLogEntry, AlertRecord, CallSummaryStatus, EpisodeKind,
    EpisodeMemberRecord, EpisodeRecord, EscalationRuleRecord, FileRecord, IncidentRecord,
    IncidentVideoCallRecord, IncidentsDomainState, IncidentsSharedParts, IncidentsStore,
    MonitorSummary, NoteKind, NoteRecord, OnCallPolicyRecord, OnCallStore,
    PostmortemActionItemRecord, PrivacyScope, ProjectRecord, ProviderTranscriptResult,
    PublicNoteApprovalPolicy, PublicNoteApprovalPolicyStep, PublicNoteApprovalRequestRecord,
    PublicNoteApprovalStatus, ReferenceTranscriptProvider, RootCauseSuggestionStatus,
    StateDefinition, StateTimelineRecordKind, StatusPageSummary, UnconfiguredAiDraftProvider,
    UnconfiguredTranscriptProvider, UndeliveredNotificationDispatcher, WhoWasToldEntry,
    CODE_TASK_NO_LLM_PROVIDER_MESSAGE, NO_LLM_PROVIDER_MESSAGE,
};
use ou_domain_incidents::who_is_told::for_model::describe_for_model;
use ou_wire::{HEADER_API_KEY, HEADER_MULTI_TENANT};
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn Error>>;

const PROJ: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJ: &str = "22222222-2222-4222-8222-222222222222";
/// A project the auth layer knows but OneUptime keeps no project row for.
const BARE_PROJ: &str = "33333333-3333-4333-8333-333333333333";

const OWNER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MEMBER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const LIMITED: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
/// A master admin of the server, with no role in any project.
const ADMIN: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const TEAM_1: &str = "e5555555-5555-4555-8555-555555555555";

const INC_1: &str = "d1111111-1111-4111-8111-111111111111";
const INC_2: &str = "d2222222-2222-4222-8222-222222222222";
const ALERT_1: &str = "e1111111-1111-4111-8111-111111111111";
const EP_1: &str = "f1111111-1111-4111-8111-111111111111";
const EP_2: &str = "f2222222-2222-4222-8222-222222222222";
const CALL_1: &str = "c1111111-1111-4111-8111-111111111111";
const ACTION_1: &str = "51111111-1111-4111-8111-111111111111";
const ACTION_2: &str = "52222222-2222-4222-8222-222222222222";
const REPO_1: &str = "41111111-1111-4111-8111-111111111111";
const KEY_1: &str = "91111111-aaaa-4aaa-8aaa-111111111111";
const NOTE_1: &str = "b1111111-1111-4111-8111-111111111111";
const NOTE_2: &str = "b2222222-2222-4222-8222-222222222222";
const NOTE_3: &str = "b3333333-3333-4333-8333-333333333333";
const NOTE_4: &str = "b4444444-4444-4444-8444-444444444444";
const FILE_1: &str = "a1111111-1111-4111-8111-111111111111";
const FILE_2: &str = "a2222222-2222-4222-8222-222222222222";
const MON_1: &str = "81111111-1111-4111-8111-111111111111";
const MON_2: &str = "82222222-2222-4222-8222-222222222222";
const SP_1: &str = "71111111-1111-4111-8111-111111111111";
const SP_2: &str = "72222222-2222-4222-8222-222222222222";
const SP_3: &str = "73333333-3333-4333-8333-333333333333";
// A state and a severity, as every incident, alert and episode in Node's tables has one.
const STATE_1: &str = "5a111111-1111-4111-8111-111111111111";
const SEV_1: &str = "5e111111-1111-4111-8111-111111111111";

const OWNER_PERMS: &[&str] = &["ProjectOwner", "ProjectAdmin"];

/// What Node answers when a project switched AI off (`AIService.AI_DISABLED_MESSAGE`).
/// Node's database-layer refusal of a read of incidents
/// (`PermissionRefusalUtil.getMissingPermissionRefusal`).
const READ_INCIDENTS_REFUSAL: &str = "You do not have permission to read incidents. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident.";

/// Node's database-layer refusal of `operation` on `records`, naming `titles`.
fn refusal(operation: &str, records: &str, titles: &str) -> String {
    format!("You do not have permission to {operation} {records}. Ask a Project Owner or Project Admin to give you one of these permissions: {titles}.")
}

const AI_DISABLED: &str =
    "AI features are disabled for this project. Enable them in Project Settings → AI → AI Features.";

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0)
        .single()
        .unwrap_or_default()
}

fn incident(id: &str) -> IncidentRecord {
    IncidentRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        title: "Checkout is down".to_string(),
        description: "Customers cannot pay.".to_string(),
        current_incident_state_id: STATE_1.to_string(),
        incident_severity_id: Some(SEV_1.to_string()),
        incident_number: 1,
        incident_number_with_prefix: "INC-1".to_string(),
        declared_at: Some(t0()),
        created_at: t0(),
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
    }
}

fn alert(id: &str) -> AlertRecord {
    AlertRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        title: "CPU 91% on web-1".to_string(),
        description: String::new(),
        current_alert_state_id: STATE_1.to_string(),
        alert_severity_id: Some(SEV_1.to_string()),
        alert_number: 1,
        alert_number_with_prefix: "ALT-1".to_string(),
        created_at: t0(),
        monitor_id: None,
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        affected_resource_id: None,
        series_fingerprint: None,
        privacy: PrivacyScope::default(),
    }
}

fn episode(id: &str, kind: EpisodeKind) -> EpisodeRecord {
    EpisodeRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        kind,
        title: "Payments degraded".to_string(),
        description: None,
        title_template: None,
        description_template: None,
        current_state_id: STATE_1.to_string(),
        grouping_rule_id: None,
        grouping_key: None,
        episode_number: 1,
        episode_number_with_prefix: "IE-1".to_string(),
        postmortem_note: String::new(),
        status_page_ids: Vec::new(),
        is_visible_on_status_page: false,
        created_at: t0(),
        last_activity_at: t0(),
        resolved_at: None,
        reopen_timestamps: Vec::new(),
        is_flapping: false,
        privacy: PrivacyScope::default(),
    }
}

/// A private record that only `owner_user_ids` (and members of `owner_team_ids`) may read.
fn private_to(owner_user_ids: &[&str], owner_team_ids: &[&str]) -> PrivacyScope {
    PrivacyScope {
        is_private: true,
        owner_user_ids: owner_user_ids.iter().map(ToString::to_string).collect(),
        owner_team_ids: owner_team_ids.iter().map(ToString::to_string).collect(),
    }
}

fn note(id: &str, kind: NoteKind, parent_id: &str) -> NoteRecord {
    NoteRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        kind,
        parent_id: parent_id.to_string(),
        note: "We are investigating.".to_string(),
        pending_edit_note: None,
        attachment_ids: Vec::new(),
        is_published: true,
        created_by_user_id: Some(OWNER.to_string()),
    }
}

fn file(id: &str, project_id: &str) -> FileRecord {
    FileRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: "timeline.pdf".to_string(),
        file_type: "application/pdf".to_string(),
        bytes: b"%PDF-1.7 timeline".to_vec(),
    }
}

fn monitor(id: &str, project_id: &str, status_page_ids: &[&str]) -> MonitorSummary {
    MonitorSummary {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: "Checkout API".to_string(),
        monitor_type: "API".to_string(),
        status_page_ids: status_page_ids.iter().map(ToString::to_string).collect(),
        on_call_policy_ids: Vec::new(),
        default_severity_id: None,
        monitor_group_ids: Vec::new(),
        monitor_steps: None,
    }
}

/// A status page with `email`, `sms` and `webhook` subscribers.
fn status_page(
    id: &str,
    project_id: &str,
    subscribers: (usize, usize, usize),
) -> StatusPageSummary {
    StatusPageSummary {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: "Acme Status".to_string(),
        email_subscriber_count: subscribers.0,
        sms_subscriber_count: subscribers.1,
        webhook_subscriber_count: subscribers.2,
        enable_notifications: true,
    }
}

fn video_call(id: &str, incident_id: &str) -> IncidentVideoCallRecord {
    IncidentVideoCallRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        incident_id: incident_id.to_string(),
        provider: "Zoom".to_string(),
        title: "War room".to_string(),
        transcript: None,
        transcript_source: None,
        call_summary_status: CallSummaryStatus::NotStarted,
        call_summary: None,
        call_summary_text: None,
        suggested_root_cause: None,
        root_cause_suggestion_status: None,
        root_cause_suggestion_reviewed_at: None,
        root_cause_suggestion_reviewed_by_user_id: None,
        posted_channel_names: Vec::new(),
        undeletable_channel_names: Vec::new(),
    }
}

/// A call whose summary suggested a root cause nobody reviewed yet.
fn suggesting_call(id: &str, incident_id: &str) -> IncidentVideoCallRecord {
    IncidentVideoCallRecord {
        transcript: Some("Root cause: the database pool ran out.".to_string()),
        call_summary_status: CallSummaryStatus::Ready,
        call_summary_text: Some("We found it.".to_string()),
        suggested_root_cause: Some("Database pool exhaustion".to_string()),
        root_cause_suggestion_status: Some(RootCauseSuggestionStatus::Suggested),
        ..video_call(id, incident_id)
    }
}

fn ai_log(
    id: &str,
    subject: (&str, &str),
    kind: &str,
    outcome: &str,
    created_at: DateTime<Utc>,
) -> AiActivityLogEntry {
    AiActivityLogEntry {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        subject_kind: subject.0.to_string(),
        subject_id: subject.1.to_string(),
        kind: kind.to_string(),
        outcome: outcome.to_string(),
        model: "gpt-4o".to_string(),
        summary: "Found pool exhaustion".to_string(),
        created_at,
        ..AiActivityLogEntry::default()
    }
}

/// The `id`s of a JSON list of records.
fn ids_of(list: &Value) -> Vec<String> {
    list.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item["_id"]
                        .as_str()
                        .or_else(|| item["id"].as_str())
                        .map(ToString::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn action_item(id: &str, incident_id: &str, title: &str) -> PostmortemActionItemRecord {
    PostmortemActionItemRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        incident_id: incident_id.to_string(),
        title: title.to_string(),
        due_date: None,
        is_completed: false,
    }
}

/// A project's approval steps for one kind of public note, approval switched on:
/// `(order, name, approver users, approver teams)` each.
fn approval_steps(steps: &[(u32, &str, &[&str], &[&str])]) -> PublicNoteApprovalPolicy {
    PublicNoteApprovalPolicy {
        project_id: PROJ.to_string(),
        is_enabled: true,
        steps: steps
            .iter()
            .map(|(order, name, users, teams)| PublicNoteApprovalPolicyStep {
                order: *order,
                name: (*name).to_string(),
                approver_user_ids: users.iter().map(ToString::to_string).collect(),
                approver_team_ids: teams.iter().map(ToString::to_string).collect(),
            })
            .collect(),
    }
}

/// A note's approval request, waiting for the step at `current_step_order`.
fn waiting_request(
    note_id: &str,
    kind: NoteKind,
    current_step_order: u32,
) -> PublicNoteApprovalRequestRecord {
    PublicNoteApprovalRequestRecord {
        id: format!("request-{note_id}"),
        project_id: PROJ.to_string(),
        note_kind: kind,
        note_id: note_id.to_string(),
        status: PublicNoteApprovalStatus::PendingApproval,
        current_step_order,
        step_records: Vec::new(),
        submitted_by_user_id: None,
    }
}

/// A project's incident states, in order: Created (1), Acknowledged (2), Resolved (3) and
/// Postmortem (4, after resolved). Answers the Created state's ID.
async fn incident_states(w: &World, project_id: &str) -> Result<String, Box<dyn Error>> {
    let prefix = &project_id[..2];
    for (n, name, created, resolved) in [
        (1, "Created", true, false),
        (2, "Acknowledged", false, false),
        (3, "Resolved", false, true),
        (4, "Postmortem", false, false),
    ] {
        w.store
            .upsert_state(
                StateTimelineRecordKind::Incident,
                StateDefinition {
                    id: format!("5{prefix}{n}0000-0000-4000-8000-000000000000"),
                    project_id: project_id.to_string(),
                    name: name.to_string(),
                    order: Some(n),
                    is_created_state: created,
                    is_acknowledged_state: n == 2,
                    is_resolved_state: resolved,
                },
            )
            .await?;
    }
    Ok(format!("5{prefix}10000-0000-4000-8000-000000000000"))
}

/// Who a request comes from: the headers it carries.
#[derive(Debug, Clone)]
struct Caller {
    headers: Vec<(&'static str, String)>,
}

impl Caller {
    /// No credentials at all, in the main project.
    fn anonymous() -> Self {
        Self {
            headers: vec![(HEADER_PROJECT_ID, PROJ.to_string())],
        }
    }

    fn without(mut self, name: &str) -> Self {
        self.headers.retain(|(n, _)| *n != name);
        self
    }

    fn with(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_string()));
        self
    }

    /// The same credentials, asking across every project the caller belongs to.
    fn multi_tenant(self) -> Self {
        self.without(HEADER_PROJECT_ID)
            .with(HEADER_MULTI_TENANT, "true")
    }

    /// The same credentials, asking for another project.
    fn in_project(self, project_id: &str) -> Self {
        self.without(HEADER_PROJECT_ID)
            .with(HEADER_PROJECT_ID, project_id)
    }
}

#[derive(Debug)]
struct World {
    app: axum::Router,
    state: Arc<IncidentsDomainState>,
    store: Arc<dyn IncidentsStore>,
    oncall: Arc<dyn OnCallStore>,
    transcripts: Arc<ReferenceTranscriptProvider>,
    auth: Arc<InMemoryAuthResolver>,
}

impl World {
    /// The domain in memory: projects `PROJ` and `OTHER_PROJ` with their rows, and
    /// `BARE_PROJ` known only to the auth layer.
    async fn new() -> Result<Self, Box<dyn Error>> {
        let auth = Arc::new(InMemoryAuthResolver::new("test-jwt-secret"));
        for project_id in [PROJ, OTHER_PROJ, BARE_PROJ] {
            auth.add_project(ProjectAuthState {
                project_id: project_id.to_string(),
                is_blocked: false,
                current_plan: Some(PlanType::Enterprise),
                is_subscription_unpaid: false,
                requires_sso: false,
            });
        }
        let (state, store, oncall, _dispatcher, transcripts, clock, _members) =
            ou_domain_incidents::testing::bundle(auth.clone(), "test-encryption-secret");
        clock.set(t0());
        store
            .upsert_project(ProjectRecord::new(PROJ, "Acme"))
            .await?;
        store
            .upsert_project(ProjectRecord::new(OTHER_PROJ, "Other"))
            .await?;
        let app = ou_domain_incidents::build_router(Arc::clone(&state));
        Ok(Self {
            app,
            state,
            store,
            oncall,
            transcripts,
            auth,
        })
    }

    /// [`World::new`] on a server with no LLM provider, no meeting provider to ask and no
    /// way to page yet: the stand-ins a production server runs until they come.
    async fn without_providers() -> Result<Self, Box<dyn Error>> {
        let mut w = Self::new().await?;
        let state = IncidentsDomainState::new(
            Arc::clone(&w.state.auth_resolver),
            Arc::clone(&w.store),
            Arc::clone(&w.oncall),
            Arc::new(UnconfiguredAiDraftProvider),
            Arc::new(UnconfiguredTranscriptProvider),
            Arc::new(UndeliveredNotificationDispatcher),
            "test-encryption-secret",
            Arc::clone(&w.state.clock),
            IncidentsSharedParts::in_process(),
        );
        w.app = ou_domain_incidents::build_router(Arc::clone(&state));
        w.state = state;
        Ok(w)
    }

    /// Writes a status page, and the subscribers it counts as Node keeps them.
    async fn put_status_page(&self, page: StatusPageSummary) -> TestResult {
        self.store.upsert_status_page(page.clone()).await?;
        ou_domain_incidents::testing::add_subscribers(&page).await?;
        Ok(())
    }

    /// Puts `incident_id` in the incident episode `episode_id`: over Node's tables an episode
    /// is on the status pages its incidents are on.
    async fn hold(&self, episode_id: &str, incident_id: &str) -> TestResult {
        self.store
            .add_episode_member(EpisodeMemberRecord {
                id: format!("3e{}", &incident_id[2..]),
                project_id: PROJ.to_string(),
                kind: EpisodeKind::Incident,
                episode_id: episode_id.to_string(),
                record_id: incident_id.to_string(),
                added_at: t0(),
            })
            .await?;
        Ok(())
    }

    /// Signs `user` in, holding `permissions` (allow rows) in `project_id` and on `teams`.
    fn sign_in_to(
        &self,
        user: &str,
        project_id: &str,
        permissions: Vec<UserPermission>,
        teams: &[&str],
    ) -> Result<Caller, Box<dyn Error>> {
        self.auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: vec![
                    PROJ.to_string(),
                    OTHER_PROJ.to_string(),
                    BARE_PROJ.to_string(),
                ],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        self.auth.set_user_tenant_permissions(
            user,
            project_id,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            teams.iter().map(ToString::to_string).collect(),
        );
        let jwt = self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        Ok(Caller::anonymous()
            .in_project(project_id)
            .with("authorization", &format!("Bearer {jwt}")))
    }

    /// Signs `user` in to `PROJ`, holding `permissions` there.
    fn sign_in(&self, user: &str, permissions: &[&str]) -> Result<Caller, Box<dyn Error>> {
        self.sign_in_to(user, PROJ, allow(permissions), &[])
    }

    /// The project's owner: Project Owner and Project Admin.
    fn owner(&self) -> Result<Caller, Box<dyn Error>> {
        self.sign_in(OWNER, OWNER_PERMS)
    }

    /// The server's master admin.
    fn master_admin(&self) -> Result<Caller, Box<dyn Error>> {
        let jwt = self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: ADMIN.to_string(),
            session_id: None,
            is_master_admin: true,
            exp: None,
        })?;
        Ok(Caller::anonymous().with("authorization", &format!("Bearer {jwt}")))
    }

    /// One of `PROJ`'s API keys, holding `permissions`.
    fn api_key(
        &self,
        key: &str,
        permissions: &[&str],
        is_read_only: bool,
    ) -> Result<Caller, Box<dyn Error>> {
        self.auth.add_project_api_key(
            uuid::Uuid::parse_str(key)?,
            PROJ,
            key,
            "Deploy bot",
            UserTenantAccessPermission {
                permissions: allow(permissions),
                is_sso_sign_in_awaited: false,
            },
            is_read_only,
        );
        Ok(Caller::anonymous().with(HEADER_API_KEY, key))
    }

    /// Sends a request; answers its status, headers and body bytes.
    async fn send(
        &self,
        method: Method,
        uri: &str,
        who: &Caller,
        body: Option<Value>,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn Error>> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in &who.headers {
            builder = builder.header(*name, value.as_str());
        }
        let request = match body {
            Some(v) => builder
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&v)?))?,
            None => builder.body(Body::empty())?,
        };
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await?.to_bytes().to_vec();
        Ok((status, headers, bytes))
    }

    /// Sends a request; answers its status and JSON body (`Null` when empty).
    async fn call(
        &self,
        method: Method,
        uri: &str,
        who: &Caller,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let (status, _, bytes) = self.send(method, uri, who, body).await?;
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, value))
    }

    async fn get(&self, uri: &str, who: &Caller) -> Result<(StatusCode, Value), Box<dyn Error>> {
        self.call(Method::GET, uri, who, None).await
    }

    async fn post(
        &self,
        uri: &str,
        who: &Caller,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        self.call(Method::POST, uri, who, Some(body)).await
    }
}

fn allow(permissions: &[&str]) -> Vec<UserPermission> {
    permissions
        .iter()
        .map(|p| UserPermission::allow(*p))
        .collect()
}

/// Asserts a refusal: its status and the message Node sends with it.
fn assert_refused(answer: &(StatusCode, Value), status: StatusCode, message: &str) {
    assert_eq!(answer.0, status, "unexpected answer {}", answer.1);
    assert_eq!(
        answer.1["message"], message,
        "unexpected answer {}",
        answer.1
    );
}

// ============================================================================
// AI drafts: `IncidentAPI`, `IncidentEpisodeAPI`, `AlertAPI` generate-*-from-ai
// ============================================================================

/// `AIService.assertProjectAIEnabled`: a project that switched AI off, and one with no
/// project row, are both refused with `BadDataException`.
async fn ai_drafts_refuse_a_project_without_ai_with_bad_data() -> TestResult {
    let w = World::new().await?;
    let mut project = ProjectRecord::new(PROJ, "Acme");
    project.enable_ai = false;
    w.store.upsert_project(project).await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let owner = w.owner()?;

    for uri in [
        format!("/incident/generate-postmortem-from-ai/{INC_1}"),
        format!("/incident/generate-note-from-ai/{INC_1}"),
        format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
        format!("/alert/generate-note-from-ai/{ALERT_1}"),
    ] {
        let answer = w.post(&uri, &owner, json!({})).await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, AI_DISABLED);
    }

    let mut bare = incident(INC_2);
    bare.project_id = BARE_PROJ.to_string();
    w.store.upsert_incident(bare).await?;
    let bare_owner = w.sign_in_to(OWNER, BARE_PROJ, allow(OWNER_PERMS), &[])?;
    let answer = w
        .post(
            &format!("/incident/generate-postmortem-from-ai/{INC_2}"),
            &bare_owner,
            json!({}),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "Project not found.");
    Ok(())
}

/// A server with no LLM provider to ask (#14087 brings them) refuses each draft, as Node
/// refuses them for a project with none (`AIService.executeWithLogging`): a 400 that says
/// where to add one. Nothing is made up.
async fn with_no_llm_provider_ai_drafts_are_refused_as_node_refuses_them() -> TestResult {
    let w = World::without_providers().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let owner = w.owner()?;
    for uri in [
        format!("/incident/generate-postmortem-from-ai/{INC_1}"),
        format!("/incident/generate-note-from-ai/{INC_1}"),
        format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
        format!("/alert/generate-note-from-ai/{ALERT_1}"),
    ] {
        let answer = w.post(&uri, &owner, json!({})).await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, NO_LLM_PROVIDER_MESSAGE);
    }

    // A code task is not started: none is said to be (`CodeFixReadiness`).
    w.store
        .upsert_action_item(action_item(ACTION_1, INC_1, "Add alerts"))
        .await?;
    let editor = w.sign_in(
        MEMBER,
        &["IncidentViewer", "EditIncidentPostmortemActionItem"],
    )?;
    let answer = w
        .post(
            "/incident-postmortem-action-item/start-code-task",
            &editor,
            json!({ "kind": "PullRequest", "actionItemId": ACTION_1, "repositoryId": REPO_1 }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        CODE_TASK_NO_LLM_PROVIDER_MESSAGE,
    );
    Ok(())
}

/// With no LLM provider, a call's transcript is the call's still: its summary failed, as
/// `IncidentCallSummary` marks a summary it could not write, with nothing made up; and with
/// no meeting provider to ask, a transcript is not read from one - the person adds it.
async fn with_no_providers_a_call_keeps_its_transcript_and_its_summary_failed() -> TestResult {
    let w = World::without_providers().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_video_call(suggesting_call(CALL_1, INC_1))
        .await?;
    let caller = w.sign_in(
        MEMBER,
        &["CreateIncidentVideoCall", "ReadIncidentVideoCall"],
    )?;

    let (status, body) = w
        .post(
            &format!("/incident-video-call/{CALL_1}/transcript"),
            &caller,
            json!({ "text": "Alice: it is the pool." }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["callSummaryStatus"], "Failed");
    let call = w.store.get_video_call(CALL_1).await?.ok_or("no call")?;
    assert_eq!(call.transcript.as_deref(), Some("Alice: it is the pool."));
    assert_eq!(call.call_summary_status, CallSummaryStatus::Failed);
    assert_eq!(call.call_summary_text, None);
    assert_eq!(call.suggested_root_cause, None);
    assert_eq!(call.root_cause_suggestion_status, None);

    let (status, body) = w
        .post(
            &format!("/incident-video-call/{CALL_1}/call-summary"),
            &caller,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "callSummaryStatus": "Failed" }));

    let (status, body) = w
        .post(
            &format!("/incident-video-call/{CALL_1}/transcript/from-provider"),
            &caller,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "added": false,
            "reason": "NotSupported",
            "message": "OneUptime cannot ask the provider for this call's transcript. Add the transcript yourself.",
        })
    );
    Ok(())
}

/// `IncidentAPI.generateNoteFromAI` reads `noteType` as `(value as string) || "internal"`:
/// every value JavaScript counts as false asks for an internal note, and any other value
/// that is not "public" or "internal" (`true`, a number, an object) is refused.
async fn generated_incident_notes_read_the_note_type_as_javascript_does() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let owner = w.owner()?;
    let uri = format!("/incident/generate-note-from-ai/{INC_1}");

    for missing in [
        json!({}),
        json!({ "noteType": null }),
        json!({ "noteType": false }),
        json!({ "noteType": 0 }),
        json!({ "noteType": "" }),
    ] {
        let (status, body) = w.post(&uri, &owner, missing).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["note"],
            "AI internal note (Default) for Checkout is down."
        );
    }

    let (status, body) = w
        .post(
            &uri,
            &owner,
            json!({ "noteType": "public", "template": "Customer update" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["note"],
        "AI public note (Customer update) for Checkout is down."
    );

    for invalid in [
        json!({ "noteType": true }),
        json!({ "noteType": 1 }),
        json!({ "noteType": { "type": "public" } }),
        json!({ "noteType": "Public" }),
    ] {
        let answer = w.post(&uri, &owner, invalid).await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Note type must be 'public' or 'internal'",
        );
    }
    Ok(())
}

// ============================================================================
// Attachments: `IncidentAPI` postmortem attachments and the note APIs' attachments
// ============================================================================

/// Node reads the incident (or note) an attachment hangs on with the caller's props
/// (`IncidentAPI.getPostmortemAttachment`, `IncidentPublicNoteAPI` and the other note
/// APIs): without credentials the answer is 401, and a caller who may not read the table
/// is refused as the database layer refuses a read.
async fn attachments_are_read_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    let mut inc = incident(INC_1);
    inc.postmortem_attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_incident(inc).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    w.store.upsert_file(file(FILE_1, PROJ)).await?;

    let anonymous = Caller::anonymous();
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;

    let uri = format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/{FILE_1}");
    assert_eq!(w.get(&uri, &anonymous).await?.0, StatusCode::UNAUTHORIZED);
    let answer = w.get(&uri, &alert_viewer).await?;
    assert_refused(
        &answer,
        StatusCode::UNPROCESSABLE_ENTITY,
        READ_INCIDENTS_REFUSAL,
    );
    let (status, headers, bytes) = w.send(Method::GET, &uri, &incident_viewer, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"%PDF-1.7 timeline");
    assert_eq!(headers["content-type"], "application/pdf");
    assert_eq!(
        headers["cache-control"],
        "no-store, no-cache, must-revalidate, private"
    );

    let routes = [
        (
            "incident-public-note",
            NoteKind::IncidentPublicNote,
            INC_1,
            "incident public notes",
            "Incident Viewer, Read Incident Status Page Note",
            "IncidentViewer",
        ),
        (
            "incident-internal-note",
            NoteKind::IncidentInternalNote,
            INC_1,
            "incident internal notes",
            "Incident Viewer, Read Incident Internal Note",
            "IncidentViewer",
        ),
        (
            "incident-episode-public-note",
            NoteKind::IncidentEpisodePublicNote,
            EP_1,
            "incident episode public notes",
            "Incident Viewer, Read Incident Episode Public Note",
            "IncidentViewer",
        ),
        (
            "alert-internal-note",
            NoteKind::AlertInternalNote,
            ALERT_1,
            "alert internal notes",
            "Alert Viewer, Read Alert Internal Note",
            "AlertViewer",
        ),
    ];
    for (base, kind, parent, records, last_titles, reader_permission) in routes {
        let mut attached = note(NOTE_1, kind, parent);
        attached.attachment_ids = vec![FILE_1.to_string()];
        w.store.upsert_note(attached).await?;
        let uri = format!("/{base}/attachment/{PROJ}/{NOTE_1}/{FILE_1}");

        assert_eq!(w.get(&uri, &anonymous).await?.0, StatusCode::UNAUTHORIZED);
        let outsider = w.sign_in(LIMITED, &["ReadProjectMonitor"])?;
        let answer = w.get(&uri, &outsider).await?;
        let (admin_titles, member_titles) = if kind == NoteKind::AlertInternalNote {
            ("Alert Admin", "Alert Member")
        } else {
            ("Incident Admin", "Incident Member")
        };
        let titles = format!("Project Owner, Project Admin, Project Member, Viewer, {admin_titles}, {member_titles}, {last_titles}");
        assert_refused(
            &answer,
            StatusCode::UNPROCESSABLE_ENTITY,
            &refusal("read", records, &titles),
        );

        let reader = w.sign_in(MEMBER, &[reader_permission])?;
        let (status, _, bytes) = w.send(Method::GET, &uri, &reader, None).await?;
        assert_eq!(status, StatusCode::OK, "{base}");
        assert_eq!(bytes, b"%PDF-1.7 timeline");
    }
    Ok(())
}

/// Every way an attachment is not there answers 404 "Attachment not found", as Node masks
/// them (`FileOwnership.findProjectAttachment`): a malformed id, a record of another
/// project or one the caller may not see, a file the record does not list, and a listed
/// file uploaded in another project.
async fn attachments_mask_everything_missing_as_not_found() -> TestResult {
    let w = World::new().await?;
    let mut inc = incident(INC_1);
    inc.postmortem_attachment_ids = vec![FILE_1.to_string(), FILE_2.to_string()];
    w.store.upsert_incident(inc.clone()).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    secret.postmortem_attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_incident(secret).await?;
    let mut elsewhere = incident("d3333333-3333-4333-8333-333333333333");
    elsewhere.project_id = OTHER_PROJ.to_string();
    elsewhere.postmortem_attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_incident(elsewhere).await?;
    let mut odd_type = file(FILE_1, PROJ);
    odd_type.file_type = "text/plain\nX-Injected: 1".to_string();
    w.store.upsert_file(odd_type).await?;
    w.store.upsert_file(file(FILE_2, OTHER_PROJ)).await?;
    let reader = w.sign_in(MEMBER, &["IncidentViewer"])?;
    let not_found = |answer: (StatusCode, Value)| {
        assert_refused(&answer, StatusCode::NOT_FOUND, "Attachment not found");
    };

    for uri in [
        format!("/incident/postmortem/attachment/not-a-project/{INC_1}/{FILE_1}"),
        format!("/incident/postmortem/attachment/{PROJ}/not-an-incident/{FILE_1}"),
        format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/not-a-file"),
        format!(
            "/incident/postmortem/attachment/{PROJ}/d3333333-3333-4333-8333-333333333333/{FILE_1}"
        ),
        format!("/incident/postmortem/attachment/{PROJ}/{INC_2}/{FILE_1}"),
        format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/{NOTE_1}"),
        format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/{FILE_2}"),
    ] {
        not_found(w.get(&uri, &reader).await?);
    }

    // A file type that is no header value leaves the bytes' default type.
    let (status, headers, bytes) = w
        .send(
            Method::GET,
            &format!("/incident/postmortem/attachment/{PROJ}/{INC_1}/{FILE_1}"),
            &reader,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "application/octet-stream");
    assert_eq!(bytes, b"%PDF-1.7 timeline");

    // Notes: malformed ids, a missing note, and a note on a record the caller may not see.
    let mut private_alert = alert(ALERT_1);
    private_alert.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_alert(private_alert).await?;
    let mut on_private_incident = note(NOTE_1, NoteKind::IncidentInternalNote, INC_2);
    on_private_incident.attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_note(on_private_incident).await?;
    let mut on_private_alert = note(NOTE_1, NoteKind::AlertInternalNote, ALERT_1);
    on_private_alert.attachment_ids = vec![FILE_1.to_string()];
    w.store.upsert_note(on_private_alert).await?;
    let alert_reader = w.sign_in(LIMITED, &["AlertViewer", "IncidentViewer"])?;
    for uri in [
        format!("/incident-public-note/attachment/not-a-project/{NOTE_1}/{FILE_1}"),
        format!("/incident-public-note/attachment/{PROJ}/not-a-note/{FILE_1}"),
        format!("/incident-public-note/attachment/{PROJ}/{NOTE_1}/not-a-file"),
        format!("/incident-public-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
        format!("/incident-internal-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
        format!("/alert-internal-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
    ] {
        not_found(w.get(&uri, &alert_reader).await?);
    }

    // The owners of the private records do get the files.
    let owner = w.owner()?;
    for uri in [
        format!("/incident/postmortem/attachment/{PROJ}/{INC_2}/{FILE_1}"),
        format!("/incident-internal-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
        format!("/alert-internal-note/attachment/{PROJ}/{NOTE_1}/{FILE_1}"),
    ] {
        let (status, _, bytes) = w.send(Method::GET, &uri, &owner, None).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(bytes, b"%PDF-1.7 timeline");
    }
    Ok(())
}

// ============================================================================
// `POST /incident/subscriber-audience`
// ============================================================================

/// `IncidentAPI.getSubscriberAudience`: only a caller holding one of
/// `IncidentSubscriberAudienceBuilder.PERMISSIONS` sees the audience; an incident is read
/// with the caller's props, so a private one they may not see is not found; and a draft's
/// monitors and status pages all have to be the project's.
async fn subscriber_audience_is_for_callers_who_may_post_about_the_incident() -> TestResult {
    let w = World::new().await?;
    w.put_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
        .await?;
    w.put_status_page(status_page(SP_2, OTHER_PROJ, (9, 9, 9)))
        .await?;
    w.store
        .upsert_monitor(monitor(MON_1, PROJ, &[SP_1]))
        .await?;
    w.store
        .upsert_monitor(monitor(MON_2, OTHER_PROJ, &[SP_2]))
        .await?;
    let mut secret = incident(INC_1);
    secret.privacy = private_to(&[OWNER], &[]);
    secret.monitor_ids = vec![MON_1.to_string()];
    w.store.upsert_incident(secret).await?;
    let uri = "/incident/subscriber-audience";

    let viewer = w.sign_in(LIMITED, &["IncidentViewer"])?;
    let answer = w
        .post(uri, &viewer, json!({ "monitorIds": [MON_1] }))
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, "You do not have permission to see who this incident's status page notifications would reach. You need one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident, Edit Incident, Create Incident Public Note.");

    // A caller with CreateIncidentPublicNote + ReadProjectIncident cannot see a private incident
    // they do not own (404), and cannot read StatusPage (hiddenStatusPageCount counts it).
    let poster = w.sign_in(MEMBER, &["CreateIncidentPublicNote", "ReadProjectIncident"])?;
    let answer = w.post(uri, &poster, json!({ "incidentId": INC_1 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found");
    let answer = w
        .post(uri, &poster, json!({ "monitorIds": [MON_1, MON_2] }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "One or more of these monitors were not found in this project.",
    );
    let answer = w
        .post(uri, &poster, json!({ "statusPageIds": [SP_1, SP_2] }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "One or more of these status pages were not found in this project.",
    );

    // Without StatusPage read permission, the page is counted in hiddenStatusPageCount, never named.
    let (status, body) = w
        .post(uri, &poster, json!({ "monitorIds": [MON_1] }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hasMonitors"], true);
    assert_eq!(body["isScoped"], false);
    assert_eq!(body["isHiddenFromStatusPages"], false);
    assert_eq!(body["statusPages"], json!([]));
    assert_eq!(body["hiddenStatusPageCount"], 1);

    // ProjectOwner sees the private incident's audience with isHiddenFromStatusPages = true and
    // per-channel subscriberCounts.
    let (status, body) = w
        .post(uri, &w.owner()?, json!({ "incidentId": INC_1 }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hasMonitors"], true);
    assert_eq!(body["isScoped"], false);
    assert_eq!(body["isHiddenFromStatusPages"], true);
    assert_eq!(body["hiddenStatusPageCount"], 0);
    assert_eq!(body["statusPages"][0]["statusPageId"], SP_1);
    assert_eq!(
        body["statusPages"][0]["subscriberCounts"],
        json!({ "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 })
    );
    Ok(())
}

// ============================================================================
// `POST /incident/public-note-reach`, `POST /incident-episode/public-note-reach`
// ============================================================================

/// `PublicNoteReachRoute`: only a caller who may post or edit the event's public notes asks
/// (`PublicNoteReachBuilder.assertCallerMayAsk`), the event is named by `eventId`
/// (`parseEventId`), and it is read with the caller's props.
async fn public_note_reach_names_the_event_as_event_id_for_note_writers() -> TestResult {
    let w = World::new().await?;
    w.put_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
        .await?;
    let mut shown = incident(INC_1);
    shown.status_page_ids = vec![SP_1.to_string()];
    w.store.upsert_incident(shown).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    let mut ep = episode(EP_1, EpisodeKind::Incident);
    ep.status_page_ids = vec![SP_1.to_string()];
    ep.is_visible_on_status_page = true;
    w.store.upsert_episode(ep).await?;
    w.hold(EP_1, INC_1).await?;
    const NO_EVENT: &str = "This request names no event. Send the ID of the incident, episode or maintenance event as eventId.";

    let viewer = w.sign_in(LIMITED, &["IncidentViewer"])?;
    let editor = w.sign_in(
        MEMBER,
        &["EditIncidentPublicNote", "CreateIncidentEpisodePublicNote"],
    )?;
    for (uri, event) in [
        ("/incident/public-note-reach", "incident"),
        ("/incident-episode/public-note-reach", "episode"),
    ] {
        let answer = w.post(uri, &viewer, json!({ "eventId": INC_1 })).await?;
        assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &format!("You do not have permission to see where this {event}'s public notes are shown. You need a permission that lets you post or edit them."));
        for unnamed in [
            json!({ "incidentId": INC_1 }),
            json!({ "incidentEpisodeId": EP_1 }),
            json!({ "eventId": 7 }),
            json!({ "eventId": "INC-1" }),
        ] {
            let answer = w.post(uri, &editor, unnamed).await?;
            assert_refused(&answer, StatusCode::BAD_REQUEST, NO_EVENT);
        }
    }

    let uri = "/incident/public-note-reach";
    let answer = w.post(uri, &editor, json!({ "eventId": INC_2 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found.");
    let answer = w.post(uri, &editor, json!({ "eventId": EP_1 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found.");
    let (status, body) = w
        .post(
            uri,
            &editor,
            json!({ "eventId": format!(" {} ", INC_1.to_uppercase()) }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "isVisibleOnStatusPage": true, "statusPageCount": 1, "notifiedSubscriberCount": 6 })
    );

    let uri = "/incident-episode/public-note-reach";
    let answer = w.post(uri, &editor, json!({ "eventId": INC_1 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Episode not found.");
    let (status, body) = w.post(uri, &editor, json!({ "eventId": EP_1 })).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "isVisibleOnStatusPage": true, "statusPageCount": 1, "notifiedSubscriberCount": 6 })
    );
    Ok(())
}

/// An incident episode can be private, as an incident can (`IncidentEpisodePrivacyFilter`):
/// to everybody but its owners - users, and members of its teams - and those who see every
/// private record, it is not there, through any route that reads it or its notes.
async fn a_private_episode_is_there_only_for_those_it_is_private_to() -> TestResult {
    let w = World::new().await?;
    w.store
        .upsert_project(ProjectRecord::new(PROJ, "Acme"))
        .await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = episode(EP_1, EpisodeKind::Incident);
    secret.privacy = private_to(&[OWNER], &[TEAM_1]);
    w.store.upsert_episode(secret).await?;
    let kind = NoteKind::IncidentEpisodePublicNote;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(1, "Comms", &[MEMBER, LIMITED], &[])]),
        )
        .await?;
    let mut draft = note(NOTE_1, kind, EP_1);
    draft.is_published = false;
    w.store.upsert_note(draft).await?;
    let perms = &["ProjectMember", "EditIncidentEpisode"];
    let member = w.sign_in(MEMBER, perms)?;
    let teammate = w.sign_in_to(LIMITED, PROJ, allow(perms), &[TEAM_1])?;

    let postmortem = format!("/incident-episode/generate-postmortem-from-ai/{EP_1}");
    let reach = "/incident-episode/public-note-reach";
    let add = "/incident-episode-member/add-incidents";
    let approve = format!("/incident-episode-public-note/{NOTE_1}/approve");
    let answer = w.post(&postmortem, &member, json!({})).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Episode not found");
    let answer = w.post(reach, &member, json!({ "eventId": EP_1 })).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Episode not found.");
    let answer = w
        .post(
            add,
            &member,
            json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1] }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "The episode to add the incidents to does not exist in this project, or you do not have access to it.");
    let answer = w.post(&approve, &member, json!({})).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Public note not found.");
    assert!(w
        .store
        .list_members_of_episode(EpisodeKind::Incident, EP_1)
        .await?
        .is_empty());

    // A member of a team it is private to sees it.
    assert_eq!(
        w.post(&postmortem, &teammate, json!({})).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        w.post(reach, &teammate, json!({ "eventId": EP_1 }))
            .await?
            .0,
        StatusCode::OK
    );
    let (status, body) = w
        .post(
            add,
            &teammate,
            json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1] }),
        )
        .await?;
    assert_eq!(
        (status, body["added"].clone()),
        (StatusCode::OK, json!([INC_1]))
    );
    let (status, body) = w.post(&approve, &teammate, json!({})).await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    Ok(())
}

/// A public note whose incident is gone is read as the privacy filter on its incident reads
/// it: not there, but for a caller who sees every private record.
async fn a_public_note_of_a_gone_incident_is_not_there() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(1, "Comms", &[MEMBER, LIMITED], &[])]),
        )
        .await?;
    let mut draft = note(NOTE_1, kind, INC_1);
    draft.is_published = false;
    w.store.upsert_note(draft).await?;
    let approve = format!("/incident-public-note/{NOTE_1}/approve");
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    let answer = w.post(&approve, &member, json!({})).await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Public note not found.");
    let admin = w.sign_in(LIMITED, &["ProjectAdmin"])?;
    let (status, body) = w.post(&approve, &admin, json!({})).await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    Ok(())
}

// ============================================================================
// `POST /incident/active/get-list`, `POST /incident/active/count`
// ============================================================================

/// The active incidents are read as get-list and count read (`IncidentAPI` with
/// `ActiveIncidentsQuery`): credentials first (401), a project's incidents only for a
/// caller who may read them (the database layer's refusal), and across projects only
/// the projects where the caller may read incidents.
async fn active_incidents_are_read_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    let created = incident_states(&w, PROJ).await?;
    let mut open = incident(INC_1);
    open.current_incident_state_id = created.clone();
    w.store.upsert_incident(open).await?;
    let mut elsewhere = incident(INC_2);
    elsewhere.project_id = OTHER_PROJ.to_string();
    elsewhere.current_incident_state_id = incident_states(&w, OTHER_PROJ).await?;
    w.store.upsert_incident(elsewhere).await?;

    for uri in ["/incident/active/get-list", "/incident/active/count"] {
        let answer = w
            .post(uri, &Caller::anonymous().multi_tenant(), json!({}))
            .await?;
        assert_eq!(answer.0, StatusCode::UNAUTHORIZED, "{uri}");
        let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
        let answer = w.post(uri, &alert_viewer, json!({})).await?;
        assert_refused(
            &answer,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_INCIDENTS_REFUSAL,
        );
    }

    w.sign_in_to(
        MEMBER,
        OTHER_PROJ,
        allow(&["ProjectUser", "AlertViewer"]),
        &[],
    )?;
    let across = w
        .sign_in_to(MEMBER, PROJ, allow(&["ProjectUser", "IncidentViewer"]), &[])?
        .multi_tenant();
    let (status, body) = w
        .post("/incident/active/get-list", &across, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 1);
    assert_eq!(body["data"][0]["_id"], INC_1);
    let (status, body) = w.post("/incident/active/count", &across, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 1);
    Ok(())
}

// ============================================================================
// `POST /incident-episode-member/add-incidents`, `POST /alert-episode-member/add-alerts`
// ============================================================================

/// `EpisodeMembersAdd.parseEpisodeId` and `parseIds` read the body before the project is
/// asked for ("A project is required to add incidents to an episode.").
async fn episode_member_adds_read_the_body_as_node_does() -> TestResult {
    let w = World::new().await?;
    let owner = w.owner()?;
    for (uri, episode_key, ids_key, singular, plural) in [
        (
            "/incident-episode-member/add-incidents",
            "incidentEpisodeId",
            "incidentIds",
            "incident",
            "incidents",
        ),
        (
            "/alert-episode-member/add-alerts",
            "alertEpisodeId",
            "alertIds",
            "alert",
            "alerts",
        ),
    ] {
        let not_an_episode = format!("{episode_key} must be the ID of the episode to add to.");
        for body in [
            json!({ ids_key: [INC_1] }),
            json!({ episode_key: "IE-1", ids_key: [INC_1] }),
        ] {
            assert_refused(
                &w.post(uri, &owner, body).await?,
                StatusCode::BAD_REQUEST,
                &not_an_episode,
            );
        }
        let not_a_list = format!("{ids_key} must be an array of {singular} IDs.");
        for body in [
            json!({ episode_key: EP_1 }),
            json!({ episode_key: EP_1, ids_key: INC_1 }),
        ] {
            assert_refused(
                &w.post(uri, &owner, body).await?,
                StatusCode::BAD_REQUEST,
                &not_a_list,
            );
        }
        let not_ids = format!("{ids_key} must only contain {singular} IDs.");
        for ids in [
            json!([{ "value": INC_1 }]),
            json!([INC_1, ""]),
            json!(["INC-1"]),
        ] {
            let answer = w
                .post(uri, &owner, json!({ episode_key: EP_1, ids_key: ids }))
                .await?;
            assert_refused(&answer, StatusCode::BAD_REQUEST, &not_ids);
        }
        let answer = w
            .post(uri, &owner, json!({ episode_key: EP_1, ids_key: [] }))
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            &format!("Please select at least one {singular} to add to the episode."),
        );
        let too_many: Vec<String> = (0..101)
            .map(|n| format!("00000000-0000-4000-8000-{n:012}"))
            .collect();
        let answer = w
            .post(uri, &owner, json!({ episode_key: EP_1, ids_key: too_many }))
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            &format!(
                "You can add at most 100 {plural} to an episode at a time. 101 were selected."
            ),
        );
        let answer = w
            .post(
                uri,
                &owner.clone().without(HEADER_PROJECT_ID),
                json!({ episode_key: EP_1, ids_key: [INC_1, INC_1] }),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            &format!("A project is required to add {plural} to an episode."),
        );
    }
    Ok(())
}

/// Adding members checks the caller may create them (`checkCallerMayAddMembers`, a
/// read-only credential included), refuses an episode the caller cannot reach, and
/// answers each record as `added`, `alreadyInEpisode` or `notAdded` with Node's reason.
async fn episode_member_adds_need_create_permission_and_say_why_a_record_is_not_added() -> TestResult
{
    let w = World::new().await?;
    let mut project = ProjectRecord::new(PROJ, "Acme");
    project.limit_incidents_to_one_episode = true;
    project.limit_alerts_to_one_episode = true;
    w.store.upsert_project(project).await?;
    const INC_3: &str = "d3333333-3333-4333-8333-333333333333";
    const INC_4: &str = "d4444444-4444-4444-8444-444444444444";
    const ALERT_2: &str = "e2222222-2222-4222-8222-222222222222";
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store.upsert_incident(incident(INC_3)).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    w.store.upsert_alert(alert(ALERT_2)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    w.store
        .upsert_episode(episode(EP_2, EpisodeKind::Incident))
        .await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Alert))
        .await?;
    w.store
        .upsert_episode(episode(EP_2, EpisodeKind::Alert))
        .await?;
    for (kind, record_id) in [
        (EpisodeKind::Incident, INC_3),
        (EpisodeKind::Alert, ALERT_2),
    ] {
        w.store
            .add_episode_member(EpisodeMemberRecord {
                id: uuid::Uuid::new_v4().to_string(),
                project_id: PROJ.to_string(),
                kind,
                episode_id: EP_2.to_string(),
                record_id: record_id.to_string(),
                added_at: t0(),
            })
            .await?;
    }

    let uri = "/incident-episode-member/add-incidents";
    let body = json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1, INC_2, INC_3, INC_4] });
    let viewer = w.sign_in(LIMITED, &["IncidentViewer"])?;
    assert_refused(&w.post(uri, &viewer, body.clone()).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("create", "incident episode members", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident Episode Member"));
    let read_only = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    assert_eq!(
        w.post(uri, &read_only, body.clone()).await?.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let adder = w.sign_in(MEMBER, &["CreateIncidentEpisodeMember"])?;
    let answer = w
        .post(
            uri,
            &adder,
            json!({ "incidentEpisodeId": INC_1, "incidentIds": [INC_1] }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "The episode to add the incidents to does not exist in this project, or you do not have access to it.");

    let (status, result) = w.post(uri, &adder, body.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    let not_found =
        "This incident does not exist in this project, or you do not have access to it.";
    assert_eq!(
        result,
        json!({
            "added": [INC_1],
            "alreadyInEpisode": [],
            "notAdded": [
                { "id": INC_2, "reason": not_found },
                { "id": INC_3, "reason": "Already in another episode. An incident can be in only one episode in this project." },
                { "id": INC_4, "reason": not_found },
            ],
        })
    );
    let (_, again) = w
        .post(
            uri,
            &adder,
            json!({ "incidentEpisodeId": EP_1, "incidentIds": [INC_1] }),
        )
        .await?;
    assert_eq!(again["alreadyInEpisode"], json!([INC_1]));

    let uri = "/alert-episode-member/add-alerts";
    let viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    let body = json!({ "alertEpisodeId": EP_1, "alertIds": [ALERT_1, ALERT_2, INC_1] });
    assert_refused(&w.post(uri, &viewer, body.clone()).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("create", "alert episode members", "Project Owner, Project Admin, Project Member, Alert Admin, Alert Member, Create Alert Episode Member"));
    let answer = w
        .post(
            uri,
            &adder,
            json!({ "alertEpisodeId": EP_1, "alertIds": [ALERT_1] }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY);
    let adder = w.sign_in(MEMBER, &["CreateAlertEpisodeMember"])?;
    let answer = w
        .post(
            uri,
            &adder,
            json!({ "alertEpisodeId": INC_1, "alertIds": [ALERT_1] }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "The episode to add the alerts to does not exist in this project, or you do not have access to it.");
    let (status, result) = w.post(uri, &adder, body).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        result,
        json!({
            "added": [ALERT_1],
            "alreadyInEpisode": [],
            "notAdded": [
                { "id": ALERT_2, "reason": "Already in another episode. An alert can be in only one episode in this project." },
                { "id": INC_1, "reason": "This alert does not exist in this project, or you do not have access to it." },
            ],
        })
    );
    Ok(())
}

// ============================================================================
// `IncidentVideoCallAPI`
// ============================================================================

const WORK_ON_CALLS_REFUSAL: &str = "You do not have permission to work on this incident's calls. Ask for the Incident Member role, or the Create Incident Video Call permission.";

/// Adding, reading from the provider, removing, reading again and dismissing are work on
/// the incident's calls (`IncidentVideoCallAPI.assertCanWorkOnCalls`): a read-only
/// credential and a caller who may not start the incident's calls are refused before
/// the call is read, and the call is read before the transcript text is.
async fn video_call_work_takes_the_permission_to_start_calls() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_video_call(suggesting_call(CALL_1, INC_1))
        .await?;
    let viewer = w.sign_in(LIMITED, &["IncidentViewer"])?;
    let read_only = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    let work = [
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/transcript"),
            json!({ "text": "Alice: it is the pool." }),
        ),
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/transcript/from-provider"),
            json!({}),
        ),
        (
            Method::DELETE,
            format!("/incident-video-call/{CALL_1}/transcript"),
            json!({}),
        ),
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/call-summary"),
            json!({}),
        ),
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
            json!({ "decision": "Dismissed" }),
        ),
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
            json!({ "decision": "Suggested" }),
        ),
    ];
    for (method, uri, body) in &work {
        let answer = w
            .call(method.clone(), uri, &viewer, Some(body.clone()))
            .await?;
        assert_refused(
            &answer,
            StatusCode::UNPROCESSABLE_ENTITY,
            WORK_ON_CALLS_REFUSAL,
        );
        let answer = w
            .call(method.clone(), uri, &read_only, Some(body.clone()))
            .await?;
        assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }

    let caller = w.sign_in(
        MEMBER,
        &["CreateIncidentVideoCall", "ReadIncidentVideoCall"],
    )?;
    let answer = w
        .post(
            "/incident-video-call/not-a-call/transcript",
            &caller,
            json!({}),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "A valid video call ID is required.",
    );
    let (status, body) = w
        .post(
            &format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
            &caller,
            json!({ "decision": "Dismissed" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "rootCauseSuggestionStatus": "Dismissed" }));
    Ok(())
}

/// Accepting a call's root cause edits the incident (`reviewRootCauseSuggestion`): the
/// text is checked first ("Write the root cause to save.", at most 50,000 JavaScript
/// characters as sent), then `IncidentService.updateOneById` refuses a caller who may not
/// update incidents; anyone who may (an Incident Member included) saves it.
async fn accepting_a_call_root_cause_takes_the_permission_to_update_incidents() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_video_call(suggesting_call(CALL_1, INC_1))
        .await?;
    let uri = format!("/incident-video-call/{CALL_1}/root-cause-suggestion");
    let call_reader = w.sign_in(LIMITED, &["ReadIncidentVideoCall"])?;

    let answer = w
        .post(
            &uri,
            &call_reader,
            json!({ "decision": "Accepted", "rootCause": "   " }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "Write the root cause to save.",
    );
    let too_long = "The root cause is too long: it can be up to 50,000 characters.";
    let padded = format!("{}  ", "a".repeat(49_999));
    let answer = w
        .post(
            &uri,
            &call_reader,
            json!({ "decision": "Accepted", "rootCause": padded }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, too_long);
    let emoji = "\u{1F600}".repeat(25_001);
    let answer = w
        .post(
            &uri,
            &call_reader,
            json!({ "decision": "Accepted", "rootCause": emoji }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, too_long);
    let answer = w
        .post(
            &uri,
            &call_reader,
            json!({ "decision": "Accepted", "rootCause": "Pool" }),
        )
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &refusal("update", "incidents", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Edit Incident"));
    let read_only = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    let answer = w
        .post(
            &uri,
            &read_only,
            json!({ "decision": "Accepted", "rootCause": "Pool" }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY);

    let incident_member = w.sign_in(MEMBER, &["IncidentMember"])?;
    let (status, body) = w
        .post(
            &uri,
            &incident_member,
            json!({ "decision": "Accepted", "rootCause": "  Database pool exhaustion  " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "rootCauseSuggestionStatus": "Accepted" }));
    let saved = w.store.get_incident(INC_1).await?.ok_or("incident")?;
    assert_eq!(
        saved.root_cause.as_deref(),
        Some("Database pool exhaustion")
    );
    let call = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(
        call.root_cause_suggestion_status,
        Some(RootCauseSuggestionStatus::Accepted)
    );
    assert_eq!(
        call.root_cause_suggestion_reviewed_by_user_id.as_deref(),
        Some(MEMBER)
    );
    assert_eq!(call.root_cause_suggestion_reviewed_at, Some(t0()));
    Ok(())
}

// ============================================================================
// `WhoWasToldAPI`
// ============================================================================

/// `WhoWasToldService` reads the incident (alert) with the caller's props: a member who may
/// not read the table is refused as the database layer refuses a read.
async fn who_was_told_takes_the_permission_to_read_the_record() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;

    let uri = format!("/who-was-told/incident/{INC_1}");
    assert_refused(
        &w.get(&uri, &alert_viewer).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        READ_INCIDENTS_REFUSAL,
    );
    assert_eq!(w.get(&uri, &incident_viewer).await?.0, StatusCode::OK);

    let uri = format!("/who-was-told/alert/{ALERT_1}");
    assert_refused(&w.get(&uri, &incident_viewer).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("read", "alerts", "Project Owner, Project Admin, Project Member, Viewer, Alert Admin, Alert Member, Alert Viewer, Read Alert"));
    assert_eq!(w.get(&uri, &alert_viewer).await?.0, StatusCode::OK);
    Ok(())
}

// ============================================================================
// `IncidentAlertAiActivityAPI`
// ============================================================================

/// `parseLogsRequest` and `parseRecordsRequest` check a request against Node's lists:
/// the log kinds (`INCIDENT_ALERT_AI_LOG_KINDS`), the parts and each part's outcomes
/// (`AI_OUTCOMES_PARTS`, `AI_OUTCOMES_PART_OUTCOMES`), and `skip` as a JavaScript whole
/// number from 0 to `AI_OUTCOMES_SCAN_LIMIT` (5000).
async fn ai_activity_requests_name_kinds_parts_and_outcomes_as_node_does() -> TestResult {
    const AI_1: &str = "c1000000-0000-4000-8000-000000000001";
    const AI_2: &str = "c1000000-0000-4000-8000-000000000002";
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .add_ai_activity_log(ai_log(
            AI_1,
            ("incident", INC_1),
            "Investigation",
            "confirmed",
            t0(),
        ))
        .await?;
    w.store
        .add_ai_activity_log(ai_log(
            AI_2,
            ("incident", INC_1),
            "FixTask",
            "verified",
            t0() - chrono::Duration::hours(1),
        ))
        .await?;
    let owner = w.owner()?;

    let answer = w
        .post(
            "/ai-activity/incident/logs",
            &owner,
            json!({ "kinds": ["investigation"] }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "kinds must be a list of: Investigation, Fix, FixTask, Command.",
    );
    let (status, body) = w
        .post(
            "/ai-activity/incident/logs",
            &owner,
            json!({ "kinds": ["FixTask", "Command"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids_of(&body["entries"]), vec![AI_2]);
    assert_eq!(body["hiddenKinds"], json!([]));
    assert_eq!(body["nextBefore"], Value::Null);

    let uri = "/ai-activity/outcomes/records";
    let answer = w
        .post(
            uri,
            &owner,
            json!({ "part": "investigations", "outcome": "confirmed" }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "The part must be one of: pages, remediationFixes, pullRequestFixes, rootCauses, dataSecurityAnalyses, dataSecurityChanges, dataSecurityProposals, issueVerdicts, leaks.");
    for (part, outcome) in [
        ("rootCauses", "confirmedRootCause"),
        ("pages", "confirmed"),
        ("leaks", ""),
    ] {
        let answer = w
            .post(uri, &owner, json!({ "part": part, "outcome": outcome }))
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            &format!("The outcome must be one of the outcomes of {part}, as the page counts them."),
        );
    }
    // The Data Security parts are read from Node's tables through the app's database service:
    // `tests/ai_outcomes_pg.rs` asks them.
    for (part, outcome) in [
        ("pages", "holding"),
        ("remediationFixes", "skipped"),
        ("pullRequestFixes", "awaitingDeploy"),
        ("rootCauses", "wrong"),
    ] {
        let (status, body) = w
            .post(uri, &owner, json!({ "part": part, "outcome": outcome }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{part}");
        assert_eq!(
            body,
            json!({ "part": part, "outcome": outcome, "total": 0, "records": [], "nextSkip": null })
        );
    }

    let not_a_skip = "The skip field must be a whole number from 0 to 5000.";
    for skip in [json!(5001), json!(2.5), json!(-1), json!("1")] {
        let answer = w
            .post(
                uri,
                &owner,
                json!({ "part": "rootCauses", "outcome": "confirmed", "skip": skip }),
            )
            .await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, not_a_skip);
    }
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "part": "rootCauses", "outcome": "confirmed", "skip": 0.0 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids_of(&body["records"]), vec![AI_1]);
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "part": "rootCauses", "outcome": "confirmed", "skip": 5000 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["records"], json!([]));
    Ok(())
}

/// Node's AI readers read with the caller's props: the logs and insights of incidents
/// (alerts) take a permission to read them (`IncidentAlertAiLogsReader.assertCanReadSubjects`),
/// and every entry, count and record is about an incident or alert the caller may read.
async fn ai_activity_follows_the_callers_read_access() -> TestResult {
    const AI_1: &str = "c1000000-0000-4000-8000-000000000001";
    const AI_2: &str = "c1000000-0000-4000-8000-000000000002";
    const AI_3: &str = "c1000000-0000-4000-8000-000000000003";
    const AI_4: &str = "c1000000-0000-4000-8000-000000000004";
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let hours = chrono::Duration::hours;
    for (id, subject, created_at) in [
        (AI_1, ("incident", INC_1), t0()),
        (AI_2, ("incident", INC_2), t0() - hours(1)),
        (AI_3, ("alert", ALERT_1), t0() - hours(2)),
        (
            AI_4,
            ("incident", "d9999999-9999-4999-8999-999999999999"),
            t0() - hours(3),
        ),
    ] {
        w.store
            .add_ai_activity_log(ai_log(
                id,
                subject,
                "Investigation",
                "confirmed",
                created_at,
            ))
            .await?;
    }
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    let read_alerts = refusal("read", "alerts", "Project Owner, Project Admin, Project Member, Viewer, Alert Admin, Alert Member, Alert Viewer, Read Alert");

    for uri in [
        "/ai-activity/incident/logs",
        "/ai-activity/incident/insights",
    ] {
        assert_refused(
            &w.post(uri, &alert_viewer, json!({})).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_INCIDENTS_REFUSAL,
        );
    }
    for uri in ["/ai-activity/alert/logs", "/ai-activity/alert/insights"] {
        assert_refused(
            &w.post(uri, &incident_viewer, json!({})).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            &read_alerts,
        );
    }

    let records = json!({ "part": "rootCauses", "outcome": "confirmed" });
    let (_, logs) = w
        .post("/ai-activity/incident/logs", &incident_viewer, json!({}))
        .await?;
    assert_eq!(ids_of(&logs["entries"]), vec![AI_1]);
    assert_eq!(logs["hiddenKinds"], json!(["Fix", "Command"]));
    let (_, insights) = w
        .post(
            "/ai-activity/incident/insights",
            &incident_viewer,
            json!({}),
        )
        .await?;
    assert_eq!(insights["totals"]["investigations"], 1);
    assert_eq!(insights["fixesHidden"], true);
    let (_, outcomes) = w
        .post("/ai-activity/outcomes", &incident_viewer, json!({}))
        .await?;
    assert_eq!(outcomes["rootCauses"]["confirmed"], 1);
    assert_eq!(outcomes["models"], Value::Null);
    assert_eq!(outcomes["remediationFixes"], Value::Null);
    let (_, listed) = w
        .post(
            "/ai-activity/outcomes/records",
            &incident_viewer,
            records.clone(),
        )
        .await?;
    assert_eq!(ids_of(&listed["records"]), vec![AI_1]);
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["nextSkip"], Value::Null);

    let (_, logs) = w
        .post("/ai-activity/alert/logs", &alert_viewer, json!({}))
        .await?;
    assert_eq!(ids_of(&logs["entries"]), vec![AI_3]);
    let (_, listed) = w
        .post(
            "/ai-activity/outcomes/records",
            &alert_viewer,
            records.clone(),
        )
        .await?;
    assert_eq!(ids_of(&listed["records"]), vec![AI_3]);

    let owner = w.owner()?;
    let (_, logs) = w
        .post("/ai-activity/incident/logs", &owner, json!({}))
        .await?;
    assert_eq!(ids_of(&logs["entries"]), vec![AI_1, AI_2]);
    assert_eq!(logs["hiddenKinds"], json!([]));
    let (_, listed) = w
        .post("/ai-activity/outcomes/records", &owner, records)
        .await?;
    assert_eq!(ids_of(&listed["records"]), vec![AI_1, AI_2, AI_3]);
    assert_eq!(listed["total"], 3);
    let (_, outcomes) = w.post("/ai-activity/outcomes", &owner, json!({})).await?;
    assert_eq!(outcomes["rootCauses"]["confirmed"], 3);
    assert_eq!(outcomes["rootCauses"]["completed"], 3);
    assert_eq!(
        outcomes["models"]["rootCauses"],
        json!([{ "modelName": "gpt-4o", "value": 3, "total": 3 }])
    );
    assert_eq!(outcomes["weeks"].as_array().map(Vec::len), Some(12));
    Ok(())
}

// ============================================================================
// `IncidentPostmortemActionItemAPI`
// ============================================================================

const SIGNED_IN_USER_REQUIRED: &str = "A logged-in user session is required.";

/// `trackFromPostmortemNote`: a person tracks them (`CommonAPI.assertAuthenticatedUser`);
/// the incident is read with their props (the database layer's refusal, then "The incident
/// was not found, or you cannot read it. ..."); each new item is created with their props,
/// a checked one as done.
async fn tracking_postmortem_action_items_reads_and_creates_as_the_caller() -> TestResult {
    let w = World::new().await?;
    let mut inc = incident(INC_1);
    inc.postmortem_note = "## Action items\n- [ ] Add alerts\n* [ ] Add a runbook\n- [x] Rotate keys\n  - [X] Page the DB team\n- [ ]   \nSee the timeline.".to_string();
    w.store.upsert_incident(inc).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    let uri = "/incident-postmortem-action-item/track-from-postmortem";
    let body = json!({ "incidentId": INC_1 });
    let not_found = "The incident was not found, or you cannot read it. Open the incident again, then track its action items.";

    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    assert_refused(
        &w.post(uri, &key, body.clone()).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        SIGNED_IN_USER_REQUIRED,
    );
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    assert_refused(
        &w.post(uri, &alert_viewer, body.clone()).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        READ_INCIDENTS_REFUSAL,
    );
    let viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    for missing in [INC_2, "d9999999-9999-4999-8999-999999999999"] {
        let answer = w
            .post(uri, &viewer, json!({ "incidentId": missing }))
            .await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, not_found);
    }
    let answer = w.post(uri, &viewer, body.clone()).await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &refusal("create", "postmortem action items", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Postmortem Action Item"));
    assert!(w.store.list_action_items(INC_1).await?.is_empty());

    let tracker = w.sign_in(
        MEMBER,
        &["IncidentViewer", "CreateIncidentPostmortemActionItem"],
    )?;
    let (status, tracked) = w.post(uri, &tracker, body.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tracked, json!({ "trackedCount": 4, "listedCount": 4 }));
    let mut items: Vec<(String, bool)> = w
        .store
        .list_action_items(INC_1)
        .await?
        .into_iter()
        .map(|item| (item.title, item.is_completed))
        .collect();
    items.sort();
    assert_eq!(
        items,
        vec![
            ("Add a runbook".to_string(), false),
            ("Add alerts".to_string(), false),
            ("Page the DB team".to_string(), true),
            ("Rotate keys".to_string(), true),
        ]
    );

    // Nothing new to create: a reader may ask again.
    let (status, tracked) = w.post(uri, &viewer, body).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tracked, json!({ "trackedCount": 0, "listedCount": 4 }));
    Ok(())
}

/// `PostmortemActionItemCodeTasks.start`: a person asks; the item is read with their props
/// ("The action item was not found, or you cannot read it. ..."); asking takes permission
/// to edit it; a closed item is refused; the project's AI switch is asked; and what they
/// add is at most 3000 characters.
async fn starting_an_action_item_code_task_follows_node() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store
        .upsert_action_item(action_item(ACTION_1, INC_1, "Add alerts"))
        .await?;
    w.store
        .upsert_action_item(action_item(ACTION_2, INC_2, "Rotate keys"))
        .await?;
    let uri = "/incident-postmortem-action-item/start-code-task";
    let ask =
        |item: &str| json!({ "kind": "PullRequest", "actionItemId": item, "repositoryId": REPO_1 });
    let not_found = "The action item was not found, or you cannot read it. Open the postmortem again, then ask again.";

    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    assert_refused(
        &w.post(uri, &key, ask(ACTION_1)).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        SIGNED_IN_USER_REQUIRED,
    );
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    assert_refused(&w.post(uri, &alert_viewer, ask(ACTION_1)).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("read", "postmortem action items", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Postmortem Action Item"));
    let viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    for missing in [ACTION_2, "59999999-9999-4999-8999-999999999999"] {
        assert_refused(
            &w.post(uri, &viewer, ask(missing)).await?,
            StatusCode::BAD_REQUEST,
            not_found,
        );
    }
    assert_refused(&w.post(uri, &viewer, ask(ACTION_1)).await?, StatusCode::UNPROCESSABLE_ENTITY, "Asking OneUptime AI to write an action item's pull request takes permission to edit the action item. Ask a Project Admin for the Edit Postmortem Action Item permission.");

    let editor = w.sign_in(
        MEMBER,
        &["IncidentViewer", "EditIncidentPostmortemActionItem"],
    )?;
    let too_long = json!({ "kind": "Test", "actionItemId": ACTION_1, "repositoryId": REPO_1, "instructions": format!("  {}  ", "a".repeat(3001)) });
    let answer = w.post(uri, &editor, too_long).await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "What you add for OneUptime AI can be at most 3000 characters. Shorten it, and put the rest in the action item's description.");
    let just_fits = json!({ "kind": "Test", "actionItemId": ACTION_1, "repositoryId": REPO_1, "instructions": format!("  {}  ", "a".repeat(3000)) });
    let (status, started) = w.post(uri, &editor, just_fits).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(started["taskId"]
        .as_str()
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()));

    let mut project = ProjectRecord::new(PROJ, "Acme");
    project.enable_ai = false;
    w.store.upsert_project(project).await?;
    assert_refused(
        &w.post(uri, &editor, ask(ACTION_1)).await?,
        StatusCode::BAD_REQUEST,
        AI_DISABLED,
    );
    let mut done = action_item(ACTION_1, INC_1, "Add alerts");
    done.is_completed = true;
    w.store.upsert_action_item(done).await?;
    assert_refused(
        &w.post(uri, &editor, ask(ACTION_1)).await?,
        StatusCode::BAD_REQUEST,
        "This action item is closed. Reopen it first, then ask OneUptime AI for its pull request.",
    );
    Ok(())
}

// ============================================================================
// `PublicNoteApprovalRoutes`
// ============================================================================

const NOT_A_PERSON: &str =
    "Only a signed-in person can approve or reject a public note: approvers are people.";

/// `PublicNoteApprovalRoutes.register`: `ServerProductRoutes.refuseWhileOff` runs once the
/// caller is read, then the route asks who the caller is, and only then reads the note ID
/// (`readNoteId`), the comment or reason (`readText`) and the note IDs (`readNoteIds`).
async fn approval_routes_check_the_caller_before_reading_the_request() -> TestResult {
    let w = World::new().await?;
    let anonymous = Caller::anonymous();
    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    let owner = w.owner()?;

    for uri in [
        "/incident-public-note/not-a-note/approve",
        "/incident-public-note/not-a-note/reject",
        "/incident-public-note/not-a-note/resubmit",
        "/incident-public-note/not-a-note/discard-edit",
    ] {
        assert_eq!(
            w.post(uri, &anonymous, json!({})).await?.0,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
    let answer = w
        .post(
            "/incident-public-note/approval/notes",
            &anonymous,
            json!({ "noteIds": "all" }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNAUTHORIZED);

    for (uri, body) in [
        ("/incident-public-note/not-a-note/approve", json!({})),
        (
            &*format!("/incident-public-note/{NOTE_1}/reject"),
            json!({ "reason": 5 }),
        ),
    ] {
        assert_refused(
            &w.post(uri, &key, body).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            NOT_A_PERSON,
        );
    }

    let answer = w
        .post(
            "/incident-public-note/not-a-note/approve",
            &owner,
            json!({}),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "A valid note ID is required.",
    );
    let answer = w
        .post(
            &format!("/incident-public-note/{NOTE_1}/approve"),
            &owner,
            json!({ "comment": ["ok"] }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "comment must be text.");
    let answer = w
        .post(
            "/incident-public-note/not-a-note/resubmit",
            &owner,
            json!({}),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "A valid note ID is required.",
    );
    Ok(())
}

/// A decision, a resubmission and a withdrawn edit are refused while the server has the
/// notes' product off (`ServerProductRoutes.refuseWhileOff`): Incidents for incident and
/// episode notes, Scheduled Maintenance for maintenance notes. Before anything else, so an
/// API key is told the product is off, not that it is not a person.
async fn approval_decisions_wait_while_the_product_is_off() -> TestResult {
    let w = World::new().await?;
    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    w.state
        .server_disabled_products
        .write()
        .insert("ScheduledMaintenance".to_string());
    for action in ["approve", "reject", "resubmit", "discard-edit"] {
        let (status, body) = w
            .post(
                &format!("/scheduled-maintenance-public-note/{NOTE_1}/{action}"),
                &key,
                json!({}),
            )
            .await?;
        assert!(
            status.is_client_error() && status != StatusCode::UNPROCESSABLE_ENTITY,
            "{action}: {status} {body}"
        );
        assert_ne!(body["message"], NOT_A_PERSON);
    }
    let answer = w
        .post(
            &format!("/incident-public-note/{NOTE_1}/approve"),
            &key,
            json!({}),
        )
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, NOT_A_PERSON);

    w.state
        .server_disabled_products
        .write()
        .insert("Incidents".to_string());
    for base in ["/incident-public-note", "/incident-episode-public-note"] {
        let (status, body) = w
            .post(&format!("{base}/{NOTE_1}/approve"), &key, json!({}))
            .await?;
        assert!(
            status.is_client_error() && status != StatusCode::UNPROCESSABLE_ENTITY,
            "{base}: {status} {body}"
        );
    }
    // Where each note stands, and who approves, are reads: asked while the product is off.
    let owner = w.owner()?;
    let (status, body) = w
        .post(
            "/incident-public-note/approval/notes",
            &owner,
            json!({ "noteIds": [] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "notes": [] }));
    Ok(())
}

/// Each action answers `PublicNoteApprovalOutcome`: the note, where it stands
/// (`PublicNoteApprovalState`) and whether it is on status pages.
async fn approval_actions_answer_where_the_note_stands() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(1, "Comms", &[OWNER], &[]), (2, "Legal", &[MEMBER], &[])]),
        )
        .await?;
    let mut draft = note(NOTE_1, kind, INC_1);
    draft.is_published = false;
    w.store.upsert_note(draft).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_1, kind, 1))
        .await?;
    let mut edited = note(NOTE_2, kind, INC_1);
    edited.pending_edit_note = Some("We fixed it.".to_string());
    w.store.upsert_note(edited).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_2, kind, 1))
        .await?;
    let owner = w.owner()?;
    let legal = w.sign_in(MEMBER, &["ProjectMember"])?;
    let stands = |note_id: &str, state: &str, is_published: bool| {
        (
            StatusCode::OK,
            json!({ "noteId": note_id, "state": state, "isPublished": is_published }),
        )
    };

    let draft_uri = |action: &str| format!("/incident-public-note/{NOTE_1}/{action}");
    assert_eq!(
        w.post(&draft_uri("approve"), &owner, json!({})).await?,
        stands(NOTE_1, "WaitingForApproval", false)
    );
    assert_eq!(
        w.post(
            &draft_uri("reject"),
            &legal,
            json!({ "reason": "Too vague" })
        )
        .await?,
        stands(NOTE_1, "Rejected", false)
    );
    // Sent again by an editor who approves no step of it.
    let editor = w.sign_in(LIMITED, &["ProjectMember"])?;
    assert_eq!(
        w.post(&draft_uri("resubmit"), &editor, json!({})).await?,
        stands(NOTE_1, "WaitingForApproval", false)
    );
    assert_eq!(
        w.post(&draft_uri("approve"), &owner, json!({})).await?,
        stands(NOTE_1, "WaitingForApproval", false)
    );
    assert_eq!(
        w.post(&draft_uri("approve"), &legal, json!({})).await?,
        stands(NOTE_1, "Published", true)
    );

    let edit_uri = |action: &str| format!("/incident-public-note/{NOTE_2}/{action}");
    assert_eq!(
        w.post(&edit_uri("approve"), &owner, json!({})).await?,
        stands(NOTE_2, "EditWaitingForApproval", true)
    );
    assert_eq!(
        w.post(&edit_uri("reject"), &legal, json!({ "reason": "Not yet" }))
            .await?,
        stands(NOTE_2, "EditRejected", true)
    );
    assert_eq!(
        w.post(&edit_uri("resubmit"), &owner, json!({})).await?,
        stands(NOTE_2, "EditWaitingForApproval", true)
    );
    assert_eq!(
        w.post(&edit_uri("discard-edit"), &owner, json!({})).await?,
        stands(NOTE_2, "Published", true)
    );
    let kept = w.store.get_note(kind, NOTE_2).await?.ok_or("note")?;
    assert_eq!(
        (kept.note.as_str(), kept.pending_edit_note),
        ("We are investigating.", None)
    );
    Ok(())
}

const NOT_WAITING: &str = "This public note is not waiting for approval.";
const NO_STEPS: &str = "Nobody can approve this public note: no approvers are set up. A Project Admin can add them in Settings > Public Note Approval.";
const APPROVED_EARLIER_STEP: &str =
    "You approved an earlier step of this public note, so someone else has to approve this one.";
const REASON_REQUIRED: &str = "Say why the public note is rejected: its author sees the reason.";

fn not_an_approver(step_label: &str) -> String {
    format!("You are not an approver of {step_label}, which this public note is waiting for.")
}

/// `PublicNoteApprovalEngine.readNoteAsReader`: the note is read with the caller's props, so
/// a caller who may not read the kind of note is refused as the database layer refuses the
/// read, and a note they cannot see - another project's, missing, or of an incident private
/// to others - is "Public note not found.".
async fn deciding_reads_the_note_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    let everyone: &[&str] = &[OWNER, MEMBER, LIMITED];
    for kind in [
        kind,
        NoteKind::IncidentEpisodePublicNote,
        NoteKind::ScheduledMaintenancePublicNote,
    ] {
        w.store
            .upsert_approval_policy(kind, approval_steps(&[(1, "Comms", everyone, &[])]))
            .await?;
    }
    for (note_id, parent) in [(NOTE_1, INC_1), (NOTE_2, INC_2)] {
        let mut draft = note(note_id, kind, parent);
        draft.is_published = false;
        w.store.upsert_note(draft).await?;
        w.store
            .upsert_approval_request(waiting_request(note_id, kind, 1))
            .await?;
    }
    let mut elsewhere = note(NOTE_3, kind, INC_1);
    elsewhere.project_id = OTHER_PROJ.to_string();
    elsewhere.is_published = false;
    w.store.upsert_note(elsewhere).await?;

    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    for (base, records, titles) in [
        ("/incident-public-note", "incident public notes", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Status Page Note"),
        ("/incident-episode-public-note", "incident episode public notes", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Episode Public Note"),
        ("/scheduled-maintenance-public-note", "maintenance event public notes", "Project Owner, Project Admin, Project Member, Viewer, Scheduled Maintenance Admin, Scheduled Maintenance Member, Scheduled Maintenance Viewer, Read Scheduled Maintenance Status Page Note"),
    ] {
        let answer = w.post(&format!("{base}/{NOTE_1}/approve"), &alert_viewer, json!({})).await?;
        assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &refusal("read", records, titles));
    }

    let viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    for hidden in [NOTE_2, NOTE_3, "b9999999-9999-4999-8999-999999999999"] {
        let answer = w
            .post(
                &format!("/incident-public-note/{hidden}/approve"),
                &viewer,
                json!({}),
            )
            .await?;
        assert_refused(&answer, StatusCode::NOT_FOUND, "Public note not found.");
    }
    let (status, body) = w
        .post(
            &format!("/incident-public-note/{NOTE_1}/approve"),
            &viewer,
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    let owner = w.owner()?;
    let (status, body) = w
        .post(
            &format!("/incident-public-note/{NOTE_2}/approve"),
            &owner,
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    Ok(())
}

const SENT_BY_YOU: &str =
    "You sent this public note for approval, so someone else has to approve or reject it.";

/// `PublicNoteApproval.getDecisionRefusal` (`sentByYou`): whoever sent a note for approval -
/// its author, or who sent it again after a rejection - may not approve or reject it, even
/// when they are an approver, so no note reaches status pages on its sender's word alone.
async fn nobody_decides_a_public_note_they_sent_for_approval() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(kind, approval_steps(&[(1, "Comms", &[OWNER, MEMBER], &[])]))
        .await?;
    let owner = w.owner()?;
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    // The owner wrote the note; it waits, never asked about yet.
    let mut draft = note(NOTE_1, kind, INC_1);
    draft.is_published = false;
    w.store.upsert_note(draft).await?;
    let uri = |action: &str| format!("/incident-public-note/{NOTE_1}/{action}");

    for (action, body) in [
        ("approve", json!({})),
        ("reject", json!({ "reason": "No." })),
    ] {
        assert_refused(
            &w.post(&uri(action), &owner, body).await?,
            StatusCode::BAD_REQUEST,
            SENT_BY_YOU,
        );
    }
    assert!(w.store.get_approval_request(kind, NOTE_1).await?.is_none());
    let summary = |caller| {
        let w = &w;
        async move {
            let (_, body) = w
                .post(
                    "/incident-public-note/approval/notes",
                    caller,
                    json!({ "noteIds": [NOTE_1] }),
                )
                .await?;
            Ok::<_, Box<dyn Error>>(body["notes"][0]["canCallerDecide"].clone())
        }
    };
    assert_eq!(summary(&owner).await?, json!(false));
    assert_eq!(summary(&member).await?, json!(true));

    // Another approver rejects it; the request keeps who sent it.
    let (status, body) = w
        .post(&uri("reject"), &member, json!({ "reason": "Say when." }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let request = w
        .store
        .get_approval_request(kind, NOTE_1)
        .await?
        .ok_or("request")?;
    assert_eq!(request.submitted_by_user_id.as_deref(), Some(OWNER));

    // Sent again by the member, it is the member's to wait on: the owner decides it now.
    let (status, body) = w.post(&uri("resubmit"), &member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_refused(
        &w.post(&uri("approve"), &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        SENT_BY_YOU,
    );
    let (status, body) = w.post(&uri("approve"), &owner, json!({})).await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    Ok(())
}

/// `PublicNoteApproval.getDecisionRefusal` and `PublicNoteApprovalEngine.decide`: a note
/// that waits is decided by someone named on the step it waits for - themselves or through a
/// team, a master admin no different - and an approval takes someone who did not approve an
/// earlier step in this round; rejecting takes a reason. The steps are the project's steps as
/// they are now, whether approval is switched on or not.
async fn deciding_takes_an_approver_of_the_step_the_note_waits_for() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(2, "  ", &[], &[TEAM_1]), (1, "Comms", &[OWNER], &[])]),
        )
        .await?;
    let mut draft = note(NOTE_1, kind, INC_1);
    draft.is_published = false;
    w.store.upsert_note(draft).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_1, kind, 1))
        .await?;
    let owner = w.sign_in_to(OWNER, PROJ, allow(OWNER_PERMS), &[TEAM_1])?;
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    let teammate = w.sign_in_to(LIMITED, PROJ, allow(&["ProjectMember"]), &[TEAM_1])?;
    let master_admin = w.master_admin()?;
    let uri = |action: &str| format!("/incident-public-note/{NOTE_1}/{action}");

    let comms = not_an_approver("step 1 (\"Comms\")");
    assert_refused(
        &w.post(&uri("approve"), &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &comms,
    );
    assert_refused(
        &w.post(&uri("approve"), &master_admin, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &comms,
    );
    for reason in [json!({}), json!({ "reason": "   " })] {
        assert_refused(
            &w.post(&uri("reject"), &owner, reason).await?,
            StatusCode::BAD_REQUEST,
            REASON_REQUIRED,
        );
    }
    let (status, _) = w
        .post(
            &uri("approve"),
            &owner,
            json!({ "comment": "  Looks right  " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let request = w
        .store
        .get_approval_request(kind, NOTE_1)
        .await?
        .ok_or("request")?;
    assert_eq!(request.current_step_order, 2);
    let approval = request.step_records.last().ok_or("approval")?;
    assert_eq!(
        (
            approval.order,
            approval.status.as_str(),
            approval.decided_by_user_id.as_deref(),
            approval.text.as_deref(),
            approval.decided_at
        ),
        (1, "Approved", Some(OWNER), Some("Looks right"), Some(t0()))
    );

    // The owner is in the team step 2 names, but approved step 1.
    assert_refused(
        &w.post(&uri("approve"), &owner, json!({})).await?,
        StatusCode::BAD_REQUEST,
        APPROVED_EARLIER_STEP,
    );
    assert_refused(
        &w.post(&uri("approve"), &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &not_an_approver("step 2"),
    );
    let notes = w
        .post(
            "/incident-public-note/approval/notes",
            &owner,
            json!({ "noteIds": [NOTE_1] }),
        )
        .await?;
    assert_eq!(notes.1["notes"][0]["canCallerDecide"], json!(false));
    let notes = w
        .post(
            "/incident-public-note/approval/notes",
            &teammate,
            json!({ "noteIds": [NOTE_1] }),
        )
        .await?;
    assert_eq!(notes.1["notes"][0]["canCallerDecide"], json!(true));
    let notes = w
        .post(
            "/incident-public-note/approval/notes",
            &master_admin,
            json!({ "noteIds": [NOTE_1] }),
        )
        .await?;
    assert_eq!(notes.1["notes"][0]["canCallerDecide"], json!(false));

    // An earlier approver may still reject. The reason is kept to 2000 JavaScript
    // characters: the emoji JavaScript would cut in half is left out.
    let long_reason = format!("{}\u{1F600}", "x".repeat(1999));
    let (status, _) = w
        .post(&uri("reject"), &owner, json!({ "reason": long_reason }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    let request = w
        .store
        .get_approval_request(kind, NOTE_1)
        .await?
        .ok_or("request")?;
    let rejection = request.step_records.last().ok_or("rejection")?;
    assert_eq!(
        (rejection.order, rejection.status.as_str()),
        (2, "Rejected")
    );
    assert_eq!(rejection.text.as_deref(), Some("x".repeat(1999).as_str()));
    assert_refused(
        &w.post(&uri("approve"), &owner, json!({})).await?,
        StatusCode::BAD_REQUEST,
        NOT_WAITING,
    );

    // Sent again - by the member, who decides none of it - it is a new round: the owner
    // approves step 1 again.
    assert_eq!(
        w.post(&uri("resubmit"), &member, json!({})).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        w.post(&uri("approve"), &owner, json!({})).await?.0,
        StatusCode::OK
    );
    let (status, body) = w.post(&uri("approve"), &teammate, json!({})).await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    assert!(
        w.store
            .get_note(kind, NOTE_1)
            .await?
            .ok_or("note")?
            .is_published
    );
    assert_refused(
        &w.post(&uri("approve"), &owner, json!({})).await?,
        StatusCode::BAD_REQUEST,
        NOT_WAITING,
    );

    Ok(())
}

/// A step taken out since: an edit waiting for a step past the last waits for the last
/// step, asked again, and its approval publishes the edit.
// In memory only: Node keeps where a note stands in its approval as the approvals of its
// round, never as a step's number, so no request waits past the last step there.
#[tokio::test]
async fn an_edit_waiting_past_the_last_step_is_asked_the_last_step_again() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(2, "  ", &[], &[TEAM_1]), (1, "Comms", &[OWNER], &[])]),
        )
        .await?;
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    let teammate = w.sign_in_to(LIMITED, PROJ, allow(&["ProjectMember"]), &[TEAM_1])?;
    let mut edited = note(NOTE_2, kind, INC_1);
    edited.pending_edit_note = Some("Fixed.".to_string());
    w.store.upsert_note(edited).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_2, kind, 7))
        .await?;
    let answer = w
        .post(
            &format!("/incident-public-note/{NOTE_2}/approve"),
            &member,
            json!({}),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, &not_an_approver("step 2"));
    let (status, body) = w
        .post(
            &format!("/incident-public-note/{NOTE_2}/approve"),
            &teammate,
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("Published"))
    );
    let published = w.store.get_note(kind, NOTE_2).await?.ok_or("note")?;
    assert_eq!(
        (published.note.as_str(), published.pending_edit_note),
        ("Fixed.", None)
    );
    Ok(())
}

/// A kind of note with no steps waits for nobody; a single step is "the approval step", by
/// its name when it has one; a note never asked about waits for the first step; and the
/// steps decide even once approval is switched off.
// In memory only: Node keeps no switch for approval apart from its steps, so a policy
// switched off is one with no steps, which nobody approves by.
#[tokio::test]
async fn deciding_names_the_step_as_node_does() -> TestResult {
    let w = World::new().await?;
    let owner = w.owner()?;
    let member = w.sign_in(MEMBER, &["ProjectMember"])?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    for kind in [
        NoteKind::IncidentEpisodePublicNote,
        NoteKind::ScheduledMaintenancePublicNote,
    ] {
        // The member wrote it: the owner, who did not, decides it.
        let mut draft = note(NOTE_1, kind, EP_1);
        draft.is_published = false;
        draft.created_by_user_id = Some(MEMBER.to_string());
        w.store.upsert_note(draft).await?;
    }
    let episode_note = format!("/incident-episode-public-note/{NOTE_1}/approve");
    let maintenance_note = format!("/scheduled-maintenance-public-note/{NOTE_1}/approve");
    assert_refused(
        &w.post(&episode_note, &owner, json!({})).await?,
        StatusCode::BAD_REQUEST,
        NO_STEPS,
    );

    let mut switched_off = approval_steps(&[(1, "", &[OWNER], &[])]);
    switched_off.is_enabled = false;
    w.store
        .upsert_approval_policy(NoteKind::IncidentEpisodePublicNote, switched_off)
        .await?;
    w.store
        .upsert_approval_policy(
            NoteKind::ScheduledMaintenancePublicNote,
            approval_steps(&[(1, "Sign-off", &[OWNER], &[])]),
        )
        .await?;
    assert_refused(
        &w.post(&episode_note, &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &not_an_approver("the approval step"),
    );
    assert_refused(
        &w.post(&maintenance_note, &member, json!({})).await?,
        StatusCode::BAD_REQUEST,
        &not_an_approver("the approval step \"Sign-off\""),
    );

    for (uri, kind) in [
        (&episode_note, NoteKind::IncidentEpisodePublicNote),
        (&maintenance_note, NoteKind::ScheduledMaintenancePublicNote),
    ] {
        let (status, body) = w.post(uri, &owner, json!({})).await?;
        assert_eq!(
            (status, body["state"].clone()),
            (StatusCode::OK, json!("Published"))
        );
        let request = w
            .store
            .get_approval_request(kind, NOTE_1)
            .await?
            .ok_or("request")?;
        assert_eq!(request.status, PublicNoteApprovalStatus::Approved);
        assert_eq!(request.step_records.len(), 1);
    }
    Ok(())
}

const STILL_WAITING: &str = "This public note is already waiting for approval.";
const NO_EDIT_WAITING: &str = "This public note has no edit waiting for approval.";

/// `PublicNoteApprovalEngine.resubmit` and `discardEdit` read the note as its editor
/// (`readNoteAsEditor`): a read-only credential, then a caller without an update permission
/// on the kind of note, are refused as an update is; a note they cannot see is
/// `getUnwrittenByIdError`'s "Incident Public Note not found.".
async fn sending_again_and_withdrawing_take_who_may_edit_the_note() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store
        .upsert_approval_policy(kind, approval_steps(&[(1, "Comms", &[OWNER], &[])]))
        .await?;
    for (note_id, parent) in [(NOTE_1, INC_1), (NOTE_2, INC_2)] {
        let mut rejected = note(note_id, kind, parent);
        rejected.is_published = false;
        w.store.upsert_note(rejected).await?;
        let mut request = waiting_request(note_id, kind, 1);
        request.status = PublicNoteApprovalStatus::Rejected;
        w.store.upsert_approval_request(request).await?;
    }
    let viewer = w.sign_in(MEMBER, &["IncidentViewer", "ScheduledMaintenanceViewer"])?;
    let read_only = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    for (base, records, titles) in [
        ("/incident-public-note", "incident public notes", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Edit Incident Status Page Note"),
        ("/incident-episode-public-note", "incident episode public notes", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Edit Incident Episode Public Note"),
        ("/scheduled-maintenance-public-note", "maintenance event public notes", "Project Owner, Project Admin, Project Member, Scheduled Maintenance Admin, Scheduled Maintenance Member, Edit Scheduled Maintenance Status Page Note"),
    ] {
        for action in ["resubmit", "discard-edit"] {
            let uri = format!("{base}/{NOTE_1}/{action}");
            assert_refused(&w.post(&uri, &viewer, json!({})).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("update", records, titles));
            assert_eq!(w.post(&uri, &read_only, json!({})).await?.0, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        }
    }

    let editor = w.sign_in(MEMBER, &["EditIncidentPublicNote"])?;
    let owner = w.owner()?;
    for (base, name) in [
        ("/incident-public-note", "Incident Public Note"),
        (
            "/incident-episode-public-note",
            "Incident Episode Public Note",
        ),
        (
            "/scheduled-maintenance-public-note",
            "Maintenance Event Public Note",
        ),
    ] {
        let answer = w
            .post(
                &format!("{base}/b9999999-9999-4999-8999-999999999999/resubmit"),
                &owner,
                json!({}),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::NOT_FOUND,
            &format!("{name} not found."),
        );
    }
    let answer = w
        .post(
            &format!("/incident-public-note/{NOTE_2}/resubmit"),
            &editor,
            json!({}),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::NOT_FOUND,
        "Incident Public Note not found.",
    );
    assert_eq!(
        w.store
            .get_approval_request(kind, NOTE_2)
            .await?
            .ok_or("request")?
            .status,
        PublicNoteApprovalStatus::Rejected
    );

    let (status, body) = w
        .post(
            &format!("/incident-public-note/{NOTE_1}/resubmit"),
            &editor,
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("WaitingForApproval"))
    );
    Ok(())
}

/// What may be sent again or withdrawn (`PublicNoteApprovalEngine.resubmit`,
/// `discardEdit`): a published note is "not waiting"; only a rejected note (or edit) is sent
/// again, one that waits "is already waiting"; only a published note's waiting or rejected
/// edit is withdrawn, which leaves the note as it was approved.
async fn sending_again_and_withdrawing_follow_where_the_note_stands() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_approval_policy(
            kind,
            approval_steps(&[(3, "Comms", &[OWNER], &[]), (5, "Legal", &[OWNER], &[])]),
        )
        .await?;
    // NOTE_1: a new note that waits; NOTE_2: a published note whose edit was rejected after
    // step 3 approved it; NOTE_3: a published note; NOTE_4: a rejected new note.
    let mut waiting = note(NOTE_1, kind, INC_1);
    waiting.is_published = false;
    w.store.upsert_note(waiting).await?;
    w.store
        .upsert_approval_request(waiting_request(NOTE_1, kind, 3))
        .await?;
    let mut edited = note(NOTE_2, kind, INC_1);
    edited.pending_edit_note = Some("We fixed it.".to_string());
    w.store.upsert_note(edited).await?;
    let mut edit_rejected = waiting_request(NOTE_2, kind, 5);
    edit_rejected.status = PublicNoteApprovalStatus::Rejected;
    w.store.upsert_approval_request(edit_rejected).await?;
    w.store.upsert_note(note(NOTE_3, kind, INC_1)).await?;
    let mut rejected = note(NOTE_4, kind, INC_1);
    rejected.is_published = false;
    w.store.upsert_note(rejected).await?;
    let mut rejection = waiting_request(NOTE_4, kind, 5);
    rejection.status = PublicNoteApprovalStatus::Rejected;
    w.store.upsert_approval_request(rejection).await?;
    let editor = w.sign_in(MEMBER, &["EditIncidentPublicNote"])?;
    let uri = |note_id: &str, action: &str| format!("/incident-public-note/{note_id}/{action}");

    assert_refused(
        &w.post(&uri(NOTE_3, "resubmit"), &editor, json!({})).await?,
        StatusCode::BAD_REQUEST,
        NOT_WAITING,
    );
    assert_refused(
        &w.post(&uri(NOTE_1, "resubmit"), &editor, json!({})).await?,
        StatusCode::BAD_REQUEST,
        STILL_WAITING,
    );
    for note_id in [NOTE_1, NOTE_3, NOTE_4] {
        assert_refused(
            &w.post(&uri(note_id, "discard-edit"), &editor, json!({}))
                .await?,
            StatusCode::BAD_REQUEST,
            NO_EDIT_WAITING,
        );
    }

    // Sent again, the edit waits for the first step.
    let (status, body) = w.post(&uri(NOTE_2, "resubmit"), &editor, json!({})).await?;
    assert_eq!(
        (status, body["state"].clone()),
        (StatusCode::OK, json!("EditWaitingForApproval"))
    );
    let request = w
        .store
        .get_approval_request(kind, NOTE_2)
        .await?
        .ok_or("request")?;
    assert_eq!(
        (request.status, request.current_step_order),
        (PublicNoteApprovalStatus::PendingApproval, 3)
    );
    let (status, body) = w
        .post(&uri(NOTE_2, "discard-edit"), &editor, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "noteId": NOTE_2, "state": "Published", "isPublished": true })
    );
    let kept = w.store.get_note(kind, NOTE_2).await?.ok_or("note")?;
    assert_eq!(
        (
            kept.note.as_str(),
            kept.pending_edit_note,
            kept.is_published
        ),
        ("We are investigating.", None, true)
    );
    assert_eq!(
        w.store
            .get_approval_request(kind, NOTE_2)
            .await?
            .ok_or("request")?
            .status,
        PublicNoteApprovalStatus::Approved
    );

    // Node publishes a note sent again once approval is switched off; this port refuses it
    // and changes nothing.
    let mut switched_off = approval_steps(&[(3, "Comms", &[OWNER], &[])]);
    switched_off.is_enabled = false;
    w.store.upsert_approval_policy(kind, switched_off).await?;
    assert_eq!(
        w.post(&uri(NOTE_4, "resubmit"), &editor, json!({}))
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.store
            .get_approval_request(kind, NOTE_4)
            .await?
            .ok_or("request")?
            .status,
        PublicNoteApprovalStatus::Rejected
    );
    assert!(
        !w.store
            .get_note(kind, NOTE_4)
            .await?
            .ok_or("note")?
            .is_published
    );
    Ok(())
}

/// The two reads take a reader of the notes: who approves (`approval/policy`,
/// `CommonAPI.assertPermittedInProject` with the model's read permissions), and where each
/// note stands (`approval/notes`, `describeNotes` reading the notes with the caller's props:
/// none asked about is no read, and only notes they may read are told).
async fn approval_reads_take_the_permission_to_read_the_notes() -> TestResult {
    let w = World::new().await?;
    let kind = NoteKind::IncidentPublicNote;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store.upsert_note(note(NOTE_1, kind, INC_1)).await?;
    w.store.upsert_note(note(NOTE_2, kind, INC_2)).await?;
    let mut elsewhere = note(NOTE_3, kind, INC_1);
    elsewhere.project_id = OTHER_PROJ.to_string();
    w.store.upsert_note(elsewhere).await?;
    let cannot_read = "Reading who approves public notes takes a role that can read them.";

    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    let incident_reader = w.sign_in(LIMITED, &["ReadProjectIncident"])?;
    for base in ["/incident-public-note", "/incident-episode-public-note"] {
        let (status, body) = w
            .post(
                &format!("{base}/approval/policy"),
                &incident_viewer,
                json!({}),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({ "projectId": PROJ, "isEnabled": false, "steps": [] })
        );
        let answer = w
            .post(
                &format!("{base}/approval/policy"),
                &incident_reader,
                json!({}),
            )
            .await?;
        assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, cannot_read);
    }
    let answer = w
        .post(
            "/scheduled-maintenance-public-note/approval/policy",
            &incident_viewer,
            json!({}),
        )
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, cannot_read);
    let maintenance_viewer = w.sign_in(MEMBER, &["ScheduledMaintenanceViewer"])?;
    let answer = w
        .post(
            "/scheduled-maintenance-public-note/approval/policy",
            &maintenance_viewer,
            json!({}),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK);

    let asked = json!({ "noteIds": [NOTE_1, NOTE_2, NOTE_3] });
    let answer = w
        .post(
            "/incident-public-note/approval/notes",
            &incident_reader,
            asked.clone(),
        )
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &refusal("read", "incident public notes", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Status Page Note"));
    let answer = w
        .post(
            "/incident-public-note/approval/notes",
            &incident_reader,
            json!({ "noteIds": [] }),
        )
        .await?;
    assert_eq!(answer, (StatusCode::OK, json!({ "notes": [] })));
    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    let (status, body) = w
        .post(
            "/incident-public-note/approval/notes",
            &incident_viewer,
            asked.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "notes": [{ "noteId": NOTE_1, "status": null, "currentStepOrder": null, "isPublished": true, "hasPendingEdit": false, "canCallerDecide": false }] })
    );
    let (_, body) = w
        .post("/incident-public-note/approval/notes", &w.owner()?, asked)
        .await?;
    assert_eq!(ids_of_notes(&body), vec![NOTE_1, NOTE_2]);
    Ok(())
}

fn ids_of_notes(body: &Value) -> Vec<String> {
    body["notes"]
        .as_array()
        .map(|notes| {
            notes
                .iter()
                .filter_map(|n| n["noteId"].as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

// ============================================================================
// AI drafts: who may ask, in Node's order
// ============================================================================

/// The AI draft routes (`IncidentAPI`, `IncidentEpisodeAPI`, `AlertAPI`) run
/// `requireUserAuthentication` and `refuseWhileOff` before reading the ID, and read the
/// record with the caller's props (`findOneById`): a caller who may write the draft's note but
/// not read the record is refused as the database layer refuses the read.
async fn ai_drafts_read_the_record_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    let anonymous = Caller::anonymous();
    for uri in [
        "/incident/generate-postmortem-from-ai/not-an-id",
        "/incident/generate-note-from-ai/not-an-id",
        "/incident-episode/generate-postmortem-from-ai/not-an-id",
        "/alert/generate-note-from-ai/not-an-id",
    ] {
        assert_eq!(
            w.post(uri, &anonymous, json!({})).await?.0,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }

    let read_alerts = refusal("read", "alerts", "Project Owner, Project Admin, Project Member, Viewer, Alert Admin, Alert Member, Alert Viewer, Read Alert");
    let read_episodes = refusal("read", "incident episodes", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Episode");
    for (permission, uri, expected) in [
        (
            "EditProjectIncident",
            format!("/incident/generate-postmortem-from-ai/{INC_1}"),
            READ_INCIDENTS_REFUSAL.to_string(),
        ),
        (
            "CreateIncidentPublicNote",
            format!("/incident/generate-note-from-ai/{INC_1}"),
            READ_INCIDENTS_REFUSAL.to_string(),
        ),
        (
            "EditIncidentEpisode",
            format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
            read_episodes,
        ),
        (
            "CreateAlertInternalNote",
            format!("/alert/generate-note-from-ai/{ALERT_1}"),
            read_alerts,
        ),
    ] {
        let writer = w.sign_in(LIMITED, &[permission])?;
        assert_refused(
            &w.post(&uri, &writer, json!({})).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            &expected,
        );
    }

    // While Incidents is off, an ID is not even read.
    w.state
        .server_disabled_products
        .write()
        .insert("Incidents".to_string());
    let (status, body) = w
        .post(
            "/incident/generate-postmortem-from-ai/not-an-id",
            &w.owner()?,
            json!({}),
        )
        .await?;
    assert!(status.is_client_error());
    assert_ne!(body["message"], "Invalid Incident ID");
    Ok(())
}

/// Who may ask for each draft (Node's lists, refused with `BadDataException`), and a record
/// that is missing, another project's or private to others is "not found".
async fn ai_drafts_answer_who_may_ask_and_what_is_missing() -> TestResult {
    let w = World::new().await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    let mut secret_alert = alert(ALERT_1);
    secret_alert.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_alert(secret_alert).await?;
    let viewer = w.sign_in(LIMITED, &["IncidentViewer", "AlertViewer"])?;
    for (uri, message) in [
        (format!("/incident/generate-postmortem-from-ai/{INC_2}"), "You do not have permission to generate postmortem for this incident. You need to have one of these permissions: Project Owner, Project Admin, Edit Project Incident."),
        (format!("/incident/generate-note-from-ai/{INC_2}"), "You do not have permission to generate notes for this incident."),
        (format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"), "You do not have permission to generate postmortem for this episode. You need to have one of these permissions: Project Owner, Project Admin, Edit Incident Episode."),
        (format!("/alert/generate-note-from-ai/{ALERT_1}"), "You do not have permission to generate notes for this alert."),
    ] {
        assert_refused(&w.post(&uri, &viewer, json!({})).await?, StatusCode::BAD_REQUEST, message);
    }

    let writer = w.sign_in(
        MEMBER,
        &[
            "ProjectMember",
            "EditProjectIncident",
            "EditIncidentEpisode",
            "EditAlert",
        ],
    )?;
    let missing = "d9999999-9999-4999-8999-999999999999";
    for (uri, message) in [
        (
            format!("/incident/generate-postmortem-from-ai/{missing}"),
            "Incident not found",
        ),
        (
            format!("/incident/generate-postmortem-from-ai/{INC_2}"),
            "Incident not found",
        ),
        (
            format!("/incident/generate-note-from-ai/{missing}"),
            "Incident not found",
        ),
        (
            format!("/incident/generate-note-from-ai/{INC_2}"),
            "Incident not found",
        ),
        (
            format!("/incident-episode/generate-postmortem-from-ai/{missing}"),
            "Episode not found",
        ),
        (
            format!("/alert/generate-note-from-ai/{missing}"),
            "Alert not found",
        ),
        (
            format!("/alert/generate-note-from-ai/{ALERT_1}"),
            "Alert not found",
        ),
    ] {
        assert_refused(
            &w.post(&uri, &writer, json!({})).await?,
            StatusCode::NOT_FOUND,
            message,
        );
    }
    Ok(())
}

// ============================================================================
// `POST /incident/subscriber-audience`: the request
// ============================================================================

/// `IncidentAPI.parseObjectID`: an ID is a string or a serialized `ObjectID`
/// (`{"_type": "ObjectID", "value": ...}`); an object that is not one holds no ID.
async fn subscriber_audience_reads_ids_as_node_does() -> TestResult {
    let w = World::new().await?;
    w.put_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
        .await?;
    w.store
        .upsert_monitor(monitor(MON_1, PROJ, &[SP_1]))
        .await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let owner = w.owner()?;
    let uri = "/incident/subscriber-audience";

    let answer = w
        .post(uri, &owner, json!({ "incidentId": { "value": INC_1 } }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "incidentId must be a valid ID.",
    );
    let answer = w
        .post(uri, &owner, json!({ "monitorIds": [{ "value": MON_1 }] }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "monitorIds must be a valid ID.",
    );
    let answer = w
        .post(
            uri,
            &owner,
            json!({ "statusPageIds": [{ "_type": "Name", "value": SP_1 }] }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "statusPageIds must be a valid ID.",
    );

    let (status, _) = w
        .post(
            uri,
            &owner,
            json!({ "incidentId": { "_type": "ObjectID", "value": INC_1 } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "monitorIds": [{ "_type": "ObjectID", "value": MON_1 }] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "hasMonitors": true,
            "isScoped": false,
            "isHiddenFromStatusPages": false,
            "statusPages": [{
                "statusPageId": SP_1,
                "name": "Acme Status",
                "subscriberCounts": { "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 }
            }],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [],
            "selectedStatusPagesNotListingMonitors": []
        })
    );
    Ok(())
}

/// `IncidentAPI.parseSubscriberAudienceRequest`: an incident, or a draft's monitors and
/// status pages, never both and never neither; lists of at most 1000 IDs. A scoped incident
/// reaches only pages that both list its monitors and are in its scope; a Retry of its 'created'
/// notification excludes pages told on creation (only for a real `true`) with reason
/// `AlreadyNotified`; a page with notifications off is excluded with `NotificationsOff`; and a
/// picked page listing none of its monitors is named in `selectedStatusPagesNotListingMonitors`.
async fn subscriber_audience_counts_who_the_pages_tell() -> TestResult {
    let w = World::new().await?;
    let mut sp1 = status_page(SP_1, PROJ, (3, 2, 1));
    sp1.name = "Alpha Status".to_string();
    w.put_status_page(sp1).await?;
    let mut sp2 = status_page(SP_2, PROJ, (1, 0, 0));
    sp2.name = "Beta Unlinked".to_string();
    w.put_status_page(sp2).await?;
    let mut quiet = status_page(SP_3, PROJ, (4, 0, 0));
    quiet.name = "Gamma Quiet".to_string();
    quiet.enable_notifications = false;
    w.put_status_page(quiet).await?;
    w.store
        .upsert_monitor(monitor(MON_1, PROJ, &[SP_1, SP_3]))
        .await?;
    let mut inc = incident(INC_1);
    inc.status_page_ids = vec![SP_1.to_string(), SP_2.to_string(), SP_3.to_string()];
    inc.monitor_ids = vec![MON_1.to_string(), MON_2.to_string()];
    inc.status_pages_notified_on_creation = vec![SP_1.to_string()];
    w.store.upsert_incident(inc).await?;
    let owner = w.owner()?;
    let uri = "/incident/subscriber-audience";

    let answer = w
        .post(
            uri,
            &owner,
            json!({ "incidentId": INC_1, "statusPageIds": [] }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "Send either incidentId, or monitorIds and statusPageIds - not both.",
    );
    for body in [
        json!({}),
        json!({ "incidentId": null, "monitorIds": null, "statusPageIds": null }),
    ] {
        assert_refused(
            &w.post(uri, &owner, body).await?,
            StatusCode::BAD_REQUEST,
            "Send incidentId, or monitorIds and statusPageIds.",
        );
    }
    let too_many: Vec<String> = (0..1001)
        .map(|i| format!("81111111-1111-4111-8111-{i:012}"))
        .collect();
    for (body, message) in [
        (
            json!({ "monitorIds": "all" }),
            "monitorIds must be a list of IDs.",
        ),
        (
            json!({ "monitorIds": too_many }),
            "monitorIds can list at most 1000 IDs.",
        ),
        (
            json!({ "statusPageIds": [5] }),
            "statusPageIds must be a valid ID.",
        ),
    ] {
        assert_refused(
            &w.post(uri, &owner, body).await?,
            StatusCode::BAD_REQUEST,
            message,
        );
    }
    let answer = w
        .post(
            uri,
            &owner,
            json!({ "incidentId": "d9999999-9999-4999-8999-999999999999" }),
        )
        .await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found");

    let mut told = Vec::new();
    for exclude in [json!(false), json!("yes"), json!(true)] {
        let (status, body) = w
            .post(
                uri,
                &owner,
                json!({ "incidentId": INC_1, "excludeStatusPagesNotifiedOnCreation": exclude }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        told.push(body);
    }
    let before_retry = json!({
        "hasMonitors": true,
        "isScoped": true,
        "isHiddenFromStatusPages": false,
        "statusPages": [{
            "statusPageId": SP_1,
            "name": "Alpha Status",
            "subscriberCounts": { "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 }
        }],
        "hiddenStatusPageCount": 0,
        "excludedStatusPages": [{
            "statusPageId": SP_3,
            "name": "Gamma Quiet",
            "reason": "NotificationsOff"
        }],
        "selectedStatusPagesNotListingMonitors": [{
            "statusPageId": SP_2,
            "name": "Beta Unlinked"
        }]
    });
    let on_retry = json!({
        "hasMonitors": true,
        "isScoped": true,
        "isHiddenFromStatusPages": false,
        "statusPages": [],
        "hiddenStatusPageCount": 0,
        "excludedStatusPages": [
            {
                "statusPageId": SP_1,
                "name": "Alpha Status",
                "reason": "AlreadyNotified"
            },
            {
                "statusPageId": SP_3,
                "name": "Gamma Quiet",
                "reason": "NotificationsOff"
            }
        ],
        "selectedStatusPagesNotListingMonitors": [{
            "statusPageId": SP_2,
            "name": "Beta Unlinked"
        }]
    });
    assert_eq!(told, vec![before_retry.clone(), before_retry, on_retry]);

    // Draft with monitorIds and no statusPageIds (unscoped): reaches SP_1 (notified) and SP_3 (NotificationsOff).
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "monitorIds": [MON_1], "statusPageIds": null }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "hasMonitors": true,
            "isScoped": false,
            "isHiddenFromStatusPages": false,
            "statusPages": [{
                "statusPageId": SP_1,
                "name": "Alpha Status",
                "subscriberCounts": { "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 }
            }],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [{
                "statusPageId": SP_3,
                "name": "Gamma Quiet",
                "reason": "NotificationsOff"
            }],
            "selectedStatusPagesNotListingMonitors": []
        })
    );

    // A standalone notice reaches picked pages, exposing only readable names and counts.
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "monitorIds": [], "statusPageIds": [SP_2, SP_1] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "hasMonitors": false,
            "isScoped": true,
            "isHiddenFromStatusPages": false,
            "statusPages": [
                {
                    "statusPageId": SP_1, "name": "Alpha Status",
                    "subscriberCounts": { "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 }
                },
                {
                    "statusPageId": SP_2, "name": "Beta Unlinked",
                    "subscriberCounts": { "email": 1, "sms": 0, "slack": 0, "microsoftTeams": 0, "webhook": 0 }
                }
            ],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [],
            "selectedStatusPagesNotListingMonitors": []
        })
    );
    Ok(())
}

/// Where an event's public notes show: the status pages it is on, when it is shown on status
/// pages at all, and the subscribers of those that send notifications.
async fn public_note_reach_counts_the_events_pages() -> TestResult {
    let w = World::new().await?;
    w.put_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
        .await?;
    w.put_status_page(status_page(SP_2, PROJ, (7, 7, 7)))
        .await?;
    let mut quiet = status_page(SP_3, PROJ, (4, 0, 0));
    quiet.enable_notifications = false;
    w.put_status_page(quiet).await?;
    let pages = vec![SP_1.to_string(), SP_3.to_string()];
    let mut shown = incident(INC_1);
    shown.status_page_ids = pages.clone();
    w.store.upsert_incident(shown).await?;
    let mut hidden = incident(INC_2);
    hidden.status_page_ids = pages.clone();
    hidden.is_visible_on_status_page = false;
    w.store.upsert_incident(hidden).await?;
    let mut shown_episode = episode(EP_1, EpisodeKind::Incident);
    shown_episode.status_page_ids = pages.clone();
    shown_episode.is_visible_on_status_page = true;
    w.store.upsert_episode(shown_episode).await?;
    let mut hidden_episode = episode(EP_2, EpisodeKind::Incident);
    hidden_episode.status_page_ids = pages;
    hidden_episode.is_visible_on_status_page = false;
    w.store.upsert_episode(hidden_episode).await?;
    w.hold(EP_1, INC_1).await?;
    w.hold(EP_2, INC_2).await?;
    let owner = w.owner()?;

    let reach = |visible: bool, count: usize, notified: usize| {
        (
            StatusCode::OK,
            json!({ "isVisibleOnStatusPage": visible, "statusPageCount": count, "notifiedSubscriberCount": notified }),
        )
    };
    for (uri, shown_id, hidden_id) in [
        ("/incident/public-note-reach", INC_1, INC_2),
        ("/incident-episode/public-note-reach", EP_1, EP_2),
    ] {
        assert_eq!(
            w.post(uri, &owner, json!({ "eventId": shown_id })).await?,
            reach(true, 2, 6),
            "{uri}"
        );
        assert_eq!(
            w.post(uri, &owner, json!({ "eventId": hidden_id })).await?,
            reach(false, 0, 0),
            "{uri}"
        );
    }
    Ok(())
}

/// `ActiveIncidentsQuery.narrowToActive`: an incident is active in one of the states its
/// project counts as not resolved (`ResolvedStateUtil.getUnresolvedStateIds`) - not in the
/// resolved state or one after it, and not in a state that is none of the project's.
async fn active_incidents_are_those_in_a_state_not_resolved() -> TestResult {
    let w = World::new().await?;
    let created = incident_states(&w, PROJ).await?;
    let state = |n: u32| created.replacen("5111", &format!("511{n}"), 1);
    for (id, state_id) in [
        ("d1111111-1111-4111-8111-111111111111", state(1)),
        ("d2222222-2222-4222-8222-222222222222", state(2)),
        ("d3333333-3333-4333-8333-333333333333", state(3)),
        ("d4444444-4444-4444-8444-444444444444", state(4)),
        (
            "d5555555-5555-4555-8555-555555555555",
            "59999999-0000-4000-8000-000000000000".to_string(),
        ),
    ] {
        let mut inc = incident(id);
        inc.current_incident_state_id = state_id;
        w.store.upsert_incident(inc).await?;
    }
    let mut elsewhere = incident("d7777777-7777-4777-8777-777777777777");
    elsewhere.project_id = OTHER_PROJ.to_string();
    w.store.upsert_incident(elsewhere).await?;
    w.sign_in_to(OWNER, OTHER_PROJ, allow(OWNER_PERMS), &[])?;
    let owner = w.owner()?;

    let (status, body) = w.post("/incident/active/count", &owner, json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "count": 2 })));
    // A project with no states has no incident in a state that is not resolved.
    let (status, body) = w
        .post(
            "/incident/active/count",
            &owner.clone().multi_tenant(),
            json!({}),
        )
        .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "count": 2 })));
    Ok(())
}

/// `BaseAPI.getList`'s page: `skip` and `limit` from the query string, else from the body,
/// read as `parseInt` reads them (no number, or 0: skip 0 and limit 10); a negative one is
/// refused as `PositiveNumber` refuses it, and a limit over 10,000 as `getList` refuses it.
async fn active_incident_pages_are_read_as_node_reads_them() -> TestResult {
    let w = World::new().await?;
    let created = incident_states(&w, PROJ).await?;
    for n in 0..12 {
        let mut inc = incident(&format!("d0000000-0000-4000-8000-{n:012}"));
        inc.current_incident_state_id = created.clone();
        inc.created_at = t0() + chrono::Duration::minutes(n);
        w.store.upsert_incident(inc).await?;
    }
    let owner = w.owner()?;
    let page = |body: &Value| {
        (
            body["skip"].clone(),
            body["limit"].clone(),
            body["count"].clone(),
            body["data"].as_array().map_or(0, Vec::len),
        )
    };

    for (uri, body, expected) in [
        (
            "/incident/active/get-list",
            json!({}),
            (json!(0), json!(10), json!(12), 10),
        ),
        (
            "/incident/active/get-list?skip=10&limit=5",
            json!({ "skip": 1, "limit": 1 }),
            (json!(10), json!(5), json!(12), 2),
        ),
        (
            "/incident/active/get-list",
            json!({ "skip": "3 rows", "limit": 4.9 }),
            (json!(3), json!(4), json!(12), 4),
        ),
        (
            "/incident/active/get-list?skip=&limit=0",
            json!({ "skip": "2" }),
            (json!(2), json!(10), json!(12), 10),
        ),
        (
            "/incident/active/get-list?limit=10000",
            json!({ "skip": true, "limit": [3] }),
            (json!(0), json!(10000), json!(12), 12),
        ),
    ] {
        let (status, answer) = w.post(uri, &owner, body).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(page(&answer), expected, "{uri}");
    }
    let (_, answer) = w
        .post("/incident/active/get-list?limit=1", &owner, json!({}))
        .await?;
    assert_eq!(
        answer["data"][0]["_id"],
        "d0000000-0000-4000-8000-000000000011"
    );

    for (uri, body, message) in [
        (
            "/incident/active/get-list?skip=-1",
            json!({}),
            "positiveNumber cannot be less than 0",
        ),
        (
            "/incident/active/get-list",
            json!({ "limit": " -5" }),
            "positiveNumber cannot be less than 0",
        ),
        (
            "/incident/active/get-list?limit=10001",
            json!({}),
            "Limit should be less than 10000",
        ),
    ] {
        assert_refused(
            &w.post(uri, &owner, body).await?,
            StatusCode::BAD_REQUEST,
            message,
        );
    }
    let answer = w
        .post(
            "/incident/active/get-list?skip=-1",
            &Caller::anonymous(),
            json!({}),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Across projects, `TenantPermission` goes through every project the caller belongs to
/// (`userGlobalAccessPermission.projectIds`) and reads each where that project's own
/// permissions let the caller read incidents, whichever role gives them that.
async fn active_incidents_across_projects_read_each_project_the_caller_belongs_to() -> TestResult {
    let w = World::new().await?;
    let mut open = incident(INC_1);
    open.current_incident_state_id = incident_states(&w, PROJ).await?;
    w.store.upsert_incident(open).await?;
    let across = w
        .sign_in_to(LIMITED, PROJ, allow(&["IncidentViewer"]), &[])?
        .multi_tenant();

    let (status, body) = w.post("/incident/active/count", &across, json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "count": 1 })));
    let (status, body) = w
        .post("/incident/active/get-list", &across, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids_of(&body["data"]), vec![INC_1.to_string()]);
    Ok(())
}

/// `TenantPermission` refuses a read across projects, or one naming no project, that reaches
/// no project: with the refusal of the last project it left out, or "Does not have permission
/// to read Incident" for a caller in no project. The master admin is never refused.
async fn active_incidents_refuse_a_read_that_reaches_no_project() -> TestResult {
    let w = World::new().await?;
    let alert_viewer = w.sign_in_to(LIMITED, PROJ, allow(&["AlertViewer"]), &[])?;
    let jwt = w.auth.sign_user_jwt(&UserSessionClaims {
        user_id: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee".to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let in_no_project = Caller::anonymous()
        .with("authorization", &format!("Bearer {jwt}"))
        .multi_tenant();

    for uri in ["/incident/active/get-list", "/incident/active/count"] {
        let across = w
            .post(uri, &alert_viewer.clone().multi_tenant(), json!({}))
            .await?;
        assert_refused(
            &across,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_INCIDENTS_REFUSAL,
        );
        let naming_none = w
            .post(
                uri,
                &alert_viewer.clone().without(HEADER_PROJECT_ID),
                json!({}),
            )
            .await?;
        assert_refused(
            &naming_none,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_INCIDENTS_REFUSAL,
        );
        assert_refused(
            &w.post(uri, &in_no_project, json!({})).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Does not have permission to read Incident",
        );
        let (status, body) = w
            .post(uri, &w.master_admin()?.multi_tenant(), json!({}))
            .await?;
        assert_eq!(
            (status, &body["count"]),
            (StatusCode::OK, &json!(0)),
            "{uri}"
        );
    }
    Ok(())
}

// ============================================================================
// `GET /who-is-told/monitor/:monitorId`, `GET /who-is-told/monitor-group/:monitorGroupId`
// ============================================================================

/// An on-call policy of `project_id` with `levels` escalation rules.
async fn policy(w: &World, id: &str, project_id: &str, levels: usize) -> TestResult {
    w.oncall
        .upsert_policy(OnCallPolicyRecord {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: format!("Policy {}", &id[..2]),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    for level in 0..levels {
        w.oncall
            .upsert_escalation_rule(EscalationRuleRecord {
                id: format!("{}{level}", &id[..35]),
                project_id: project_id.to_string(),
                on_call_duty_policy_id: id.to_string(),
                name: format!("Level {level}"),
                order: i32::try_from(level)?,
                escalate_after_in_minutes: 10,
                user_ids: vec![OWNER.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
    }
    Ok(())
}

const POLICY_1: &str = "61111111-1111-4111-8111-111111111111";
const POLICY_2: &str = "62222222-2222-4222-8222-222222222222";
const POLICY_3: &str = "63333333-3333-4333-8333-333333333333";
const GROUP_1: &str = "64444444-4444-4444-8444-444444444444";

/// `WhoIsToldService.getForMonitor` reads the monitor with the caller's props: a caller who
/// may not read monitors is refused, and one of no monitor of the project is told so as bad
/// data. Only the project's own policies are read.
async fn who_is_told_reads_the_monitor_as_the_caller() -> TestResult {
    let w = World::new().await?;
    policy(&w, POLICY_1, PROJ, 2).await?;
    policy(&w, POLICY_2, OTHER_PROJ, 1).await?;
    let mut watched = monitor(MON_1, PROJ, &[SP_1]);
    watched.on_call_policy_ids = vec![
        POLICY_1.to_string(),
        POLICY_2.to_string(),
        POLICY_3.to_string(),
    ];
    w.store.upsert_monitor(watched).await?;
    w.store
        .upsert_monitor(monitor(MON_2, OTHER_PROJ, &[]))
        .await?;
    let uri = format!("/who-is-told/monitor/{MON_1}");

    let incident_viewer = w.sign_in(LIMITED, &["ProjectUser", "IncidentViewer"])?;
    assert_refused(
        &w.get(&uri, &incident_viewer).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("read", "monitors", "Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor"),
    );
    let monitor_viewer = w.sign_in(MEMBER, &["ProjectUser", "MonitorViewer"])?;
    for missing in [
        format!("/who-is-told/monitor/{MON_2}"),
        format!("/who-is-told/monitor/{INC_1}"),
    ] {
        assert_refused(
            &w.get(&missing, &monitor_viewer).await?,
            StatusCode::BAD_REQUEST,
            "Monitor not found.",
        );
    }
    assert_refused(
        &w.get("/who-is-told/monitor/not-an-id", &monitor_viewer)
            .await?,
        StatusCode::BAD_REQUEST,
        "Name the monitor by its ID.",
    );

    for (query, refreshed) in [
        ("", false),
        ("?refresh=TRUE", true),
        ("?refresh=1", true),
        ("?refresh=no", false),
    ] {
        let (status, body) = w.get(&format!("{uri}{query}"), &monitor_viewer).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["monitorId"], MON_1);
        assert_eq!(body["monitorName"], "Checkout API");
        assert_eq!(body["refreshed"], refreshed);
        assert_eq!(
            body["policies"],
            json!([{ "policyId": POLICY_1, "policyName": "Policy 61", "levelCount": 2 }])
        );
        assert_eq!(body["statusPageIds"], json!([SP_1]));
        // Full Dashboard WhoIsToldResult contract (`isWhoIsToldResult`):
        assert!(body["criteria"].is_array());
        assert!(body["breaks"].is_array());
        assert!(body["channels"].is_object());
        assert!(body["checkedAt"].is_string());
    }
    Ok(())
}

/// OneUptime AI's `who_is_told` (Node's `WhoIsToldTool`): the monitor a call names - by its id,
/// its name (case aside) or the address a website monitor is named after - and its whole chain
/// as the monitor's page tells it, in the card's words; a monitor that is none of the project's
/// is said to be none.
#[tokio::test]
async fn oneuptime_ai_is_told_who_a_monitor_tells_as_its_page_says_it() -> TestResult {
    const SITE: &str = "83333333-3333-4333-8333-333333333333";
    let w = World::new().await?;
    policy(&w, POLICY_1, PROJ, 2).await?;
    let mut watched = monitor(MON_1, PROJ, &[SP_1]);
    watched.on_call_policy_ids = vec![POLICY_1.to_string()];
    w.store.upsert_monitor(watched).await?;
    let mut site = monitor(SITE, PROJ, &[]);
    site.name = "example.com".to_string();
    w.store.upsert_monitor(site).await?;
    w.store
        .upsert_monitor(monitor(MON_2, OTHER_PROJ, &[]))
        .await?;

    let reader: Arc<dyn IncidentsToolReader> =
        Arc::new(IncidentsAiToolReader::new(Arc::clone(&w.state)));
    let project = uuid::Uuid::parse_str(PROJ)?;
    let props = props_of_oneuptime(project);
    let ask = |monitor: &str| {
        let reader = Arc::clone(&reader);
        let props = props.clone();
        let arguments = json!({ "monitor": monitor });
        async move {
            run(Some(reader), project, &props, "who_is_told", &arguments)
                .await
                .ok_or("who_is_told is not one of the reads")?
                .map_err(|error| -> Box<dyn Error> { error.into() })
        }
    };

    // The page's own answer, in the card's words.
    let (status, page) = w
        .get(&format!("/who-is-told/monitor/{MON_1}"), &w.owner()?)
        .await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    let wanted = describe_for_model(&page);
    assert!(
        wanted.starts_with("Who is told when monitor \"Checkout API\" goes down (checked "),
        "{wanted}"
    );
    let criteria = page["criteria"].as_array().map_or(0, Vec::len);
    for named in [
        MON_1,
        &MON_1.to_uppercase(),
        "checkout api",
        "  Checkout API  ",
    ] {
        let outcome = ask(named).await?;
        assert_eq!(outcome.text, wanted, "{named}");
        assert_eq!(outcome.row_count, Some(criteria));
    }
    // A website monitor, by the address it is named after.
    let outcome = ask("https://example.com").await?;
    assert!(
        outcome
            .text
            .starts_with("Who is told when monitor \"example.com\" goes down"),
        "{}",
        outcome.text
    );

    // What is none of the project's monitors is said to be none.
    for named in ["Nope", MON_2, ""] {
        let refused = ask(named).await.err().map(|error| error.to_string());
        assert_eq!(
            refused,
            Some(format!(
                "No monitor named \"{named}\" in this project. Find it with query_monitors and pass its name or id."
            ))
        );
    }
    Ok(())
}

/// `WhoIsToldService.getForMonitorGroup` reads the group with the caller's props, and lists
/// only the group's monitors the caller may read.
async fn who_is_told_for_a_group_lists_the_monitors_the_caller_may_read() -> TestResult {
    let w = World::new().await?;
    let mut grouped = monitor(MON_1, PROJ, &[SP_1]);
    grouped.monitor_group_ids = vec![GROUP_1.to_uppercase()];
    grouped.on_call_policy_ids = vec![POLICY_1.to_string()];
    w.store.upsert_monitor(grouped).await?;
    w.store.upsert_monitor(monitor(MON_2, PROJ, &[])).await?;
    let uri = format!("/who-is-told/monitor-group/{GROUP_1}");

    let incident_viewer = w.sign_in(LIMITED, &["ProjectUser", "IncidentViewer"])?;
    assert_refused(
        &w.get(&uri, &incident_viewer).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("read", "monitor groups", "Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor Group"),
    );
    assert_refused(
        &w.get("/who-is-told/monitor-group/42", &incident_viewer)
            .await?,
        StatusCode::BAD_REQUEST,
        "Name the monitor group by its ID.",
    );

    let group_reader = w.sign_in(MEMBER, &["ProjectUser", "ReadMonitorGroup"])?;
    let (status, body) = w.get(&uri, &group_reader).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["monitorGroupId"], GROUP_1);
    assert_eq!(body["monitorCount"], 0);
    assert_eq!(body["monitors"], json!([]));
    assert!(body["checkedAt"].is_string());

    let (status, body) = w.get(&format!("{uri}?refresh=true"), &w.owner()?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["monitorGroupId"], GROUP_1);
    assert_eq!(body["monitorCount"], 1);
    assert_eq!(body["readableMonitorCount"], 1);
    assert!(body["checkedAt"].is_string());
    assert_eq!(body["monitors"][0]["monitorId"], MON_1);
    assert_eq!(body["monitors"][0]["monitorName"], "Checkout API");
    assert_eq!(body["monitors"][0]["onCallPolicyIds"], json!([POLICY_1]));
    assert_eq!(body["monitors"][0]["statusPageIds"], json!([SP_1]));
    assert!(body["monitors"][0]["breaks"].is_array());
    Ok(())
}

/// `readDraftFromBody` and `WhoIsToldService.getDraftMonitor`: a type that is one of
/// `MonitorType`'s, a saved monitor named by its ID and read with the caller's props, and for a
/// monitor not saved yet, what creating one takes.
async fn who_is_told_drafts_take_what_reading_or_creating_the_monitor_takes() -> TestResult {
    let w = World::new().await?;
    policy(&w, POLICY_1, PROJ, 1).await?;
    policy(&w, POLICY_2, OTHER_PROJ, 1).await?;
    w.store.upsert_monitor(monitor(MON_1, PROJ, &[])).await?;
    w.store
        .upsert_monitor(monitor(MON_2, OTHER_PROJ, &[]))
        .await?;
    let owner = w.owner()?;
    let draft = |pairs: &[(&str, Value)]| {
        let mut body = json!({
            "monitorType": "API",
            "name": "Checkout",
            "monitorSteps": { "onCallPolicyIds": [POLICY_1, POLICY_2, POLICY_3] },
        });
        for (key, value) in pairs {
            body[*key] = value.clone();
        }
        body
    };
    let assert_draft_ok = |(status, body): (StatusCode, Value)| {
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["monitorType"], "API");
        assert_eq!(body["name"], "Checkout");
        assert_eq!(
            body["policies"],
            json!([{ "policyId": POLICY_1, "policyName": "Policy 61", "levelCount": 1 }])
        );
        assert!(body["criteria"].is_array());
        assert!(body["breaks"].is_array());
        assert!(body["channels"].is_object());
        assert!(body["checkedAt"].is_string());
    };

    for monitor_type in [json!("api"), json!(""), json!(7), Value::Null] {
        let answer = w
            .post(
                "/who-is-told/draft",
                &owner,
                draft(&[("monitorType", monitor_type)]),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Send the monitor's type as monitorType.",
        );
    }
    for monitor_id in [
        json!("42"),
        json!(7),
        json!(format!(" {MON_1}")),
        json!(MON_1.replace('-', "")),
    ] {
        let answer = w
            .post(
                "/who-is-told/draft",
                &owner,
                draft(&[("monitorId", monitor_id)]),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Send monitorId as the monitor's ID, or leave it out for a monitor not saved yet.",
        );
    }
    for steps in [Value::Null, json!([POLICY_1])] {
        let answer = w
            .post(
                "/who-is-told/draft",
                &owner,
                draft(&[("monitorSteps", steps)]),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Send the monitor's steps as monitorSteps.",
        );
    }

    // A saved monitor: read as the caller reads it.
    let monitor_viewer = w.sign_in(MEMBER, &["ProjectUser", "MonitorViewer"])?;
    let saved = draft(&[("monitorId", json!(MON_1.to_uppercase()))]);
    assert_draft_ok(
        w.post("/who-is-told/draft", &monitor_viewer, saved.clone())
            .await?,
    );
    let incident_viewer = w.sign_in(LIMITED, &["ProjectUser", "IncidentViewer"])?;
    assert_refused(
        &w.post("/who-is-told/draft", &incident_viewer, saved).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("read", "monitors", "Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor"),
    );
    let elsewhere = draft(&[("monitorId", json!(MON_2))]);
    assert_refused(
        &w.post("/who-is-told/draft", &monitor_viewer, elsewhere)
            .await?,
        StatusCode::BAD_REQUEST,
        "Monitor not found.",
    );

    // A monitor not saved yet: what creating it takes.
    for unsaved in [
        draft(&[]),
        draft(&[("monitorId", Value::Null)]),
        draft(&[("monitorId", json!(""))]),
    ] {
        assert_draft_ok(w.post("/who-is-told/draft", &owner, unsaved).await?);
    }
    assert_refused(
        &w.post("/who-is-told/draft", &monitor_viewer, draft(&[])).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("create", "monitors", "Project Owner, Project Admin, Project Member, Monitor Admin, Monitor Member, Create Monitor"),
    );
    let read_only_key = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    let answer = w
        .post("/who-is-told/draft", &read_only_key, draft(&[]))
        .await?;
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

/// `ServerProductRoutes.refuseWhileOff(Incidents)` comes before `getSignedInProps`: while
/// Incidents is off, a key is told so rather than that only a person may ask.
async fn action_item_routes_wait_while_incidents_is_off() -> TestResult {
    let w = World::new().await?;
    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    w.state
        .server_disabled_products
        .write()
        .insert("Incidents".to_string());
    for uri in [
        "/incident-postmortem-action-item/track-from-postmortem",
        "/incident-postmortem-action-item/start-code-task",
    ] {
        let (status, body) = w.post(uri, &key, json!({ "incidentId": INC_1 })).await?;
        assert!(
            status.is_client_error() && status != StatusCode::UNPROCESSABLE_ENTITY,
            "{uri}: {status} {body}"
        );
        assert_ne!(body["message"], SIGNED_IN_USER_REQUIRED);
    }
    Ok(())
}

/// `IncidentPostmortemActionItemAPI.readId`: each ID is text that is an ID with nothing around
/// it, or the route says which one it needs; the kind is `PullRequest` or `Test`.
async fn action_item_routes_read_ids_as_node_does() -> TestResult {
    let w = World::new().await?;
    let owner = w.owner()?;
    let track = "/incident-postmortem-action-item/track-from-postmortem";
    let start = "/incident-postmortem-action-item/start-code-task";
    let say = |what: &str| format!("Say which {what} you mean: its id is missing or is not an id.");
    let not_ids = [
        Value::Null,
        json!(7),
        json!("42"),
        json!(format!(" {INC_1} ")),
        json!(format!("{{{INC_1}}}")),
        json!(INC_1.replace('-', "")),
    ];
    for id in not_ids {
        let answer = w.post(track, &owner, json!({ "incidentId": id })).await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, &say("incident"));
        let answer = w
            .post(
                start,
                &owner,
                json!({ "kind": "Test", "actionItemId": id, "repositoryId": REPO_1 }),
            )
            .await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, &say("action item"));
        let answer = w
            .post(
                start,
                &owner,
                json!({ "kind": "Test", "actionItemId": ACTION_1, "repositoryId": id }),
            )
            .await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, &say("repository"));
    }
    for kind in [Value::Null, json!("pullrequest"), json!(1)] {
        let answer = w
            .post(
                start,
                &owner,
                json!({ "kind": kind, "actionItemId": ACTION_1, "repositoryId": REPO_1 }),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Say what OneUptime AI should write for the action item: PullRequest or Test.",
        );
    }
    Ok(())
}

/// `PublicNoteApprovalRoutes.readNoteIds`: a list of at most 100 IDs, each text that is an ID
/// with nothing around it; each note is asked about once.
async fn approval_summaries_read_note_ids_as_node_does() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_note(note(NOTE_1, NoteKind::IncidentPublicNote, INC_1))
        .await?;
    let owner = w.owner()?;
    let uri = "/incident-public-note/approval/notes";
    let not_a_list = "noteIds must be a list of note IDs.";

    for asked in [
        json!({}),
        json!({ "noteIds": NOTE_1 }),
        json!({ "noteIds": [NOTE_1, 7] }),
        json!({ "noteIds": [format!(" {NOTE_1}")] }),
        json!({ "noteIds": [NOTE_1.replace('-', "")] }),
        json!([NOTE_1]),
    ] {
        assert_refused(
            &w.post(uri, &owner, asked).await?,
            StatusCode::BAD_REQUEST,
            not_a_list,
        );
    }
    let too_many: Vec<String> = (0..101)
        .map(|n| format!("b0000000-0000-4000-8000-{n:012}"))
        .collect();
    assert_refused(
        &w.post(uri, &owner, json!({ "noteIds": too_many })).await?,
        StatusCode::BAD_REQUEST,
        "Ask about at most 100 notes at a time.",
    );
    let twice = json!({ "noteIds": [NOTE_1, NOTE_1.to_uppercase(), NOTE_1] });
    let (status, body) = w.post(uri, &owner, twice).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids_of_notes(&body), vec![NOTE_1.to_string()]);
    Ok(())
}

/// `IncidentVideoCallAPI.getCall` reads the call the path names with the caller's props: an ID
/// as `ObjectID.isValidUUID` reads one, a caller who may read calls (refused otherwise, even
/// one who may start them), and a call of the project whose incident the caller may see.
async fn video_calls_are_read_as_the_caller_reads_them() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store
        .upsert_video_call(suggesting_call(CALL_1, INC_1))
        .await?;
    let hidden = "c2222222-2222-4222-8222-222222222222";
    w.store
        .upsert_video_call(suggesting_call(hidden, INC_2))
        .await?;
    let elsewhere = "c3333333-3333-4333-8333-333333333333";
    let mut other = suggesting_call(elsewhere, INC_1);
    other.project_id = OTHER_PROJ.to_string();
    w.store.upsert_video_call(other).await?;
    let dismiss = json!({ "decision": "Dismissed" });
    let review = |call: &str| format!("/incident-video-call/{call}/root-cause-suggestion");

    let starter = w.sign_in(LIMITED, &["CreateIncidentVideoCall"])?;
    assert_refused(
        &w.post(&review(CALL_1), &starter, dismiss.clone()).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("read", "incident video calls", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Video Call"),
    );
    let member = w.sign_in(MEMBER, &["IncidentMember"])?;
    for id in [
        format!("%20{CALL_1}"),
        CALL_1.replace('-', ""),
        format!("%7B{CALL_1}%7D"),
    ] {
        assert_refused(
            &w.post(&review(&id), &member, dismiss.clone()).await?,
            StatusCode::BAD_REQUEST,
            "A valid video call ID is required.",
        );
    }
    for missing in [hidden, elsewhere, "c9999999-9999-4999-8999-999999999999"] {
        assert_refused(
            &w.post(&review(missing), &member, dismiss.clone()).await?,
            StatusCode::NOT_FOUND,
            "Video call not found.",
        );
    }
    let answer = w
        .post(&review(&CALL_1.to_uppercase()), &member, dismiss)
        .await?;
    assert_eq!(
        answer,
        (
            StatusCode::OK,
            json!({ "rootCauseSuggestionStatus": "Dismissed" })
        )
    );
    Ok(())
}

/// The related-record privacy filters (`applyIncidentRelatedRecordPrivacyFilter` and the
/// alert's and episode's) keep a part to those whose parent is a live record the caller may
/// see: a note or call whose parent is gone is not found, but by a caller who sees every
/// private record (a Project Owner or Admin).
async fn parts_of_a_record_that_is_gone_are_not_found() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_file(file(FILE_1, PROJ)).await?;
    let gone = "d9999999-9999-4999-8999-999999999999";
    let member = w.sign_in(MEMBER, &["IncidentMember", "AlertMember"])?;
    let owner = w.owner()?;

    for (base, kind) in [
        ("incident-public-note", NoteKind::IncidentPublicNote),
        ("incident-internal-note", NoteKind::IncidentInternalNote),
        (
            "incident-episode-public-note",
            NoteKind::IncidentEpisodePublicNote,
        ),
        ("alert-internal-note", NoteKind::AlertInternalNote),
    ] {
        let mut orphan = note(NOTE_1, kind, gone);
        orphan.attachment_ids = vec![FILE_1.to_string()];
        w.store.upsert_note(orphan).await?;
        let uri = format!("/{base}/attachment/{PROJ}/{NOTE_1}/{FILE_1}");
        let answer = w.get(&uri, &member).await?;
        assert_refused(&answer, StatusCode::NOT_FOUND, "Attachment not found");
        let (status, _, bytes) = w.send(Method::GET, &uri, &owner, None).await?;
        assert_eq!(
            (status, bytes.as_slice()),
            (StatusCode::OK, b"%PDF-1.7 timeline".as_slice()),
            "{base}"
        );
    }

    w.store
        .upsert_video_call(suggesting_call(CALL_1, gone))
        .await?;
    let uri = format!("/incident-video-call/{CALL_1}/root-cause-suggestion");
    assert_refused(
        &w.post(&uri, &member, json!({ "decision": "Dismissed" }))
            .await?,
        StatusCode::NOT_FOUND,
        "Video call not found.",
    );
    let answer = w
        .post(&uri, &owner, json!({ "decision": "Dismissed" }))
        .await?;
    assert_eq!(
        answer,
        (
            StatusCode::OK,
            json!({ "rootCauseSuggestionStatus": "Dismissed" })
        )
    );
    Ok(())
}

/// Accepting the root cause of a call whose incident is gone: `IncidentService.updateOneById`
/// writes nothing, and `getUnwrittenByIdError` finds no incident to name ("Incident not found.").
async fn accepting_a_root_cause_for_an_incident_that_is_gone_finds_no_incident() -> TestResult {
    let w = World::new().await?;
    w.store
        .upsert_video_call(suggesting_call(
            CALL_1,
            "d9999999-9999-4999-8999-999999999999",
        ))
        .await?;
    let answer = w
        .post(
            &format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
            &w.owner()?,
            json!({ "decision": "Accepted", "rootCause": "Pool" }),
        )
        .await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found.");
    let call = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(
        call.root_cause_suggestion_status,
        Some(RootCauseSuggestionStatus::Suggested)
    );
    Ok(())
}

/// The work on a call's transcript, past who may do it: a transcript must have text, one read
/// from the call's provider is summarized and kept as the provider's, a summary is read again
/// only from a transcript, and a review needs a decision and a root cause OneUptime AI
/// suggested; asking for the suggestion again clears who reviewed it.
async fn call_transcripts_and_reviews_follow_what_the_call_has() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store.upsert_video_call(video_call(CALL_1, INC_1)).await?;
    let member = w.sign_in(MEMBER, &["IncidentMember"])?;
    let call_uri = |tail: &str| format!("/incident-video-call/{CALL_1}/{tail}");

    for text in [json!("  \n "), json!(42), Value::Null] {
        assert_refused(
            &w.post(&call_uri("transcript"), &member, json!({ "text": text })).await?,
            StatusCode::BAD_REQUEST,
            "Add the transcript: upload the file your meeting tool saved (.vtt, .srt or .txt), or paste its text.",
        );
    }
    assert_refused(
        &w.post(&call_uri("call-summary"), &member, json!({}))
            .await?,
        StatusCode::BAD_REQUEST,
        "This call has no transcript to read. Add one first.",
    );
    for decision in [json!("accepted"), json!(1), Value::Null] {
        assert_refused(
            &w.post(
                &call_uri("root-cause-suggestion"),
                &member,
                json!({ "decision": decision }),
            )
            .await?,
            StatusCode::BAD_REQUEST,
            "Decision must be Accepted, Dismissed or Suggested.",
        );
    }
    assert_refused(
        &w.post(
            &call_uri("root-cause-suggestion"),
            &member,
            json!({ "decision": "Dismissed" }),
        )
        .await?,
        StatusCode::BAD_REQUEST,
        "OneUptime AI did not suggest a root cause from this call.",
    );

    w.transcripts.set_response(
        CALL_1.to_uppercase(),
        ProviderTranscriptResult::Found {
            text: "Alice: the database pool ran out\nBob: raising it".to_string(),
            format: "vtt".to_string(),
        },
    );
    let (status, body) = w
        .post(&call_uri("transcript/from-provider"), &member, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "added": true,
            "transcriptSource": "Provider",
            "transcriptInfo": { "format": "vtt", "lineCount": 2 },
            "callSummaryStatus": "Ready",
        })
    );
    let call = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(call.transcript_source.as_deref(), Some("Provider"));
    assert_eq!(
        call.suggested_root_cause.as_deref(),
        Some("Identified from call: Alice: the database pool ran out")
    );
    assert_eq!(
        call.root_cause_suggestion_status,
        Some(RootCauseSuggestionStatus::Suggested)
    );

    let (status, body) = w
        .post(
            &call_uri("root-cause-suggestion"),
            &member,
            json!({ "decision": "Dismissed" }),
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({ "rootCauseSuggestionStatus": "Dismissed" })
        )
    );
    let dismissed = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(
        dismissed
            .root_cause_suggestion_reviewed_by_user_id
            .as_deref(),
        Some(MEMBER)
    );
    let (status, body) = w
        .post(
            &call_uri("root-cause-suggestion"),
            &member,
            json!({ "decision": "Suggested" }),
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({ "rootCauseSuggestionStatus": "Suggested" })
        )
    );
    let suggested = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(
        suggested.root_cause_suggestion_status,
        Some(RootCauseSuggestionStatus::Suggested)
    );
    assert_eq!(suggested.root_cause_suggestion_reviewed_by_user_id, None);
    assert_eq!(suggested.root_cause_suggestion_reviewed_at, None);
    Ok(())
}

/// A told person or channel, sent at `t0`.
fn told(id: &str, record: (&str, &str), restricted: bool) -> WhoWasToldEntry {
    WhoWasToldEntry {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        record_kind: record.0.to_string(),
        record_id: record.1.to_string(),
        channel: "Email".to_string(),
        recipient_label: "ops@example.com".to_string(),
        status: "Sent".to_string(),
        sent_at: t0(),
        restricted,
        ..WhoWasToldEntry::default()
    }
}

/// `WhoWasToldService` finds no incident (alert) that is none of the project's or is private
/// to others ("Incident not found.", "Alert not found."), and counts the entries a caller
/// may not read rather than listing them.
// In memory only: tests the synthetic `restricted: true` flag on in-memory entries (Node's
// notification log tables have no `restricted` column).
#[tokio::test]
async fn who_was_told_lists_what_the_caller_may_read() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let mut secret_alert = alert("e2222222-2222-4222-8222-222222222222");
    secret_alert.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_alert(secret_alert).await?;
    w.store
        .add_who_was_told(told(
            "71000000-0000-4000-8000-000000000001",
            ("incident", INC_1),
            false,
        ))
        .await?;
    w.store
        .add_who_was_told(told(
            "71000000-0000-4000-8000-000000000002",
            ("incident", INC_1),
            true,
        ))
        .await?;
    let member = w.sign_in(MEMBER, &["IncidentViewer", "AlertViewer", "ReadEmailLog"])?;

    for (uri, message) in [
        (
            format!("/who-was-told/incident/{INC_2}"),
            "Incident not found.",
        ),
        (
            format!("/who-was-told/incident/{ALERT_1}"),
            "Incident not found.",
        ),
        (
            "/who-was-told/alert/e2222222-2222-4222-8222-222222222222".to_string(),
            "Alert not found.",
        ),
        (format!("/who-was-told/alert/{INC_1}"), "Alert not found."),
    ] {
        assert_refused(&w.get(&uri, &member).await?, StatusCode::NOT_FOUND, message);
    }

    let uri = format!("/who-was-told/incident/{INC_1}");
    let (status, body) = w.get(&uri, &member).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["recordKind"], "Incident");
    assert_eq!(body["recordId"], INC_1);
    assert!(body["checkedAt"].is_string());
    assert!(body["people"].is_array());
    assert!(body["notPaged"].is_array());
    assert!(body["runs"].is_array());
    assert_eq!(
        body["channels"][0]["notifications"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        body["channels"][0]["notifications"][0]["id"],
        "71000000-0000-4000-8000-000000000001"
    );
    assert_eq!(body["hiddenNotificationCount"], 1);
    let (_, body) = w.get(&uri, &w.owner()?).await?;
    assert_eq!(
        body["channels"][0]["notifications"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(body["hiddenNotificationCount"], 0);
    Ok(())
}

/// `parseLogsRequest` and `parseRecordsRequest` read `before` and `windowEnd` as dates (text,
/// none when empty) and `kinds` as a list; the logs are those before `before`, the records
/// those at or before `windowEnd`.
async fn ai_activity_reads_its_dates_and_kinds() -> TestResult {
    const AI_1: &str = "c1000000-0000-4000-8000-000000000001";
    const AI_2: &str = "c1000000-0000-4000-8000-000000000002";
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    for (id, minutes) in [(AI_1, 0), (AI_2, 60)] {
        let at = t0() - chrono::Duration::minutes(minutes);
        w.store
            .add_ai_activity_log(ai_log(
                id,
                ("incident", INC_1),
                "Investigation",
                "confirmed",
                at,
            ))
            .await?;
    }
    let owner = w.owner()?;
    let logs = "/ai-activity/incident/logs";
    let records = "/ai-activity/outcomes/records";
    let ask = |extra: (&str, Value)| {
        let mut body = json!({ "part": "rootCauses", "outcome": "confirmed" });
        body[extra.0] = extra.1;
        body
    };

    for before in [
        json!("yesterday"),
        json!(5),
        json!(["2026-01-01T00:00:00Z"]),
    ] {
        let answer = w.post(logs, &owner, json!({ "before": before })).await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "before must be an ISO date.",
        );
        let answer = w.post(records, &owner, ask(("windowEnd", before))).await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "The windowEnd field must be an ISO date.",
        );
    }
    let answer = w
        .post(logs, &owner, json!({ "kinds": "Investigation" }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "kinds must be a list of: Investigation, Fix, FixTask, Command.",
    );

    let at_t0 = t0().to_rfc3339();
    let (_, body) = w
        .post(logs, &owner, json!({ "before": at_t0, "kinds": null }))
        .await?;
    assert_eq!(ids_of(&body["entries"]), vec![AI_2]);
    let (_, body) = w.post(logs, &owner, json!({ "before": "" })).await?;
    assert_eq!(ids_of(&body["entries"]).len(), 2);
    let an_hour_ago = (t0() - chrono::Duration::minutes(60)).to_rfc3339();
    let (_, body) = w
        .post(records, &owner, ask(("windowEnd", json!(an_hour_ago))))
        .await?;
    assert_eq!(ids_of(&body["records"]), vec![AI_2]);
    let (_, body) = w
        .post(records, &owner, ask(("windowEnd", json!(""))))
        .await?;
    assert_eq!(ids_of(&body["records"]).len(), 2);
    Ok(())
}

// ============================================================================
// `POST /affected-resources/search`
// ============================================================================

fn resource(id: &str, kind: &str, name: &str) -> AffectedResourceEntry {
    AffectedResourceEntry {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        kind: kind.to_string(),
        name: name.to_string(),
        subtitle: None,
        ..AffectedResourceEntry::default()
    }
}

/// `AffectedResourceSearch` reads each kind with the caller's props: readable kinds are returned
/// under `kinds` / `counts` in request order, unreadable kinds go into `unreadableKinds`, and
/// unknown kinds are refused with 400 BadData (#14084).
async fn affected_resources_list_only_kinds_the_caller_may_read() -> TestResult {
    let w = World::new().await?;
    let kinds = [
        "Monitor",
        "Host",
        "NetworkDevice",
        "KubernetesCluster",
        "DockerHost",
        "PodmanHost",
        "ProxmoxCluster",
        "OpenStackCloud",
        "VMwareVCenter",
        "XcpNgPool",
        "CephCluster",
        "StorageArray",
        "DockerSwarmCluster",
        "IoTFleet",
        "DatabaseServer",
        "CloudResource",
        "NetworkSite",
        "Service",
    ];
    for (n, kind) in kinds.iter().enumerate() {
        w.store
            .upsert_affected_resource(resource(
                &format!("a0000000-0000-4000-8000-0000000000{n:02}"),
                kind,
                "Checkout",
            ))
            .await?;
    }

    // Unknown kind is rejected with 400 BadData naming valid kinds.
    let (bad_status, bad_body) = w
        .post(
            "/affected-resources/search",
            &w.owner()?,
            json!({ "search": "Checkout", "kinds": ["Printer"] }),
        )
        .await?;
    assert_eq!(bad_status, StatusCode::BAD_REQUEST, "{bad_body}");

    let all_kinds = json!({
        "search": "Checkout",
        "kinds": kinds,
    });
    let (status, body) = w
        .post("/affected-resources/search", &w.owner()?, all_kinds.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kinds"].as_array().map(Vec::len), Some(18));
    assert_eq!(body["unreadableKinds"], json!([]));

    let reader = w.sign_in(
        MEMBER,
        &["ProjectUser", "ReadHost", "ReadService", "MonitorViewer"],
    )?;
    let (status, body) = w
        .post(
            "/affected-resources/search",
            &reader,
            json!({
                "search": "Checkout",
                "kinds": ["Host", "NetworkDevice", "Service"],
                "countKinds": ["Monitor", "DockerHost"],
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed_kinds: Vec<&str> = body["kinds"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v["kind"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(listed_kinds, vec!["Host", "Service"]);
    assert_eq!(body["counts"], json!([{ "kind": "Monitor", "count": 1 }]));
    assert_eq!(
        body["unreadableKinds"],
        json!(["NetworkDevice", "DockerHost"])
    );
    Ok(())
}

/// The odd cases of the active incidents, as Node reads them: a project listed twice is read
/// once, a private incident the caller may not see is not counted, and a page offset that is
/// no number is none.
async fn active_incidents_read_the_odd_cases_as_node_does() -> TestResult {
    let w = World::new().await?;
    let created = incident_states(&w, PROJ).await?;
    for (id, privacy) in [
        (INC_1, PrivacyScope::default()),
        (INC_2, private_to(&[OWNER], &[])),
    ] {
        let mut open = incident(id);
        open.current_incident_state_id = created.clone();
        open.privacy = privacy;
        w.store.upsert_incident(open).await?;
    }
    let across = w
        .sign_in_to(MEMBER, PROJ, allow(&["ProjectUser", "IncidentViewer"]), &[])?
        .multi_tenant();
    w.auth.set_user_global_permissions(
        MEMBER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string(), PROJ.to_uppercase()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let (status, body) = w
        .post("/incident/active/get-list?skip=none", &across, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 1);
    assert_eq!(body["data"][0]["_id"], INC_1);

    Ok(())
}

/// A kind's resources come by name.
async fn a_kind_s_affected_resources_come_by_name() -> TestResult {
    let w = World::new().await?;
    for (id, name) in [
        ("a0000000-0000-4000-8000-000000000001", "Web"),
        ("a0000000-0000-4000-8000-000000000002", "Api"),
    ] {
        w.store
            .upsert_affected_resource(resource(id, "Host", name))
            .await?;
    }
    let (status, body) = w
        .post(
            "/affected-resources/search",
            &w.owner()?,
            json!({ "kinds": ["Host"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kinds"][0]["kind"], "Host");
    assert_eq!(body["kinds"][0]["count"], 2);
    assert_eq!(body["kinds"][0]["matches"][0]["name"], "Api");
    assert_eq!(body["kinds"][0]["matches"][1]["name"], "Web");
    Ok(())
}

/// `GET /who-was-told/incident/:id` joins on-call execution logs, execution timelines,
/// `UserOnCallLog`, and notification logs into the full `WhoWasToldResult` contract expected by
/// Dashboard's `WhoWasToldApi.ts` (#14082).
async fn who_was_told_joins_on_call_execution_logs_into_dashboard_contract() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let pol_id = "61000000-0000-4000-8000-000000000001";
    let rule_id = "62000000-0000-4000-8000-000000000001";
    let run_id = "63000000-0000-4000-8000-000000000001";
    let step_id = "64000000-0000-4000-8000-000000000001";
    let ulog_id = "65000000-0000-4000-8000-000000000001";
    let utl_id = "66000000-0000-4000-8000-000000000001";

    w.oncall
        .upsert_policy(OnCallPolicyRecord {
            id: pol_id.to_string(),
            project_id: PROJ.to_string(),
            name: "Primary SRE".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    w.oncall
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule_id.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: pol_id.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 15,
            user_ids: vec![MEMBER.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    w.oncall
        .upsert_execution_log(ExecutionLogRecord {
            id: run_id.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: pol_id.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "Checkout outage".to_string(),
            status: OnCallDutyPolicyStatus::Executing,
            status_message: "Paging Level 1".to_string(),
            last_executed_escalation_rule_order: 1,
            last_executed_escalation_rule_id: Some(rule_id.to_string()),
            last_escalation_rule_executed_at: Some(t0()),
            execute_next_escalation_rule_in_minutes: 15,
            executed_policy_repeats: 0,
            user_notification_event_count: 1,
            wait_until: None,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: t0(),
            passed_on_user_ids: Vec::new(),
            is_test_page: false,
            started_by_user_id: None,
            walks_escalation: false,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
        })
        .await?;
    w.oncall
        .add_execution_log_timeline(ExecutionLogTimelineRecord {
            id: step_id.to_string(),
            project_id: PROJ.to_string(),
            execution_log_id: run_id.to_string(),
            on_call_duty_policy_id: pol_id.to_string(),
            escalation_rule_id: Some(rule_id.to_string()),
            escalation_rule_order: Some(1),
            alerted_user_id: Some(MEMBER.to_string()),
            team_id: None,
            schedule_id: None,
            overrided_by_user_id: None,
            status: "Notification Sent".to_string(),
            status_message: "Paged primary responder".to_string(),
            is_skipped: false,
            created_at: t0(),
        })
        .await?;
    w.oncall
        .upsert_user_on_call_log(UserOnCallLogRecord {
            id: ulog_id.to_string(),
            project_id: PROJ.to_string(),
            execution_log_id: run_id.to_string(),
            escalation_rule_id: Some(rule_id.to_string()),
            user_id: MEMBER.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            status: UserNotificationExecutionStatus::Executing,
            merged_into_user_on_call_log_id: None,
            status_message: Some("Sending notifications".to_string()),
            seen_at: None,
            acknowledged_at: None,
            created_at: t0(),
            updated_at: t0(),
        })
        .await?;
    w.oncall
        .upsert_user_on_call_log_timeline(UserOnCallLogTimelineRecord {
            id: utl_id.to_string(),
            project_id: PROJ.to_string(),
            user_on_call_log_id: ulog_id.to_string(),
            execution_log_id: run_id.to_string(),
            user_id: MEMBER.to_string(),
            channel: "Push".to_string(),
            status: "Sent".to_string(),
            status_message: "Push sent".to_string(),
            is_observer: false,
            acknowledged_at: None,
            created_at: t0(),
        })
        .await?;
    w.store
        .add_who_was_told(WhoWasToldEntry {
            id: "67000000-0000-4000-8000-000000000001".to_string(),
            project_id: PROJ.to_string(),
            record_kind: "incident".to_string(),
            record_id: INC_1.to_string(),
            channel: "Slack".to_string(),
            recipient_label: "#incidents".to_string(),
            status: "Success".to_string(),
            sent_at: t0(),
            restricted: false,
            workspace_type: Some("Slack".to_string()),
            channel_name: Some("#incidents".to_string()),
            ..WhoWasToldEntry::default()
        })
        .await?;

    let (status, body) = w
        .get(&format!("/who-was-told/incident/{INC_1}"), &w.owner()?)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["recordKind"], "Incident");
    assert_eq!(body["recordId"], INC_1);
    assert_eq!(body["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["runs"][0]["policyName"], "Primary SRE");
    assert_eq!(body["people"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["people"][0]["userId"], MEMBER);
    assert_eq!(body["people"][0]["status"], "Told");
    assert_eq!(body["people"][0]["pages"][0]["channels"], json!(["Push"]));
    assert_eq!(body["people"][0]["pages"][0]["levelOrder"], 1);
    assert_eq!(body["people"][0]["pages"][0]["levelName"], "Level 1");
    assert_eq!(body["channels"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["channels"][0]["channel"], "Slack");
    assert_eq!(body["channels"][0]["name"], "#incidents");
    assert_eq!(body["hiddenNotificationCount"], 0);
    assert_eq!(body["hiddenRunCount"], 0);

    // Caller with IncidentViewer only (no ReadWorkspaceNotificationLog, no OnCallViewer):
    // notification and run are hidden and counted instead of exposed.
    let limited = w.sign_in(LIMITED, &["IncidentViewer"])?;
    let (status, body) = w
        .get(&format!("/who-was-told/incident/{INC_1}"), &limited)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["people"], json!([]));
    assert_eq!(body["channels"], json!([]));
    assert_eq!(body["runs"], json!([]));
    assert_eq!(body["hiddenNotificationCount"], 1);
    assert_eq!(body["hiddenRunCount"], 1);
    Ok(())
}

/// Affected resource search honours label-scoped and owned-scoped grants and matches
/// `detail` and `search_text` (#14084).
#[tokio::test]
async fn affected_resources_honours_label_and_owner_scopes_and_matches_detail() -> TestResult {
    const LABEL_A: &str = "1a000000-0000-4000-8000-000000000001";
    const LABEL_B: &str = "1a000000-0000-4000-8000-000000000002";
    let w = World::new().await?;

    let mut host_a = resource("a1000000-0000-4000-8000-000000000001", "Host", "db-primary");
    host_a.label_ids = vec![LABEL_A.to_string()];
    host_a.search_text = Some("10.20.30.40 primary postgres".to_string());
    w.store.upsert_affected_resource(host_a).await?;

    let mut host_b = resource("a1000000-0000-4000-8000-000000000002", "Host", "db-replica");
    host_b.label_ids = vec![LABEL_B.to_string()];
    host_b.search_text = Some("10.20.30.41 replica postgres".to_string());
    w.store.upsert_affected_resource(host_b).await?;

    let mut dev = resource(
        "a1000000-0000-4000-8000-000000000003",
        "NetworkDevice",
        "core-edge",
    );
    dev.detail = Some("edge-01.us-east.internal".to_string());
    dev.search_text = Some("edge-01.us-east.internal core router".to_string());
    w.store.upsert_affected_resource(dev).await?;

    let mut svc_owned = resource(
        "a1000000-0000-4000-8000-000000000004",
        "Service",
        "billing-api",
    );
    svc_owned.owner_user_ids = vec![MEMBER.to_string()];
    w.store.upsert_affected_resource(svc_owned).await?;

    let mut svc_other = resource(
        "a1000000-0000-4000-8000-000000000005",
        "Service",
        "billing-worker",
    );
    svc_other.owner_user_ids = vec![OWNER.to_string()];
    w.store.upsert_affected_resource(svc_other).await?;

    // Search matches NetworkDevice detail and Host search_text.
    let (status, body) = w
        .post(
            "/affected-resources/search",
            &w.owner()?,
            json!({ "search": "us-east", "kinds": ["NetworkDevice"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kinds"][0]["matches"][0]["name"], "core-edge");
    assert_eq!(
        body["kinds"][0]["matches"][0]["detail"],
        "edge-01.us-east.internal"
    );

    let (status, body) = w
        .post(
            "/affected-resources/search",
            &w.owner()?,
            json!({ "search": "10.20.30.40", "kinds": ["Host"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kinds"][0]["count"], 1);
    assert_eq!(body["kinds"][0]["matches"][0]["name"], "db-primary");

    // Label-scoped grant only sees resources with LABEL_A.
    let mut read_host_label_a = UserPermission::allow("ReadHost");
    read_host_label_a.label_ids = vec![LABEL_A.to_string()];
    let label_scoped = w.sign_in_to(
        LIMITED,
        PROJ,
        vec![UserPermission::allow("ProjectUser"), read_host_label_a],
        &[],
    )?;
    let (status, body) = w
        .post(
            "/affected-resources/search",
            &label_scoped,
            json!({ "search": "db-", "kinds": ["Host"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kinds"][0]["count"], 1);
    assert_eq!(body["kinds"][0]["matches"][0]["name"], "db-primary");

    // Owned-scoped grant only sees resources owned by the caller.
    let mut read_service_owned = UserPermission::allow("ReadService");
    read_service_owned.scope = Some(PermissionScope::Owned);
    let owned_scoped = w.sign_in_to(
        MEMBER,
        PROJ,
        vec![UserPermission::allow("ProjectUser"), read_service_owned],
        &[],
    )?;
    let (status, body) = w
        .post(
            "/affected-resources/search",
            &owned_scoped,
            json!({ "search": "billing", "kinds": ["Service"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kinds"][0]["count"], 1);
    assert_eq!(body["kinds"][0]["matches"][0]["name"], "billing-api");
    Ok(())
}

ou_domain_incidents::twin_tests!(
    ai_drafts_refuse_a_project_without_ai_with_bad_data,
    with_no_llm_provider_ai_drafts_are_refused_as_node_refuses_them,
    with_no_providers_a_call_keeps_its_transcript_and_its_summary_failed,
    generated_incident_notes_read_the_note_type_as_javascript_does,
    attachments_are_read_with_the_callers_permissions,
    attachments_mask_everything_missing_as_not_found,
    subscriber_audience_is_for_callers_who_may_post_about_the_incident,
    public_note_reach_names_the_event_as_event_id_for_note_writers,
    a_private_episode_is_there_only_for_those_it_is_private_to,
    a_public_note_of_a_gone_incident_is_not_there,
    active_incidents_are_read_with_the_callers_permissions,
    episode_member_adds_read_the_body_as_node_does,
    episode_member_adds_need_create_permission_and_say_why_a_record_is_not_added,
    video_call_work_takes_the_permission_to_start_calls,
    accepting_a_call_root_cause_takes_the_permission_to_update_incidents,
    tracking_postmortem_action_items_reads_and_creates_as_the_caller,
    starting_an_action_item_code_task_follows_node,
    approval_routes_check_the_caller_before_reading_the_request,
    approval_decisions_wait_while_the_product_is_off,
    approval_actions_answer_where_the_note_stands,
    deciding_reads_the_note_with_the_callers_permissions,
    nobody_decides_a_public_note_they_sent_for_approval,
    deciding_takes_an_approver_of_the_step_the_note_waits_for,
    sending_again_and_withdrawing_take_who_may_edit_the_note,
    sending_again_and_withdrawing_follow_where_the_note_stands,
    approval_reads_take_the_permission_to_read_the_notes,
    ai_drafts_read_the_record_with_the_callers_permissions,
    ai_drafts_answer_who_may_ask_and_what_is_missing,
    subscriber_audience_reads_ids_as_node_does,
    subscriber_audience_counts_who_the_pages_tell,
    public_note_reach_counts_the_events_pages,
    active_incidents_are_those_in_a_state_not_resolved,
    active_incident_pages_are_read_as_node_reads_them,
    active_incidents_across_projects_read_each_project_the_caller_belongs_to,
    active_incidents_refuse_a_read_that_reaches_no_project,
    who_is_told_reads_the_monitor_as_the_caller,
    who_is_told_for_a_group_lists_the_monitors_the_caller_may_read,
    who_is_told_drafts_take_what_reading_or_creating_the_monitor_takes,
    action_item_routes_wait_while_incidents_is_off,
    action_item_routes_read_ids_as_node_does,
    approval_summaries_read_note_ids_as_node_does,
    video_calls_are_read_as_the_caller_reads_them,
    parts_of_a_record_that_is_gone_are_not_found,
    accepting_a_root_cause_for_an_incident_that_is_gone_finds_no_incident,
    call_transcripts_and_reviews_follow_what_the_call_has,
    active_incidents_read_the_odd_cases_as_node_does,
    who_was_told_takes_the_permission_to_read_the_record,
    ai_activity_requests_name_kinds_parts_and_outcomes_as_node_does,
    ai_activity_follows_the_callers_read_access,
    ai_activity_reads_its_dates_and_kinds,
    a_kind_s_affected_resources_come_by_name,
    affected_resources_list_only_kinds_the_caller_may_read,
    who_was_told_joins_on_call_execution_logs_into_dashboard_contract,
);

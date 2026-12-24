//! The Wave 3 HTTP routes (`incidents_api`) and the postmortem and public note
//! approval engines (`postmortem`), route by route: what each answers, who it
//! refuses, and what it stores, pinned to what Node's `packages/Common/Server`
//! does.

mod ai_attachments_and_reach;
mod calls_activity_and_action_items;
mod drafts_audience_and_active;
mod public_note_approvals;
mod who_is_told_and_affected_resources;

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
    PublicNoteApprovalStatus, PublicNoteApprovalStepRecord, ReferenceTranscriptProvider,
    RootCauseSuggestionStatus, StateDefinition, StateTimelineRecordKind, StatusPageSummary,
    UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider, UndeliveredNotificationDispatcher,
    WhoWasToldEntry, CODE_TASK_NO_LLM_PROVIDER_MESSAGE, NO_LLM_PROVIDER_MESSAGE,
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
                id: None,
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

const SIGNED_IN_USER_REQUIRED: &str = "A logged-in user session is required.";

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

//! The Wave 3 HTTP routes (`incidents_api`) and the postmortem and public note
//! approval engines (`postmortem`), route by route: what each answers, who it
//! refuses, and what it stores, pinned to what Node's `packages/Common/Server`
//! does.

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use chrono::{DateTime, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::state::{
    AlertRecord, EpisodeKind, EpisodeRecord, FileRecord, InMemoryIncidentsStore, IncidentRecord,
    IncidentsDomainState, IncidentsStore, MonitorSummary, NoteKind, NoteRecord, PrivacyScope,
    ProjectRecord, StatusPageSummary,
};
use ou_wire::HEADER_MULTI_TENANT;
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

const INC_1: &str = "d1111111-1111-4111-8111-111111111111";
const INC_2: &str = "d2222222-2222-4222-8222-222222222222";
const ALERT_1: &str = "e1111111-1111-4111-8111-111111111111";
const EP_1: &str = "f1111111-1111-4111-8111-111111111111";
const NOTE_1: &str = "b1111111-1111-4111-8111-111111111111";
const FILE_1: &str = "a1111111-1111-4111-8111-111111111111";
const FILE_2: &str = "a2222222-2222-4222-8222-222222222222";
const MON_1: &str = "81111111-1111-4111-8111-111111111111";
const MON_2: &str = "82222222-2222-4222-8222-222222222222";
const SP_1: &str = "71111111-1111-4111-8111-111111111111";
const SP_2: &str = "72222222-2222-4222-8222-222222222222";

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
        current_incident_state_id: String::new(),
        incident_severity_id: None,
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
        current_alert_state_id: String::new(),
        alert_severity_id: None,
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
        current_state_id: String::new(),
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
    store: Arc<InMemoryIncidentsStore>,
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
        let (state, store, _oncall, _dispatcher, _transcripts, clock) =
            IncidentsDomainState::in_memory(auth.clone(), "test-encryption-secret");
        clock.set(t0());
        store
            .upsert_project(ProjectRecord::new(PROJ, "Acme"))
            .await?;
        store
            .upsert_project(ProjectRecord::new(OTHER_PROJ, "Other"))
            .await?;
        let app = ou_domain_incidents::build_router(Arc::clone(&state));
        Ok(Self { app, store, auth })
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
#[tokio::test]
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

/// `IncidentAPI.generateNoteFromAI` reads `noteType` as `(value as string) || "internal"`:
/// every value JavaScript counts as false asks for an internal note, and any other value
/// that is not "public" or "internal" (`true`, a number, an object) is refused.
#[tokio::test]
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
#[tokio::test]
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
#[tokio::test]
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
#[tokio::test]
async fn subscriber_audience_is_for_callers_who_may_post_about_the_incident() -> TestResult {
    let w = World::new().await?;
    w.store
        .upsert_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
        .await?;
    w.store
        .upsert_status_page(status_page(SP_2, OTHER_PROJ, (9, 9, 9)))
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

    let poster = w.sign_in(MEMBER, &["CreateIncidentPublicNote"])?;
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

    let (status, body) = w
        .post(uri, &poster, json!({ "monitorIds": [MON_1] }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["totalSubscribers"], 6);
    assert_eq!(body["statusPages"][0]["statusPageId"], SP_1);
    let (status, body) = w
        .post(uri, &w.owner()?, json!({ "incidentId": INC_1 }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["emailSubscribers"], 3);
    Ok(())
}

// ============================================================================
// `POST /incident/public-note-reach`, `POST /incident-episode/public-note-reach`
// ============================================================================

/// `PublicNoteReachRoute`: only a caller who may post or edit the event's public notes asks
/// (`PublicNoteReachBuilder.assertCallerMayAsk`), the event is named by `eventId`
/// (`parseEventId`), and it is read with the caller's props.
#[tokio::test]
async fn public_note_reach_names_the_event_as_event_id_for_note_writers() -> TestResult {
    let w = World::new().await?;
    w.store
        .upsert_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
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

// ============================================================================
// `POST /incident/active/get-list`, `POST /incident/active/count`
// ============================================================================

/// The active incidents are read as get-list and count read (`IncidentAPI` with
/// `ActiveIncidentsQuery`): credentials first (401), a project's incidents only for a
/// caller who may read them (the database layer's refusal), and across projects only
/// the projects where the caller may read incidents.
#[tokio::test]
async fn active_incidents_are_read_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut elsewhere = incident(INC_2);
    elsewhere.project_id = OTHER_PROJ.to_string();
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
    assert_eq!(body["data"][0]["id"], INC_1);
    let (status, body) = w.post("/incident/active/count", &across, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 1);
    Ok(())
}

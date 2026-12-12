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
    AlertRecord, EpisodeKind, EpisodeRecord, InMemoryIncidentsStore, IncidentRecord,
    IncidentsDomainState, IncidentsStore, PrivacyScope, ProjectRecord,
};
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

const INC_1: &str = "d1111111-1111-4111-8111-111111111111";
const INC_2: &str = "d2222222-2222-4222-8222-222222222222";
const ALERT_1: &str = "e1111111-1111-4111-8111-111111111111";
const EP_1: &str = "f1111111-1111-4111-8111-111111111111";

const OWNER_PERMS: &[&str] = &["ProjectOwner", "ProjectAdmin"];

/// What Node answers when a project switched AI off (`AIService.AI_DISABLED_MESSAGE`).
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

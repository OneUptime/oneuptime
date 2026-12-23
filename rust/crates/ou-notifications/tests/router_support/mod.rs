//! Shared by the `router_*` test binaries: drives the notification router in
//! process and serves fake providers on `127.0.0.1:0` that record what they were
//! sent. Each binary uses part of it.
#![allow(dead_code)]

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_pg::{
    DbError, InteractionProps, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryLedger, LedgerRead, HOUR_MS};
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::router::{
    notification_router, AttachPolicyPhoneNumber, CallLogCallbackRecord, NewCallLog, NewSmsLog,
    NewWorkspaceLog, NotificationDataStore, NotificationRouterState, PolicyPhoneNumberRow,
    PolicyPhoneOwnerRecord, PreviewIncidentRecord, PreviewStatusPagesResult,
    ProjectCallSmsConfigRecord, SmsLogCallbackRecord, UserContactRecord, UserPushDeviceRecord,
};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub type BoxError = Box<dyn std::error::Error>;

/// A router answer, read whole.
#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The `error` of a `{ "error": "..." }` answer.
    pub fn error(&self) -> Result<String, BoxError> {
        Ok(self.json()?["error"]
            .as_str()
            .ok_or("the answer carries no error")?
            .to_owned())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// A failure answered as Node answers an `Error` it does not explain: `500`, its
/// sentence, and the request's reference, the provider's own words left out.
pub fn assert_unexplained(reply: &Reply) -> Result<(), BoxError> {
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    let answer = reply.json()?;
    let reference = answer["reference"].as_str().ok_or("no reference")?;
    assert_eq!(reference.len(), 8);
    assert_eq!(
        answer["error"],
        format!("The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: {reference}.")
    );
    Ok(())
}

pub fn router(state: NotificationRouterState) -> Router {
    keyed_router(Arc::new(state))
}

/// The router, each request it is sent carrying the cluster key its state expects,
/// as OneUptime's own services send it, unless the request names one itself.
pub fn keyed_router(state: Arc<NotificationRouterState>) -> Router {
    let key = state.cluster_key.expected_wire_key();
    notification_router(state).layer(axum::middleware::map_request(
        move |mut request: Request<Body>| {
            let key = key.clone();
            async move {
                let headers = request.headers_mut();
                if !headers.contains_key(CLUSTER_KEY_HEADER) {
                    if let Ok(value) = HeaderValue::from_str(&key) {
                        headers.insert(CLUSTER_KEY_HEADER, value);
                    }
                }
                request
            }
        },
    ))
}

pub async fn send(app: &Router, request: Request<Body>) -> Result<Reply, BoxError> {
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await?.to_bytes().to_vec();
    Ok(Reply {
        status,
        headers,
        body,
    })
}

pub async fn post_json(app: &Router, path: &str, body: &Value) -> Result<Reply, BoxError> {
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    send(app, request).await
}

pub async fn post_json_with_headers(
    app: &Router,
    path: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> Result<Reply, BoxError> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    send(app, builder.body(Body::from(body.to_string()))?).await
}

pub async fn get_with_headers(
    app: &Router,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<Reply, BoxError> {
    let mut builder = Request::builder().method("GET").uri(path);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    send(app, builder.body(Body::empty())?).await
}

pub async fn delete_with_headers(
    app: &Router,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<Reply, BoxError> {
    let mut builder = Request::builder().method("DELETE").uri(path);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    send(app, builder.body(Body::empty())?).await
}

/// Reusable `InMemoryAuthResolver` fixture with signed-in project owner, viewer, outsider,
/// and master admin JWT tokens.
pub struct TestAuthFixture {
    pub resolver: Arc<InMemoryAuthResolver>,
    pub project_id: String,
    pub other_project_id: String,
    pub owner_user_id: String,
    pub viewer_user_id: String,
    pub outsider_user_id: String,
    pub master_admin_user_id: String,
    pub owner_token: String,
    pub viewer_token: String,
    pub outsider_token: String,
    pub master_admin_token: String,
}

impl TestAuthFixture {
    pub fn build() -> Result<Self, BoxError> {
        let resolver = Arc::new(InMemoryAuthResolver::new("test-notification-auth-secret"));
        let project_id = Uuid::new_v4().to_string();
        let other_project_id = Uuid::new_v4().to_string();
        let owner_user_id = Uuid::new_v4().to_string();
        let viewer_user_id = Uuid::new_v4().to_string();
        let outsider_user_id = Uuid::new_v4().to_string();
        let master_admin_user_id = Uuid::new_v4().to_string();

        for pid in [&project_id, &other_project_id] {
            resolver.add_project(ProjectAuthState {
                project_id: pid.clone(),
                is_blocked: false,
                current_plan: None,
                is_subscription_unpaid: false,
                requires_sso: false,
            });
        }

        let allow = |perm: &str| UserPermission::allow(perm);

        resolver.set_user_global_permissions(
            &owner_user_id,
            UserGlobalAccessPermission {
                project_ids: vec![project_id.clone()],
                global_permissions: vec!["Public".to_owned(), "User".to_owned()],
            },
        );
        resolver.set_user_tenant_permissions(
            &owner_user_id,
            &project_id,
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![allow("ProjectOwner")],
            },
            Vec::new(),
        );

        resolver.set_user_global_permissions(
            &viewer_user_id,
            UserGlobalAccessPermission {
                project_ids: vec![project_id.clone()],
                global_permissions: vec!["Public".to_owned(), "User".to_owned()],
            },
        );
        resolver.set_user_tenant_permissions(
            &viewer_user_id,
            &project_id,
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![allow("Viewer")],
            },
            Vec::new(),
        );

        resolver.set_user_global_permissions(
            &outsider_user_id,
            UserGlobalAccessPermission {
                project_ids: vec![other_project_id.clone()],
                global_permissions: vec!["Public".to_owned(), "User".to_owned()],
            },
        );
        resolver.set_user_tenant_permissions(
            &outsider_user_id,
            &other_project_id,
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![allow("ProjectOwner")],
            },
            Vec::new(),
        );

        resolver.set_user_global_permissions(
            &master_admin_user_id,
            UserGlobalAccessPermission {
                project_ids: vec![project_id.clone()],
                global_permissions: vec!["Public".to_owned(), "User".to_owned()],
            },
        );

        let exp = chrono::Utc::now().timestamp() + 3600;
        let owner_token = resolver
            .sign_user_jwt(&UserSessionClaims {
                user_id: owner_user_id.clone(),
                session_id: Some("sess-owner".to_owned()),
                is_master_admin: false,
                exp: Some(exp),
            })
            .map_err(|e| format!("jwt sign error: {e}"))?;
        let viewer_token = resolver
            .sign_user_jwt(&UserSessionClaims {
                user_id: viewer_user_id.clone(),
                session_id: Some("sess-viewer".to_owned()),
                is_master_admin: false,
                exp: Some(exp),
            })
            .map_err(|e| format!("jwt sign error: {e}"))?;
        let outsider_token = resolver
            .sign_user_jwt(&UserSessionClaims {
                user_id: outsider_user_id.clone(),
                session_id: Some("sess-outsider".to_owned()),
                is_master_admin: false,
                exp: Some(exp),
            })
            .map_err(|e| format!("jwt sign error: {e}"))?;
        let master_admin_token = resolver
            .sign_user_jwt(&UserSessionClaims {
                user_id: master_admin_user_id.clone(),
                session_id: Some("sess-ma".to_owned()),
                is_master_admin: true,
                exp: Some(exp),
            })
            .map_err(|e| format!("jwt sign error: {e}"))?;

        Ok(Self {
            resolver,
            project_id,
            other_project_id,
            owner_user_id,
            viewer_user_id,
            outsider_user_id,
            master_admin_user_id,
            owner_token,
            viewer_token,
            outsider_token,
            master_admin_token,
        })
    }

    pub fn owner_headers(&self) -> Vec<(&'static str, String)> {
        vec![
            ("authorization", format!("Bearer {}", self.owner_token)),
            ("tenantid", self.project_id.clone()),
        ]
    }

    pub fn master_admin_headers(&self) -> Vec<(&'static str, String)> {
        vec![
            (
                "authorization",
                format!("Bearer {}", self.master_admin_token),
            ),
            ("tenantid", self.project_id.clone()),
        ]
    }
}

/// One request a fake provider was sent.
#[derive(Debug, Clone)]
pub struct Captured {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Captured {
    pub fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// The first value posted under `key` in a form-encoded body.
    pub fn form_value(&self, key: &str) -> Option<String> {
        url::form_urlencoded::parse(&self.body)
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// A fake provider on `127.0.0.1:0` that answers every request with one status and
/// JSON body, and records every request.
#[derive(Debug)]
pub struct FakeProvider {
    pub base_url: String,
    requests: Arc<Mutex<Vec<Captured>>>,
}

impl FakeProvider {
    pub async fn start(status: StatusCode, body: &str) -> Result<Self, std::io::Error> {
        let requests: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let answer = body.to_owned();
        let app = Router::new().fallback(move |request: Request<Body>| {
            let recorded = Arc::clone(&recorded);
            let answer = answer.clone();
            async move {
                let (parts, incoming) = request.into_parts();
                let body = incoming
                    .collect()
                    .await
                    .map(|collected| collected.to_bytes().to_vec())
                    .unwrap_or_default();
                recorded.lock().push(Captured {
                    method: parts.method.to_string(),
                    path: parts.uri.path().to_owned(),
                    query: parts.uri.query().map(str::to_owned),
                    headers: parts.headers,
                    body,
                });
                (status, [(header::CONTENT_TYPE, "application/json")], answer).into_response()
            }
        });
        Ok(Self {
            base_url: serve(app).await?,
            requests,
        })
    }

    pub fn requests(&self) -> Vec<Captured> {
        self.requests.lock().clone()
    }

    /// The only request the provider was sent.
    pub fn single_request(&self) -> Result<Captured, BoxError> {
        let requests = self.requests();
        match requests.as_slice() {
            [only] => Ok(only.clone()),
            _ => Err(format!("expected one request, got {}", requests.len()).into()),
        }
    }
}

/// Serves `app` on `127.0.0.1:0` and returns its base URL.
pub async fn serve(app: Router) -> Result<String, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{addr}"))
}

/// A mail transport that keeps what it is asked to send, and fails for the
/// recipients it is told to.
#[derive(Debug, Default)]
pub struct RecordingMailTransport {
    pub failing_recipients: Vec<String>,
    sent: Mutex<Vec<EmailMessage>>,
}

impl RecordingMailTransport {
    pub fn failing_for(recipients: &[&str]) -> Self {
        Self {
            failing_recipients: recipients.iter().map(|r| (*r).to_owned()).collect(),
            sent: Mutex::new(Vec::new()),
        }
    }

    pub fn sent(&self) -> Vec<EmailMessage> {
        self.sent.lock().clone()
    }
}

#[async_trait]
impl MailTransport for RecordingMailTransport {
    fn provider_name(&self) -> &'static str {
        "Recording"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.failing_recipients.contains(&message.to) {
            return Err(EmailError::Transport(format!(
                "mailbox {} is unavailable",
                message.to
            )));
        }
        let mut sent = self.sent.lock();
        sent.push(message.clone());
        Ok(Some(format!("message-{}", sent.len())))
    }
}

/// The ledger OneUptime Health > Delivery reads, installed as the one this process counts what
/// it sends in (#14868), under keys of this test's own in the Valkey every test shares. Once a
/// process: nextest runs each test in a process of its own.
pub struct OwnLedger {
    valkey: Arc<ValkeyCacheBackend>,
    ledger: DeliveryLedger,
}

impl OwnLedger {
    /// `None` without a Valkey to count in (`OU_TEST_VALKEY_URL`).
    pub async fn install() -> Result<Option<Self>, BoxError> {
        let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
            return Ok(None);
        };
        let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
        let prefix = format!("ou-notifications-test:{}:", Uuid::new_v4());
        let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
        ou_delivery_ledger::install(ledger.clone());
        Ok(Some(Self { valkey, ledger }))
    }

    /// What was counted, once `at_least` counts are in (within five seconds) and a moment
    /// passed in which another would have come: a count is never waited for. This test's keys
    /// are taken out after.
    pub async fn counted(&self, at_least: u64) -> Result<LedgerRead, BoxError> {
        for _ in 0..50 {
            let read = self.ledger.read(Utc::now()).await?;
            if read.hours.iter().map(|count| count.count).sum::<u64>() >= at_least {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let read = self.ledger.read(Utc::now()).await;
        self.take_out().await?;
        Ok(read?)
    }

    async fn take_out(&self) -> Result<(), BoxError> {
        let hour = Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
        for hour in [hour - HOUR_MS, hour] {
            self.valkey.delete(&self.ledger.minutes_key(hour)).await?;
            self.valkey.delete(&self.ledger.hours_key(hour)).await?;
        }
        for channel in ou_delivery_ledger::NOTIFICATION_DELIVERY_CHANNELS {
            for config in DeliveryConfig::ALL {
                let key = self.ledger.failed_projects_key(channel, config);
                self.valkey.delete(&key).await?;
            }
        }
        Ok(())
    }
}

/// Each count of the last 24 hours, as its field and how many: `sms|project|0|sent|`.
pub fn counted_fields(read: &LedgerRead) -> Vec<(String, u64)> {
    let mut fields: Vec<(String, u64)> = read
        .hours
        .iter()
        .map(|count| (count.key.to_field(), count.count))
        .collect();
    fields.sort();
    fields
}

/// How many projects' messages failed on `channel` with `config` in the last 24 hours.
pub fn failed_projects(read: &LedgerRead, channel: DeliveryChannel, config: DeliveryConfig) -> u64 {
    read.projects
        .iter()
        .find(|projects| projects.channel == channel && projects.config == config)
        .map_or(0, |projects| projects.last_day)
}

/// Minimal in-memory `NotificationDataStore` for unit tests of project-owned `/phone-number/*`
/// routes (`A5-T3-01`, `A5-T3-04`) without requiring a live Postgres connection.
#[derive(Debug)]
pub struct InMemoryPhoneNumberDataStore {
    pub config: ProjectCallSmsConfigRecord,
    pub policy: PolicyPhoneOwnerRecord,
    pub rows: Mutex<Vec<PolicyPhoneNumberRow>>,
}

impl InMemoryPhoneNumberDataStore {
    pub fn new(
        project_id: &str,
        account_sid: &str,
        auth_token: &str,
        initial_rows: Vec<PolicyPhoneNumberRow>,
    ) -> Self {
        let config_id = Uuid::new_v4().to_string();
        let policy_id = Uuid::new_v4().to_string();
        let config = ProjectCallSmsConfigRecord {
            id: config_id.clone(),
            project_id: project_id.to_owned(),
            provider_type: Some("Twilio".to_owned()),
            twilio_account_sid: Some(account_sid.to_owned()),
            twilio_auth_token: Some(auth_token.to_owned()),
            twilio_primary_phone_number: Some("+15550000001".to_owned()),
            twilio_call_voice: None,
            provider_config: None,
            provider_secrets: None,
        };
        let policy = PolicyPhoneOwnerRecord {
            id: policy_id,
            project_id: project_id.to_owned(),
            project_call_sms_config_id: Some(config_id),
            routing_phone_number: None,
            call_provider_phone_number_id: None,
        };
        Self {
            config,
            policy,
            rows: Mutex::new(initial_rows),
        }
    }
}

#[async_trait]
impl NotificationDataStore for InMemoryPhoneNumberDataStore {
    async fn find_call_sms_config(
        &self,
        config_id: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        Ok((config_id == self.config.id).then(|| self.config.clone()))
    }

    async fn list_project_twilio_auth_tokens(
        &self,
        _project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    async fn create_sms_log(&self, _record: &NewSmsLog) -> Result<String, DbError> {
        Ok(Uuid::new_v4().to_string())
    }

    async fn find_sms_log_for_callback(
        &self,
        _sms_log_id: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        Ok(None)
    }

    async fn update_sms_log_status(
        &self,
        _sms_log_id: &str,
        _status: &str,
        _status_message: Option<&str>,
        _error_code: Option<&str>,
    ) -> Result<(), DbError> {
        Ok(())
    }

    async fn create_call_log(&self, _record: &NewCallLog) -> Result<String, DbError> {
        Ok(Uuid::new_v4().to_string())
    }

    async fn find_call_log_for_callback(
        &self,
        _call_log_id: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        Ok(None)
    }

    async fn update_call_log_status(
        &self,
        _call_log_id: &str,
        _status: &str,
        _status_message: Option<&str>,
        _error_code: Option<&str>,
    ) -> Result<(), DbError> {
        Ok(())
    }

    async fn create_workspace_log(&self, _record: &NewWorkspaceLog) -> Result<String, DbError> {
        Ok(Uuid::new_v4().to_string())
    }

    async fn find_user_contact(
        &self,
        _user_id: &str,
    ) -> Result<Option<UserContactRecord>, DbError> {
        Ok(None)
    }

    async fn list_user_push_devices(
        &self,
        _user_id: &str,
    ) -> Result<Vec<UserPushDeviceRecord>, DbError> {
        Ok(Vec::new())
    }

    async fn find_incoming_call_policy(
        &self,
        policy_id: &str,
    ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
        Ok((policy_id == self.policy.id).then(|| self.policy.clone()))
    }

    async fn is_phone_number_attached(&self, phone_number: &str) -> Result<bool, DbError> {
        Ok(self
            .rows
            .lock()
            .iter()
            .any(|row| row.phone_number == phone_number))
    }

    async fn attach_policy_phone_number(
        &self,
        params: &AttachPolicyPhoneNumber<'_>,
    ) -> Result<String, DbError> {
        let id = Uuid::new_v4().to_string();
        self.rows.lock().push(PolicyPhoneNumberRow {
            id: id.clone(),
            project_id: params.project_id.to_owned(),
            incoming_call_policy_id: params.policy_id.to_owned(),
            project_call_sms_config_id: Some(params.config_id.to_owned()),
            phone_number: params.phone_number.to_owned(),
            call_provider_phone_number_id: Some(params.provider_phone_number_id.to_owned()),
        });
        Ok(id)
    }

    async fn list_policy_phone_numbers(
        &self,
        policy_id: &str,
    ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
        Ok(self
            .rows
            .lock()
            .iter()
            .filter(|r| r.incoming_call_policy_id == policy_id)
            .cloned()
            .collect())
    }

    async fn delete_policy_phone_number(&self, row_id: &str) -> Result<(), DbError> {
        self.rows.lock().retain(|r| r.id != row_id);
        Ok(())
    }

    async fn clear_legacy_policy_phone_number(&self, _policy_id: &str) -> Result<(), DbError> {
        Ok(())
    }

    async fn find_preview_incident(
        &self,
        _project_id: &str,
        _incident_id: &str,
        _caller_props: &InteractionProps,
    ) -> Result<Option<PreviewIncidentRecord>, DbError> {
        Ok(None)
    }

    async fn list_preview_status_pages(
        &self,
        _project_id: &str,
        _monitor_ids: &[String],
        _status_page_ids: &[String],
        _event_type: &str,
        _caller_props: &InteractionProps,
    ) -> Result<PreviewStatusPagesResult, DbError> {
        Ok(PreviewStatusPagesResult::default())
    }
}

//! Shared HTTP test helpers for `ou-domain-platform` integration tests.

#![allow(dead_code)]

pub mod contents;
pub mod mailbox;
pub mod real_time;
pub mod statements;
pub mod stored_jobs;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::{
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
    HEADER_MCP_DELEGATION,
};
use ou_db_pg::{PlanType, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::policy_runs::shift_materializer::MaterializedShift;
use ou_domain_platform::maintenance_calendar::TeamMaintenanceCalendarData;
use ou_domain_platform::oncall_calendar_feed::ScheduleSegments;
use ou_domain_platform::state::*;
use ou_domain_platform::testing::TwinStore;
use ou_domain_platform::topology::{
    TopologyCollectionRequest, TopologyCollectionSearchRequest,
    TopologyEntityAllTimeConnectionsRequest, TopologyEntityAllTimeRequest,
    TopologyEntityConnectionsRequest, TopologyEntityRequest,
};
use ou_domain_platform::{build_router, PlatformAuth, PlatformError};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};
use tower::ServiceExt as _;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct HttpResponse {
    pub status: StatusCode,
    pub headers: axum::http::HeaderMap,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn text(&self) -> TestResult<String> {
        Ok(String::from_utf8(self.body.clone())?)
    }

    pub fn json(&self) -> TestResult<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

pub async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Vec<u8>>,
) -> TestResult<HttpResponse> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(match body {
        Some(bytes) => Body::from(bytes),
        None => Body::empty(),
    })?;
    let resp: Response<Body> = router.clone().oneshot(req).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let collected = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok(HttpResponse {
        status,
        headers: resp_headers,
        body: collected,
    })
}

/// Follows `uri`, which a chat tool sends the browser of a connection back to, and which ends with
/// the page told `code`: the one line this leaves in `log`.
pub async fn refused_connection(
    router: &Router,
    log: &ou_testkit::CapturedLog,
    (uri, cookie): (&str, &str),
    code: &str,
) -> TestResult<String> {
    let refusals = || {
        let mut lines = log.lines();
        lines.retain(|line| line.contains("Connect callback refused"));
        lines
    };
    let before = refusals().len();
    let back = send(router, Method::GET, uri, &[("cookie", cookie)], None).await?;
    let landed = back.header("location").ok_or("no redirect")?;
    assert!(landed.ends_with(&format!("error={code}")), "{landed}");
    let mut lines = refusals();
    assert_eq!(lines.len(), before + 1, "{lines:?}");
    Ok(lines.pop().unwrap_or_default())
}

pub async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    payload: &Value,
) -> TestResult<HttpResponse> {
    let mut all_headers = Vec::with_capacity(headers.len() + 1);
    all_headers.push(("content-type", "application/json"));
    all_headers.extend_from_slice(headers);
    let bytes = serde_json::to_vec(payload)?;
    send(router, method, uri, &all_headers, Some(bytes)).await
}

/// A platform over a store of its own, with the store to seed it through.
pub fn platform_parts() -> (PlatformDomainState, Arc<InMemoryPlatformStore>) {
    let store = Arc::new(InMemoryPlatformStore::new());
    let state = PlatformDomainState::with_components(
        PlatformConfig::default(),
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    (state, store)
}

/// [`platform_parts`], shared.
pub fn platform() -> (Arc<PlatformDomainState>, Arc<InMemoryPlatformStore>) {
    let (state, store) = platform_parts();
    (Arc::new(state), store)
}

/// Keeps a status page and what it shows.
pub fn seed_page(
    store: &InMemoryPlatformStore,
    (page, content): (StatusPageRecord, StatusPageContent),
) {
    store.seed_status_page_content(&page.id, content);
    store.seed_status_page(page);
}

/// A custom domain whose name points here and whose certificate is in.
pub fn verified_domain(
    full_domain: &str,
    cname_verification_token: Option<&str>,
) -> StatusPageDomainRecord {
    StatusPageDomainRecord {
        full_domain: full_domain.to_string(),
        cname_verification_token: cname_verification_token.unwrap_or_default().to_string(),
        is_cname_verified: true,
        is_ssl_provisioned: true,
        ..StatusPageDomainRecord::default()
    }
}

/// `plain` as Node keeps a hashed secret: scrypt under the installation's
/// encryption secret, with a salt of its own.
pub fn hashed(plain: &str) -> HashedSecret {
    let salt = "5a1e5a1e5a1e5a1e5a1e5a1e5a1e5a1e";
    HashedSecret {
        hash: ou_crypto::hash_password(plain, salt, &PlatformConfig::default().encryption_secret)
            .unwrap_or_default(),
        salt: Some(salt.to_string()),
    }
}

/// A platform over the store of the run in progress - in memory, or over
/// the run's own PostgreSQL database - with the store to seed it through.
pub fn twin_platform_parts() -> (PlatformDomainState, Arc<TwinStore>) {
    let config = PlatformConfig::default();
    let store = ou_domain_platform::testing::store(&config);
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    (state, store)
}

/// [`twin_platform_parts`], shared.
pub fn twin_platform() -> (Arc<PlatformDomainState>, Arc<TwinStore>) {
    let (state, store) = twin_platform_parts();
    (Arc::new(state), store)
}

/// Keeps a status page and what it shows, in the run's store.
pub async fn seed_twin_page(
    store: &TwinStore,
    (page, content): (StatusPageRecord, StatusPageContent),
) -> TestResult {
    let page_id = page.id.clone();
    store.seed_status_page(page).await?;
    store.seed_status_page_content(&page_id, content).await
}

/// The resolver every test router tells its callers apart with. Each test
/// uses projects of its own, so they share it safely.
pub fn resolver() -> Arc<InMemoryAuthResolver> {
    static RESOLVER: OnceLock<Arc<InMemoryAuthResolver>> = OnceLock::new();
    Arc::clone(RESOLVER.get_or_init(|| Arc::new(InMemoryAuthResolver::default())))
}

/// The platform's router, telling callers apart through [`resolver`].
pub fn router(state: Arc<PlatformDomainState>) -> Router {
    build_router(state, PlatformAuth::new(resolver()))
}

/// A header value that lives as long as the test: header lists are `&str`s.
fn leak(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

fn register_project(project_id: &str) {
    resolver().add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
}

/// `perms` (comma-separated permission names) as allow rows, each narrowed
/// to `labels`.
fn rows(perms: &str, labels: &[String]) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: perms
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| UserPermission {
                label_ids: labels.to_vec(),
                ..UserPermission::allow(name)
            })
            .collect(),
        is_sso_sign_in_awaited: false,
    }
}

/// The `authorization` value of a signed-in session of `user_id`.
pub fn bearer(user_id: &str) -> &'static str {
    let claims = UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    };
    let token = resolver().sign_user_jwt(&claims).unwrap_or_default();
    leak(format!("Bearer {token}"))
}

/// A schedule `name` of `project_id` as the in-memory store keeps it, its shifts as worked out
/// over any window: each of `shifts` someone's (their id, their name) from a start to an end.
pub fn schedule_segments(
    project_id: &str,
    schedule_id: Uuid,
    name: &str,
    shifts: &[(&str, &str, DateTime<Utc>, DateTime<Utc>)],
    last_modified_at: DateTime<Utc>,
) -> ScheduleSegments {
    let project = Uuid::parse_str(project_id).unwrap_or_default();
    ScheduleSegments {
        schedule_id: schedule_id.to_string(),
        schedule_name: name.to_string(),
        schedule_timezone: None,
        project_id: project_id.to_string(),
        shift_config_version: 0,
        last_modified_at,
        truncated: false,
        shifts: shifts
            .iter()
            .map(|(user_id, user_name, start, end)| MaterializedShift {
                project_id: project,
                schedule_id,
                schedule_name: name.to_string(),
                schedule_timezone: None,
                user_id: (*user_id).to_string(),
                user_name: (*user_name).to_string(),
                start: *start,
                end: *end,
                layer_id: None,
                layer_name: None,
                override_of: None,
                policy_variant_of: None,
                policies: Vec::new(),
                last_modified_at,
                shift_config_version: 0,
            })
            .collect(),
        envelope: Vec::new(),
        envelope_truncated: false,
    }
}

/// A project owner's session in `project_id`.
pub fn user_headers<'a>(user_id: &'a str, project_id: &'a str) -> Vec<(&'a str, &'a str)> {
    member_headers(user_id, project_id, "ProjectOwner")
}

/// The session of a member of `project_id` holding `perms` (comma-separated).
pub fn member_headers<'a>(
    user_id: &'a str,
    project_id: &'a str,
    perms: &'a str,
) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    resolver().set_user_tenant_permissions(user_id, project_id, rows(perms, &[]), Vec::new());
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// The session of a member of `project_id` whose `perms` reach only records
/// with a label.
pub fn labelled_member_headers<'a>(
    user_id: &'a str,
    project_id: &'a str,
    perms: &'a str,
) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    let labels = [Uuid::new_v4().to_string()];
    resolver().set_user_tenant_permissions(user_id, project_id, rows(perms, &labels), Vec::new());
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// The session of a member of `project_id` holding each of `grants`: a permission, and the
/// labels it reaches only records of (none: every record).
pub fn member_with_grants<'a>(
    user_id: &'a str,
    project_id: &'a str,
    grants: &[(&str, &[String])],
) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    let permissions = UserTenantAccessPermission {
        permissions: grants
            .iter()
            .map(|(name, labels)| UserPermission {
                label_ids: labels.to_vec(),
                ..UserPermission::allow(*name)
            })
            .collect(),
        is_sso_sign_in_awaited: false,
    };
    resolver().set_user_tenant_permissions(user_id, project_id, permissions, Vec::new());
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// Shared auth resolver used by `router()`.
pub fn auth_resolver() -> Arc<InMemoryAuthResolver> {
    resolver()
}

/// The session of a member of `project_id` holding `allow_perms` and blocked by a team from
/// `blocked_perms`.
pub fn member_with_blocked_headers<'a>(
    user_id: &'a str,
    project_id: &'a str,
    allow_perms: &'a str,
    blocked_perms: &'a str,
) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    let mut permissions = rows(allow_perms, &[]).permissions;
    for name in blocked_perms
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        permissions.push(UserPermission {
            is_block_permission: true,
            ..UserPermission::allow(name)
        });
    }
    resolver().set_user_tenant_permissions(
        user_id,
        project_id,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// An MCP OAuth delegation token for `user_id` in `project_id`, read-only when `!can_write`.
pub fn mcp_member_headers(
    user_id: &str,
    project_id: &str,
    perms: &str,
    can_write: bool,
) -> Vec<(&'static str, &'static str)> {
    register_project(project_id);
    resolver().set_user_tenant_permissions(user_id, project_id, rows(perms, &[]), Vec::new());
    let token = leak(format!("mcp-test-{}", Uuid::new_v4()));
    resolver().add_mcp_token(
        token,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "test-mcp-client".to_string(),
            client_name: "Test MCP Client".to_string(),
            user_id: user_id.to_string(),
            project_id: project_id.to_string(),
            can_write,
        },
    );
    vec![(HEADER_MCP_DELEGATION, token)]
}

/// A signed-in session naming `project_id`, of someone who is not its member.
pub fn outsider_headers<'a>(user_id: &'a str, project_id: &'a str) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// A project API key of `project_id` with every permission of its owner.
pub fn api_key_headers(project_id: &str) -> Vec<(&str, &str)> {
    project_api_key_headers(project_id, false)
}

/// A project API key of `project_id`, read-only when `is_read_only`.
pub fn project_api_key_headers(project_id: &str, is_read_only: bool) -> Vec<(&str, &str)> {
    let id = Uuid::new_v4().to_string();
    let owner = rows("ProjectOwner", &[]).permissions;
    api_key_holding(project_id, &id, owner, is_read_only)
}

/// The project API key `api_key_id` of `project_id`, holding `permissions`, read-only when
/// `is_read_only`.
pub fn api_key_holding<'a>(
    project_id: &'a str,
    api_key_id: &str,
    permissions: Vec<UserPermission>,
    is_read_only: bool,
) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    let key = Uuid::new_v4();
    resolver().add_project_api_key(
        key,
        project_id,
        api_key_id,
        "Test API key",
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
        is_read_only,
    );
    vec![("apikey", leak(key.to_string())), ("tenantid", project_id)]
}

/// The instance's master API key, naming `project_id`.
pub fn master_api_key_headers(project_id: &str) -> Vec<(&str, &str)> {
    static KEY: OnceLock<Uuid> = OnceLock::new();
    let key = *KEY.get_or_init(Uuid::new_v4);
    resolver().set_master_api_key(key, Some(Uuid::new_v4().to_string()));
    register_project(project_id);
    vec![("apikey", leak(key.to_string())), ("tenantid", project_id)]
}

/// A store a test can script: its playbook-run reads take the next
/// scripted answer before they read the store, so a test can hand a
/// handler a copy that is already out of date - what a decision or an undo
/// that loses a race to another one reads - and any of its methods can be
/// made to fail, as a database that cannot be reached fails.
#[derive(Debug, Default)]
pub struct ScriptedStore {
    pub inner: Arc<InMemoryPlatformStore>,
    reads: parking_lot::Mutex<VecDeque<Option<SecurityPlaybookRunRecord>>>,
    failing: parking_lot::Mutex<HashSet<&'static str>>,
}

impl ScriptedStore {
    pub fn script(&self, reads: impl IntoIterator<Item = Option<SecurityPlaybookRunRecord>>) {
        self.reads.lock().extend(reads);
    }

    /// From now on, `method` fails as an unreachable database does.
    pub fn fail(&self, method: &'static str) {
        self.failing.lock().insert(method);
    }

    /// Every method answers again.
    pub fn heal(&self) {
        self.failing.lock().clear();
    }

    fn gate(&self, method: &'static str) -> StoreResult<()> {
        if self.failing.lock().contains(method) {
            return Err(PlatformError::ServiceUnavailable {
                message: format!("{method} could not reach the database."),
                retry_after_secs: None,
            });
        }
        Ok(())
    }
}

#[async_trait]
impl PlatformStore for ScriptedStore {
    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>> {
        self.gate("get_slo")?;
        self.inner.get_slo(project_id, slo_id).await
    }

    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>> {
        self.gate("list_slos")?;
        self.inner.list_slos(project_id).await
    }

    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>> {
        self.gate("list_burn_rate_rules")?;
        self.inner.list_burn_rate_rules(slo_id).await
    }

    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()> {
        self.gate("add_burn_rate_rules")?;
        self.inner.add_burn_rate_rules(rules).await
    }

    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>> {
        self.gate("list_policy_tiers")?;
        self.inner.list_policy_tiers(slo_id).await
    }

    async fn add_policy_tiers(
        &self,
        tiers: Vec<SloErrorBudgetPolicyTierRecord>,
    ) -> StoreResult<()> {
        self.gate("add_policy_tiers")?;
        self.inner.add_policy_tiers(tiers).await
    }

    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent> {
        self.gate("status_page_content")?;
        self.inner.status_page_content(status_page_id).await
    }

    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>> {
        self.gate("find_status_page_domains")?;
        self.inner.find_status_page_domains(status_page_id).await
    }

    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool> {
        self.gate("has_verified_status_page_custom_domain")?;
        self.inner
            .has_verified_status_page_custom_domain(status_page_id, normalized_host)
            .await
    }

    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
        include_image_files: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>> {
        self.gate("get_status_page_master_page")?;
        self.inner
            .get_status_page_master_page(
                status_page_id,
                include_customizations,
                include_image_files,
            )
            .await
    }

    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>> {
        self.gate("find_acme_challenge")?;
        self.inner.find_acme_challenge(token).await
    }

    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>> {
        self.gate("find_status_page_badge")?;
        self.inner.find_status_page_badge(status_page_id).await
    }

    async fn read_content(
        &self,
        read: &ou_domain_platform::node_rows::ContentRead,
    ) -> StoreResult<Vec<ou_domain_platform::node_rows::NodeRow>> {
        self.gate("read_content")?;
        self.inner.read_content(read).await
    }

    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>> {
        self.gate("find_attachment_holder")?;
        self.inner.find_attachment_holder(owner, id).await
    }

    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        self.gate("get_file")?;
        self.inner.get_file(file_id).await
    }

    async fn images_of(
        &self,
        owner: ImageOwner,
        owner_id: &str,
        names: &[&str],
    ) -> StoreResult<BTreeMap<String, StoredFile>> {
        self.gate("images_of")?;
        self.inner.images_of(owner, owner_id, names).await
    }

    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>> {
        self.gate("find_status_page")?;
        self.inner.find_status_page(id_or_domain).await
    }

    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>> {
        self.gate("get_subscriber")?;
        self.inner.get_subscriber(subscriber_id).await
    }

    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>> {
        self.gate("list_subscribers")?;
        self.inner.list_subscribers(status_page_id).await
    }

    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()> {
        self.gate("upsert_subscriber")?;
        self.inner.upsert_subscriber(subscriber).await
    }

    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>> {
        self.gate("get_scheduled_maintenance")?;
        self.inner.get_scheduled_maintenance(project_id, id).await
    }

    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>> {
        self.gate("list_scheduled_maintenances")?;
        self.inner.list_scheduled_maintenances(project_id).await
    }

    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>> {
        self.gate("find_form_by_share_key")?;
        self.inner.find_form_by_share_key(share_key).await
    }

    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>> {
        self.gate("find_form_by_custom_domain")?;
        self.inner.find_form_by_custom_domain(domain).await
    }

    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>> {
        self.gate("get_form")?;
        self.inner.get_form(form_id).await
    }

    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>> {
        self.gate("get_follow_up")?;
        self.inner.get_follow_up(record_type, record_id).await
    }

    async fn create_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
        self.gate("create_follow_up")?;
        self.inner.create_follow_up(record).await
    }

    async fn add_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        self.gate("add_follow_up_follower")?;
        self.inner.add_follow_up_follower(detail, follower).await
    }

    async fn remove_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        self.gate("remove_follow_up_follower")?;
        self.inner.remove_follow_up_follower(detail, follower).await
    }

    async fn add_follow_up_message(
        &self,
        detail: &FormFollowUpDetail,
        message: &Value,
    ) -> StoreResult<()> {
        self.gate("add_follow_up_message")?;
        self.inner.add_follow_up_message(detail, message).await
    }

    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()> {
        self.gate("set_follow_up_follower_token")?;
        self.inner
            .set_follow_up_follower_token(follower_id, access_token)
            .await
    }

    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<ou_domain_platform::state::FormFollowUpDetail>> {
        self.gate("find_form_follow_up_by_id")?;
        self.inner
            .find_form_follow_up_by_id(form_id, submission_or_record_id)
            .await
    }

    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<
        Option<(
            ou_domain_platform::state::FormFollowUpDetail,
            ou_domain_platform::state::FormFollowerRecord,
        )>,
    > {
        self.gate("find_form_follow_up_by_follower")?;
        self.inner
            .find_form_follow_up_by_follower(form_id, follower_id)
            .await
    }

    async fn list_requests_of_visitor(
        &self,
        form_id: &str,
        email: &str,
        all: bool,
    ) -> StoreResult<Vec<ou_domain_platform::state::VisitorRequest>> {
        self.gate("list_requests_of_visitor")?;
        self.inner
            .list_requests_of_visitor(form_id, email, all)
            .await
    }

    async fn get_form_security_settings(
        &self,
        form_id: &str,
    ) -> StoreResult<ou_domain_platform::state::FormSecuritySettings> {
        self.gate("get_form_security_settings")?;
        self.inner.get_form_security_settings(form_id).await
    }

    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: chrono::DateTime<chrono::Utc>,
    ) -> StoreResult<Option<ou_domain_platform::state::ActiveFormPrivateUserSession>> {
        self.gate("find_active_form_private_user_session")?;
        self.inner
            .find_active_form_private_user_session(
                form_id,
                session_id,
                private_user_id,
                require_sso_for_login,
                now,
            )
            .await
    }

    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>> {
        self.gate("get_security_case")?;
        self.inner.get_security_case(project_id, case_id).await
    }

    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>> {
        self.gate("list_security_cases")?;
        self.inner.list_security_cases(project_id).await
    }

    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()> {
        self.gate("upsert_security_case")?;
        self.inner.upsert_security_case(record).await
    }

    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>> {
        self.gate("get_playbook_run")?;
        let scripted = self.reads.lock().pop_front();
        match scripted {
            Some(read) => Ok(read),
            None => self.inner.get_playbook_run(project_id, run_id).await,
        }
    }

    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool> {
        self.gate("cas_playbook_run")?;
        self.inner
            .cas_playbook_run(expected_version, expected_status, updated)
            .await
    }

    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()> {
        self.gate("upsert_playbook_run")?;
        self.inner.upsert_playbook_run(record).await
    }

    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>> {
        self.gate("get_blocklist_feed")?;
        self.inner.get_blocklist_feed(feed_id).await
    }

    async fn hold_blocklist_feed_to_protections(
        &self,
        feed: SecurityBlocklistFeedRecord,
    ) -> StoreResult<SecurityBlocklistFeedRecord> {
        self.gate("hold_blocklist_feed_to_protections")?;
        self.inner.hold_blocklist_feed_to_protections(feed).await
    }

    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()> {
        self.gate("upsert_blocklist_feed")?;
        self.inner.upsert_blocklist_feed(record).await
    }

    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        self.gate("record_blocklist_feed_fetch")?;
        self.inner
            .record_blocklist_feed_fetch(feed_id, fetched_at)
            .await
    }

    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>> {
        self.gate("get_data_source")?;
        self.inner.get_data_source(project_id, id).await
    }

    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>> {
        self.gate("find_dashboard")?;
        self.inner.find_dashboard(id_or_domain).await
    }

    async fn update_status_page_master_password(
        &self,
        status_page_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        self.gate("update_status_page_master_password")?;
        self.inner
            .update_status_page_master_password(status_page_id, secret)
            .await
    }

    async fn update_dashboard_master_password(
        &self,
        dashboard_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        self.gate("update_dashboard_master_password")?;
        self.inner
            .update_dashboard_master_password(dashboard_id, secret)
            .await
    }

    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>> {
        self.gate("find_calendar_feed_by_token_hash")?;
        self.inner
            .find_calendar_feed_by_token_hash(kind, token_hash)
            .await
    }

    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>> {
        self.gate("find_calendar_feed_by_scope")?;
        self.inner
            .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
            .await
    }

    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()> {
        self.gate("upsert_calendar_feed")?;
        self.inner.upsert_calendar_feed(feed).await
    }

    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()> {
        self.gate("record_calendar_feed_fetch")?;
        self.inner.record_calendar_feed_fetch(fetched).await
    }

    async fn list_member_project_ids(&self, user_id: &str) -> StoreResult<Vec<String>> {
        self.gate("list_member_project_ids")?;
        self.inner.list_member_project_ids(user_id).await
    }

    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>> {
        self.gate("list_user_shift_schedules")?;
        self.inner
            .list_user_shift_schedules(user_id, project_ids, window_start, window_end)
            .await
    }

    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts> {
        self.gate("read_calendar_feed_facts")?;
        self.inner
            .read_calendar_feed_facts(feed, schedule_filter, window_start, window_end)
            .await
    }

    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>> {
        self.gate("materialize_calendar_schedules")?;
        self.inner
            .materialize_calendar_schedules(project_id, schedules, window_start, window_end, now)
            .await
    }

    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>> {
        self.gate("read_project_name")?;
        self.inner.read_project_name(project_id).await
    }

    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData> {
        self.gate("read_team_maintenance_calendar")?;
        self.inner
            .read_team_maintenance_calendar(project_id, window_start, window_end)
            .await
    }

    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>> {
        self.gate("find_short_link")?;
        self.inner.find_short_link(short_id).await
    }

    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()> {
        self.gate("delete_short_link")?;
        self.inner.delete_short_link(short_id).await
    }

    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.gate("topology_service_map")?;
        self.inner
            .topology_service_map(project_id, range_start, generated_at)
            .await
    }

    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.gate("topology_infrastructure")?;
        self.inner
            .topology_infrastructure(project_id, range_start, generated_at)
            .await
    }

    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.gate("topology_collection_page")?;
        self.inner
            .topology_collection_page(project_id, req, generated_at)
            .await
    }

    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.gate("topology_collection_search")?;
        self.inner
            .topology_collection_search(project_id, req, generated_at)
            .await
    }

    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.gate("topology_entity")?;
        self.inner
            .topology_entity(project_id, req, generated_at)
            .await
    }

    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.gate("topology_entity_connections")?;
        self.inner
            .topology_entity_connections(project_id, req, generated_at)
            .await
    }

    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.gate("topology_entity_all_time")?;
        self.inner
            .topology_entity_all_time(project_id, req, generated_at)
            .await
    }

    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        self.gate("topology_entity_all_time_connections")?;
        self.inner
            .topology_entity_all_time_connections(project_id, req, generated_at)
            .await
    }
}

pub fn state_over(store: Arc<ScriptedStore>) -> Arc<PlatformDomainState> {
    Arc::new(PlatformDomainState::with_components(
        PlatformConfig::default(),
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ))
}

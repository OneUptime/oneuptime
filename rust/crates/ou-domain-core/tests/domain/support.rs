//! The world every behaviour test starts from: one project with an owner, a
//! member and a master administrator in it, somebody who belongs to no
//! project, the credentials that reach it, a clock the test moves by hand, and
//! a request helper that answers with status, headers and body.

pub use crate::twin::{session_of, TwinStore};
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::AuthResolver;
use ou_base_api::{
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
    HEADER_MCP_DELEGATION, HEADER_PROJECT_ID,
};
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::{generate_password_salt, hash_password};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::{
    build_router, master_api_key_hash, CoreDomainConfig, CoreDomainState, CoreStore,
    GlobalConfigState, NotificationChannelRecord, ProjectRecord, TeamMemberRecord, TeamRecord,
    UserRecord, VerificationChannelKind,
};
pub use ou_domain_core::{
    ChannelStore, GlobalConfigStore, MonitorStore, NetworkInventoryStore, ProjectStore,
    SettingsStore, UserStore,
};
use ou_security::ManualClock;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;
pub type TestResult = Res<()>;

pub const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
pub const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
pub const UNKNOWN_PROJECT: &str = "33333333-3333-4333-8333-333333333333";

pub const MASTER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
pub const OWNER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
pub const MEMBER: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
pub const OUTSIDER: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

pub const OWNERS_TEAM: &str = "0e000000-0000-4000-8000-000000000001";
pub const OWNER_MEMBERSHIP: &str = "0e000000-0000-4000-8000-000000000002";
pub const MEMBER_MEMBERSHIP: &str = "0e000000-0000-4000-8000-000000000003";

/// A project API key for `PROJECT` holding `ProjectOwner`.
pub const API_KEY: &str = "0a000000-0000-4000-8000-000000000001";
pub const API_KEY_ID: &str = "0a000000-0000-4000-8000-0000000000a1";
/// A read-only project API key for `PROJECT` holding `ProjectOwner`.
pub const READ_ONLY_API_KEY: &str = "0a000000-0000-4000-8000-000000000002";
/// The instance's master API key, which names no user.
pub const MASTER_API_KEY: &str = "0a000000-0000-4000-8000-000000000003";
/// A project API key for `PROJECT` holding only `Viewer`.
pub const VIEWER_API_KEY: &str = "0a000000-0000-4000-8000-000000000004";
/// An MCP delegation token for `OWNER` in `PROJECT` whose grant cannot write.
pub const MCP_READ_ONLY_TOKEN: &str = "mcp-read-only-token";

/// The password `Fixture::confirm_master` gives the master administrator.
pub const MASTER_PASSWORD: &str = "a master admin's own passphrase";
/// The owner's password, set by [`Fixture::confirm_owner`].
pub const OWNER_PASSWORD: &str = "a project owner's own passphrase";

/// 2026-01-01T00:00:00Z, where every fixture's clock starts.
pub const START_MS: u64 = 1_767_225_600_000;

pub struct Fixture {
    pub app: Router,
    pub store: Arc<TwinStore>,
    pub resolver: Arc<InMemoryAuthResolver>,
    pub clock: Arc<ManualClock>,
    pub state: Arc<CoreDomainState>,
    pub master: String,
    pub owner: String,
    pub member: String,
    pub outsider: String,
}

impl Fixture {
    /// The default configuration, with nothing changed.
    pub fn new() -> Res<Self> {
        Self::build(CoreDomainConfig::default(), |_| {})
    }

    /// The default world as a OneUptime server mounts it
    /// ([`CoreDomainState::with_refusing_providers`]), keeping what it keeps
    /// a while in a cache of its own.
    pub fn on_server() -> Res<Self> {
        Self::on_server_with(
            CoreDomainConfig::default(),
            Arc::new(LocalCacheBackend::new(10_000)),
        )
    }

    /// The world under `config` as a OneUptime server mounts it: what it has
    /// no port of yet refuses, and what it keeps a while - prompts'
    /// challenges, confirmations, attempt counts, monitor locks - it keeps in
    /// `cache`. Its state reads the system clock, not the fixture's.
    pub fn on_server_with<C>(config: CoreDomainConfig, cache: Arc<C>) -> Res<Self>
    where
        C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
    {
        Self::build(config, |state| {
            let config = state.config.clone();
            let auth: Arc<dyn AuthResolver> = Arc::clone(&state.auth);
            let store: Arc<dyn CoreStore> = Arc::clone(&state.store);
            *state = CoreDomainState::with_refusing_providers(
                config,
                auth,
                store,
                cache,
                &EnvSource::new(),
            );
        })
    }

    /// The default world under `config`, with `customize` given the state
    /// (its providers, say) before the router is built from it.
    pub fn build(
        config: CoreDomainConfig,
        customize: impl FnOnce(&mut CoreDomainState),
    ) -> Res<Self> {
        let resolver = Arc::new(InMemoryAuthResolver::new("domain-core-test-jwt-secret"));
        for project in [PROJECT, OTHER_PROJECT] {
            resolver.add_project(ProjectAuthState {
                project_id: project.to_string(),
                is_blocked: false,
                current_plan: Some(PlanType::Enterprise),
                is_subscription_unpaid: false,
                requires_sso: false,
            });
        }
        for user in [MASTER, OWNER, MEMBER, OUTSIDER] {
            resolver.set_user_global_permissions(
                user,
                UserGlobalAccessPermission {
                    project_ids: if user == OUTSIDER {
                        Vec::new()
                    } else {
                        vec![PROJECT.to_string()]
                    },
                    global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
                },
            );
        }
        grant(&resolver, OWNER, PROJECT, &["ProjectOwner"]);
        grant(&resolver, MEMBER, PROJECT, &["ProjectMember"]);
        resolver.add_project_api_key(
            Uuid::parse_str(API_KEY)?,
            PROJECT,
            API_KEY_ID,
            "Automation",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        resolver.add_project_api_key(
            Uuid::parse_str(READ_ONLY_API_KEY)?,
            PROJECT,
            "0a000000-0000-4000-8000-0000000000a2",
            "Read only",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            true,
        );
        resolver.add_project_api_key(
            Uuid::parse_str(VIEWER_API_KEY)?,
            PROJECT,
            "0a000000-0000-4000-8000-0000000000a4",
            "Dashboards",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("Viewer")],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        // Node lets the master API key act as the instance's master admin, and refuses it while
        // there is none (`ProjectMiddleware.getMasterAdminUser`).
        resolver.set_master_api_key(Uuid::parse_str(MASTER_API_KEY)?, Some(MASTER.to_string()));
        resolver.set_mcp_oauth_enabled(true);
        resolver.add_mcp_token(
            MCP_READ_ONLY_TOKEN,
            McpDelegationClaims {
                grant_id: "0b000000-0000-4000-8000-000000000001".to_string(),
                client_id: "mcp-client".to_string(),
                client_name: "Read-only MCP client".to_string(),
                user_id: OWNER.to_string(),
                project_id: PROJECT.to_string(),
                can_write: false,
            },
        );

        let master = sign(&resolver, MASTER, true)?;
        let owner = sign(&resolver, OWNER, false)?;
        let member = sign(&resolver, MEMBER, false)?;
        let outsider = sign(&resolver, OUTSIDER, false)?;

        let store = Arc::new(TwinStore::new(crate::ON_POSTGRES));
        // The master API key the resolver knows is the one the server keeps.
        store.insert_global_config(GlobalConfigState {
            master_api_key_hash: Some(master_api_key_hash(
                MASTER_API_KEY,
                &config.encryption_secret,
            )),
            is_master_api_key_enabled: true,
            telegram_bot_username: Some("OneUptimeTestBot".to_string()),
            ..GlobalConfigState::default()
        });
        store.insert_project(ProjectRecord::new(PROJECT, "Acme Prod"));
        store.insert_project(ProjectRecord::new(OTHER_PROJECT, "Other Co"));
        store.insert_team(TeamRecord {
            id: OWNERS_TEAM.to_string(),
            project_id: PROJECT.to_string(),
            name: "Owners".to_string(),
            should_have_at_least_one_member: true,
        });
        store.insert_team_member(membership(
            OWNER_MEMBERSHIP,
            OWNERS_TEAM,
            OWNER,
            "owner@acme.test",
        ));
        store.insert_team_member(membership(
            MEMBER_MEMBERSHIP,
            OWNERS_TEAM,
            MEMBER,
            "member@acme.test",
        ));
        let mut master_user = UserRecord::new(MASTER, "master@oneuptime.test", "Mara Master");
        master_user.is_master_admin = true;
        store.insert_user(master_user);
        store.insert_user(UserRecord::new(OWNER, "owner@acme.test", "Olive Owner"));
        store.insert_user(UserRecord::new(MEMBER, "member@acme.test", "Milo Member"));
        store.insert_user(UserRecord::new(
            OUTSIDER,
            "outsider@else.test",
            "Otto Outsider",
        ));

        let clock = Arc::new(ManualClock::new(START_MS));
        let mut state = CoreDomainState::with_in_memory_providers(
            config,
            Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        state.set_clock(Arc::clone(&clock) as Arc<dyn ou_security::Clock>);
        customize(&mut state);
        let state = Arc::new(state);
        let app = build_router(Arc::clone(&state));

        Ok(Self {
            app,
            store,
            resolver,
            clock,
            state,
            master,
            owner,
            member,
            outsider,
        })
    }

    pub fn get(&self, uri: &str) -> Call<'_> {
        Call::new(self, Method::GET, uri)
    }

    pub fn post(&self, uri: &str) -> Call<'_> {
        Call::new(self, Method::POST, uri)
    }

    pub fn put(&self, uri: &str) -> Call<'_> {
        Call::new(self, Method::PUT, uri)
    }

    pub fn delete(&self, uri: &str) -> Call<'_> {
        Call::new(self, Method::DELETE, uri)
    }

    /// The clock's reading, as the handlers see it.
    pub fn now_ms(&self) -> i64 {
        self.state.now_ms()
    }

    /// Moves the clock on by `ms`.
    /// Gives `MEMBER` exactly `permissions` in `PROJECT`.
    pub fn make_member(&self, permissions: &[&str]) {
        grant(&self.resolver, MEMBER, PROJECT, permissions);
    }

    /// Gives `MEMBER` exactly these permission rows in `PROJECT`.
    pub fn make_member_rows(&self, rows: Vec<UserPermission>) {
        grant_rows(&self.resolver, MEMBER, PROJECT, rows);
    }

    pub fn advance_ms(&self, ms: u64) {
        self.clock.advance_ms(ms);
    }

    /// The server requires two-factor authentication of its master admins
    /// (`GlobalConfig.requireTwoFactorAuthForMasterAdmins`).
    pub async fn require_two_factor_of_master_admins(&self) -> TestResult {
        let mut config = self.store.get_global_config().await?;
        config.require_two_factor_auth_for_master_admins = true;
        self.store.set_global_config(config).await?;
        Ok(())
    }

    /// The master administrator, given `MASTER_PASSWORD`, confirms it's them
    /// in their session, as a master admin's changes to somebody's sign-in
    /// ask first.
    pub async fn confirm_master(&self) -> TestResult {
        let mut master = self.store.get_user(MASTER).await?.ok_or("no master")?;
        let salt = generate_password_salt();
        let secret = &self.state.config.encryption_secret;
        master.password_hash = Some(hash_password(MASTER_PASSWORD, &salt, secret)?);
        master.password_salt = Some(salt);
        self.store.upsert_user(master).await?;
        self.post("/api/user/reauthentication")
            .by_master()
            .json(json!({ "password": MASTER_PASSWORD }))
            .send()
            .await?
            .assert_ok();
        Ok(())
    }

    /// The project owner, given `OWNER_PASSWORD`, confirms it's them in their session,
    /// as a clear of their people's sign-in settings asks first.
    pub async fn confirm_owner(&self) -> TestResult {
        let mut owner = self.store.get_user(OWNER).await?.ok_or("no owner")?;
        let salt = generate_password_salt();
        let secret = &self.state.config.encryption_secret;
        owner.password_hash = Some(hash_password(OWNER_PASSWORD, &salt, secret)?);
        owner.password_salt = Some(salt);
        self.store.upsert_user(owner).await?;
        self.post("/api/user/reauthentication")
            .by_owner()
            .json(json!({ "password": OWNER_PASSWORD }))
            .send()
            .await?
            .assert_ok();
        Ok(())
    }
}

/// Gives `user` exactly `permissions` in `project`.
pub fn grant(resolver: &InMemoryAuthResolver, user: &str, project: &str, permissions: &[&str]) {
    grant_rows(
        resolver,
        user,
        project,
        permissions
            .iter()
            .map(|p| UserPermission::allow(*p))
            .collect(),
    );
}

/// Gives `user` exactly these permission rows in `project`.
pub fn grant_rows(
    resolver: &InMemoryAuthResolver,
    user: &str,
    project: &str,
    rows: Vec<UserPermission>,
) {
    resolver.set_user_tenant_permissions(
        user,
        project,
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
}

/// A session token for `user`.
pub fn sign(resolver: &InMemoryAuthResolver, user: &str, is_master_admin: bool) -> Res<String> {
    Ok(resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user.to_string(),
        session_id: Some(session_of(user)),
        is_master_admin,
        exp: None,
    })?)
}

/// An accepted membership of `team` in `PROJECT`.
pub fn membership(id: &str, team: &str, user: &str, email: &str) -> TeamMemberRecord {
    TeamMemberRecord {
        id: id.to_string(),
        project_id: PROJECT.to_string(),
        team_id: team.to_string(),
        user_id: Some(user.to_string()),
        email: email.to_string(),
        name: email.split('@').next().unwrap_or_default().to_string(),
        has_accepted_invitation: true,
        has_signed_up: true,
        invitation_email_sent: true,
        invitation_token: format!("invite-{id}"),
    }
}

/// An unverified channel row of `kind` belonging to `user` in `PROJECT`,
/// with no code issued on it.
pub fn channel(kind: VerificationChannelKind, id: &str, user: &str) -> NotificationChannelRecord {
    NotificationChannelRecord {
        id: id.to_string(),
        kind,
        project_id: PROJECT.to_string(),
        user_id: user.to_string(),
        address: "+15551230100".to_string(),
        is_verified: false,
        is_added_by_admin: false,
        verification_code_digest: None,
        verification_code_expires_at_ms: None,
        verification_failed_attempts: 0,
        verification_code_sent_at_ms: None,
        last_send_error: None,
        referenced_by_rules_count: 0,
    }
}

pub struct Call<'a> {
    fx: &'a Fixture,
    method: Method,
    uri: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    peer: Option<SocketAddr>,
}

impl<'a> Call<'a> {
    fn new(fx: &'a Fixture, method: Method, uri: &str) -> Self {
        Self {
            fx,
            method,
            uri: uri.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            peer: None,
        }
    }

    /// From the transport peer `peer`, as a server with connect info sees it.
    pub fn via_peer(mut self, peer: SocketAddr) -> Self {
        self.peer = Some(peer);
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn bearer(self, token: &str) -> Self {
        self.header("authorization", &format!("Bearer {token}"))
    }

    pub fn project(self, project: &str) -> Self {
        self.header(HEADER_PROJECT_ID, project)
    }

    /// Signed in as the master administrator, in `PROJECT`.
    pub fn by_master(self) -> Self {
        let token = self.fx.master.clone();
        self.bearer(&token).project(PROJECT)
    }

    /// Signed in as `PROJECT`'s owner, in `PROJECT`.
    pub fn by_owner(self) -> Self {
        let token = self.fx.owner.clone();
        self.bearer(&token).project(PROJECT)
    }

    /// Signed in as a plain member of `PROJECT`, in `PROJECT`.
    pub fn by_member(self) -> Self {
        let token = self.fx.member.clone();
        self.bearer(&token).project(PROJECT)
    }

    /// Signed in as somebody who is in no project, asking about `PROJECT`.
    pub fn by_outsider(self) -> Self {
        let token = self.fx.outsider.clone();
        self.bearer(&token).project(PROJECT)
    }

    /// With `PROJECT`'s owner-level API key.
    pub fn with_api_key(self) -> Self {
        self.header("apikey", API_KEY)
    }

    /// With `PROJECT`'s API key that holds only `Viewer`.
    pub fn with_viewer_api_key(self) -> Self {
        self.header("apikey", VIEWER_API_KEY)
    }

    /// With `PROJECT`'s read-only API key.
    pub fn with_read_only_api_key(self) -> Self {
        self.header("apikey", READ_ONLY_API_KEY)
    }

    /// With the instance's master API key, which names no user.
    pub fn with_master_api_key(self) -> Self {
        self.header("apikey", MASTER_API_KEY)
    }

    /// Through an MCP client whose grant for `OWNER` cannot write.
    pub fn through_read_only_mcp(self) -> Self {
        self.header(HEADER_MCP_DELEGATION, MCP_READ_ONLY_TOKEN)
    }

    pub fn json(mut self, value: Value) -> Self {
        self.headers
            .push(("content-type".to_string(), "application/json".to_string()));
        self.body = value.to_string().into_bytes();
        self
    }

    pub fn raw(mut self, bytes: &[u8]) -> Self {
        self.body = bytes.to_vec();
        self
    }

    pub async fn send(self) -> Res<Reply> {
        let mut builder = Request::builder().method(self.method).uri(self.uri);
        for (name, value) in &self.headers {
            builder = builder.header(name.as_str(), value.as_bytes());
        }
        let mut request = builder.body(Body::from(self.body))?;
        if let Some(peer) = self.peer {
            request.extensions_mut().insert(ConnectInfo(peer));
        }
        let response = self.fx.app.clone().oneshot(request).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(Reply {
            status,
            headers,
            bytes,
            json,
        })
    }
}

#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub bytes: Bytes,
    pub json: Value,
}

impl Reply {
    /// The error message of an error answer, in whichever of its two fields it is.
    pub fn message(&self) -> &str {
        let said = self.json.get("message").or_else(|| self.json.get("error"));
        said.and_then(Value::as_str).unwrap_or_default()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// Asserts the answer is `status` and says `message`.
    #[track_caller]
    pub fn assert_error(&self, status: StatusCode, message: &str) {
        assert_eq!(
            (self.status, self.message()),
            (status, message),
            "body: {}",
            self.json
        );
    }

    /// Asserts the answer is a 429 that says `message`, and in `Retry-After` how many seconds to
    /// wait: as many as `wait` allows.
    #[track_caller]
    pub fn assert_refused_for(&self, wait: RangeInclusive<u64>, message: &str) {
        self.assert_error(StatusCode::TOO_MANY_REQUESTS, message);
        let told = self.header("retry-after").map(str::parse::<u64>);
        assert!(
            matches!(&told, Some(Ok(told)) if wait.contains(told)),
            "Retry-After: {told:?}"
        );
    }

    /// Asserts the answer is a 200.
    #[track_caller]
    pub fn assert_ok(&self) {
        assert_eq!(self.status, StatusCode::OK, "body: {}", self.json);
    }
}

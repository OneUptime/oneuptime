//! `PgRealtimeAuthProvider` over each set of stores: in memory, and over Node's tables in a
//! database of this file's own (skipped where no PostgreSQL is set up for tests). Every
//! scenario runs on both, and must pass on both.

use async_trait::async_trait;
use http::{HeaderMap, HeaderValue};
use ou_auth::crypto_tokens::{JsonWebToken, TokenSigningKey, UserSessionClaims};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::store::{IdentityStore, InMemoryIdentityStore, UserRecord};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, ResolvedApiKey,
    SsoCheckStatus, UserSessionClaims as ApiSessionClaims,
};
use ou_db_pg::{
    find_table, DbError, InMemoryPgExecutor, InteractionProps, NoopPgHooks, PgExecutor, PgRow,
    PgService, PgServiceConfig, PlanType, RbacEngine, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_realtime::*;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_provider_and_a_handshake_print_no_credential() -> TestResult {
    let world = World::new(Backend::Memory)
        .await?
        .ok_or("the in-memory stores are always there")?;
    let printed = format!("{:?}", world.provider);
    assert!(printed.contains("PgRealtimeAuthProvider") && printed.contains("signing_key"));

    let token = format!("tok{}", Uuid::new_v4().simple());
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::COOKIE,
        HeaderValue::from_str(&format!("user-token={token}"))?,
    );
    headers.insert(
        http::header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}"))?,
    );
    let printed = format!("{:?}", HandshakeCredentials::from_headers(&headers));
    assert!(!printed.contains(&token), "{printed}");
    assert!(printed.contains("has_bearer_token: true"), "{printed}");
    assert!(printed.contains("has_user_token_cookie: true"), "{printed}");
    Ok(())
}

/// What the live updates hear of who may do what is told to what they ask, before they ask it:
/// it keeps what it read for a while too.
#[tokio::test]
async fn each_change_of_access_is_told_to_the_resolver() -> TestResult {
    use ou_db_pg::AccessChange as Told;
    let world = World::new(Backend::Memory)
        .await?
        .ok_or("the in-memory stores are always there")?;
    let [user, project, session] = [(); 3].map(|()| Uuid::new_v4().to_string());
    let changes = [
        (
            AccessChange::PermissionsChanged {
                user_id: Some(user.clone()),
                project_id: Some(project.clone()),
            },
            Told::PermissionsChanged {
                user_id: Some(user.clone()),
                project_id: Some(project.clone()),
            },
        ),
        (
            AccessChange::AccountChanged {
                user_id: user.clone(),
            },
            Told::AccountChanged {
                user_id: user.clone(),
            },
        ),
        (
            AccessChange::SessionsEnded {
                user_id: Some(user.clone()),
                session_ids: Some(vec![session.clone()]),
            },
            Told::SessionsEnded {
                user_id: Some(user),
                session_ids: Some(vec![session]),
            },
        ),
        (
            AccessChange::SignInRulesChanged {
                project_id: Some(project.clone()),
            },
            Told::SignInRulesChanged {
                project_id: Some(project.clone()),
            },
        ),
        (
            AccessChange::ProjectBlockChanged {
                project_id: project.clone(),
            },
            Told::ProjectBlockChanged {
                project_id: project.clone(),
            },
        ),
        (
            AccessChange::SessionLengthsChanged,
            Told::SessionLengthsChanged,
        ),
        (
            AccessChange::ProjectUsageChanged {
                project_id: project.clone(),
            },
            Told::ProjectUsageChanged {
                project_id: project,
            },
        ),
        (AccessChange::MasterApiKeyChanged, Told::MasterApiKeyChanged),
        (AccessChange::AllAccessChanged, Told::AllAccessChanged),
    ];
    let mut expected = Vec::new();
    for (change, told) in changes {
        world.provider.access_changed(&change);
        expected.push(told);
    }
    assert_eq!(*world.resolver.told.lock(), expected);
    Ok(())
}

/// Runs each scenario over the in-memory stores, in a world of its own, and every scenario
/// over Node's tables in one database (made once: a database takes a while to make), one after
/// another, the last leaving the database out of reach.
macro_rules! scenarios {
    ($($name:ident),* $(,)?) => {
        $(
            mod $name {
                #[tokio::test]
                async fn in_memory() -> super::TestResult {
                    let world = super::World::new(super::Backend::Memory)
                        .await?
                        .ok_or("the in-memory stores are always there")?;
                    super::$name(&world).await
                }
            }
        )*

        #[tokio::test]
        async fn every_scenario_over_postgres() -> TestResult {
            let world = ou_testkit::or_skip!(World::new(Backend::Postgres).await?);
            $(
                $name(&world)
                    .await
                    .map_err(|e| format!("{}: {e}", stringify!($name)))?;
            )*
            Ok(())
        }
    };
}

scenarios!(
    a_member_joins_and_hears_what_they_read,
    labels_narrow_what_a_reader_hears,
    a_join_is_refused_as_node_refuses_it,
    a_project_is_asked_as_the_api_asks_it,
    the_model_a_page_listens_to_is_checked,
    a_master_admin_is_one_while_their_account_says_so,
    session_lengths_end_a_session,
    readers_are_what_the_api_reads_as,
    a_delete_is_told_to_whoever_read_the_record,
    a_postmortem_is_edited_by_whoever_may_change_its_note,
    a_private_incident_s_postmortem_is_edited_as_the_api_changes_it,
    what_ends_the_right_to_write_a_postmortem_ends_it_at_once,
    a_table_with_hooks_is_read_a_batch_at_a_time,
    billing_plan_and_unpaid_lockout_are_enforced_on_cloud,
    a_lookup_that_fails_is_an_error,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Memory,
    Postgres,
}

/// Where the records live.
enum Rows {
    Memory(Arc<InMemoryPgExecutor>),
    Postgres(PgPool),
}

/// The server's session lengths, as a test sets them.
#[derive(Debug, Default)]
struct FixedLengths {
    lengths: Mutex<Option<SessionLengths>>,
    is_down: AtomicBool,
}

#[async_trait]
impl SessionLengthsSource for FixedLengths {
    async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthProviderError> {
        if self.is_down.load(Ordering::SeqCst) {
            return Err(AuthProviderError(
                "the settings are out of reach".to_string(),
            ));
        }
        Ok(*self.lengths.lock())
    }
}

/// The in-memory resolver, whose lookups a test can make fail. It keeps what it was told of who
/// may do what.
struct FlakyResolver {
    inner: InMemoryAuthResolver,
    is_down: AtomicBool,
    told: Mutex<Vec<ou_db_pg::AccessChange>>,
}

impl FlakyResolver {
    fn check(&self) -> Result<(), DbError> {
        if self.is_down.load(Ordering::SeqCst) {
            return Err(DbError::Database(
                "the resolver is out of reach".to_string(),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl AuthResolver for FlakyResolver {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        self.inner.is_mcp_oauth_enabled().await
    }

    async fn is_enterprise_edition(&self) -> bool {
        self.inner.is_enterprise_edition().await
    }

    async fn verify_mcp_delegation(&self, raw_token: &str) -> Result<McpDelegationClaims, DbError> {
        self.inner.verify_mcp_delegation(raw_token).await
    }

    async fn resolve_api_key(&self, key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        self.inner.resolve_api_key(key_uuid).await
    }

    async fn resolve_user_session(&self, raw_token: &str) -> Result<ApiSessionClaims, DbError> {
        self.inner.resolve_user_session(raw_token).await
    }

    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError> {
        self.inner.is_user_blocked(user_id).await
    }

    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        self.check()?;
        self.inner.get_project(project_id).await
    }

    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        self.inner
            .check_project_sso(user_id, project_id, headers)
            .await
    }

    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        self.inner.get_user_global_permissions(user_id).await
    }

    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        self.inner
            .get_user_tenant_permissions(user_id, project_id)
            .await
    }

    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        self.inner.get_user_team_ids(user_id, project_id).await
    }

    fn access_changed(&self, change: &ou_db_pg::AccessChange) {
        self.told.lock().push(change.clone());
    }
}

/// A person, signed in once.
#[derive(Debug, Clone)]
struct Person {
    user_id: String,
    session_id: String,
}

/// What a test's provider reads: accounts and sessions, projects and permissions, records.
struct World {
    provider: Arc<PgRealtimeAuthProvider>,
    sources: RealtimeAuthSources,
    executor: Arc<dyn PgExecutor>,
    resolver: Arc<FlakyResolver>,
    clock: Arc<ManualRealtimeClock>,
    rows: Rows,
    _database: Option<TestPgDatabase>,
}

impl World {
    /// A world over `backend`'s stores; `None` where it has no PostgreSQL to run on.
    async fn new(backend: Backend) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let secret = format!("realtime-provider-{}", Uuid::new_v4());
        let config = AuthConfig::new("localhost", HttpProtocol::Http, secret);
        let (identities, executor, rows, database): (
            Arc<dyn IdentityStore>,
            Arc<dyn PgExecutor>,
            Rows,
            Option<TestPgDatabase>,
        ) = match backend {
            Backend::Memory => {
                let executor = Arc::new(InMemoryPgExecutor::new());
                (
                    Arc::new(InMemoryIdentityStore::new()),
                    executor.clone(),
                    Rows::Memory(executor),
                    None,
                )
            }
            Backend::Postgres => {
                let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
                    return Ok(None);
                };
                (
                    Arc::new(PgIdentityStore::new(pool.clone(), &config)),
                    Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                    Rows::Postgres(pool),
                    Some(database),
                )
            }
        };
        let resolver = Arc::new(FlakyResolver {
            inner: InMemoryAuthResolver::new(format!("unused-{}", Uuid::new_v4())),
            is_down: AtomicBool::new(false),
            told: Mutex::default(),
        });
        let sources = RealtimeAuthSources {
            signing_key: config.token_signing_key.clone(),
            identities,
            resolver: resolver.clone(),
            service: Arc::new(PgService::new(executor.clone(), PgServiceConfig::default())),
        };
        let clock = Arc::new(ManualRealtimeClock::new(now_ms()?));
        let provider =
            Arc::new(PgRealtimeAuthProvider::new(sources.clone()).with_clock(clock.clone()));
        Ok(Some(Self {
            provider,
            sources,
            executor,
            resolver,
            clock,
            rows,
            _database: database,
        }))
    }

    fn key(&self) -> &TokenSigningKey {
        &self.sources.signing_key
    }

    /// A project the resolver knows, standing as `edit` leaves it, with the rows an incident
    /// of it needs.
    async fn project(
        &self,
        edit: impl FnOnce(&mut ProjectAuthState),
    ) -> Result<String, Box<dyn std::error::Error>> {
        let project_id = Uuid::new_v4().to_string();
        let mut standing = ProjectAuthState {
            project_id: project_id.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        };
        edit(&mut standing);
        self.resolver.inner.add_project(standing);
        if let Rows::Postgres(pool) = &self.rows {
            let id = Uuid::parse_str(&project_id)?;
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Realtime', $2)"#,
            )
            .bind(id)
            .bind(format!("realtime-{project_id}"))
            .execute(pool)
            .await?;
            for table in ["IncidentState", "IncidentSeverity"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'One', 'one', '#000000', 1)"#
                )))
                .bind(parent_of(id, table))
                .bind(id)
                .execute(pool)
                .await?;
            }
        }
        Ok(project_id)
    }

    /// Puts `row` into `table`, and answers its id.
    async fn put(&self, table: &str, row: Value) -> Result<String, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4().to_string();
        let mut row: PgRow = serde_json::from_value(row)?;
        row.insert("_id".to_string(), json!(id));
        match &self.rows {
            Rows::Memory(executor) => executor.seed_row(table, row),
            Rows::Postgres(pool) => {
                row.insert("version".to_string(), json!(1));
                let columns: Vec<String> = row.keys().map(|name| format!("\"{name}\"")).collect();
                let columns = columns.join(", ");
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}" ({columns}) SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
                )))
                .bind(Value::Object(row))
                .execute(pool)
                .await?;
            }
        }
        Ok(id)
    }

    /// Writes `change` to the incident, as OneUptime itself.
    async fn change_incident(&self, incident_id: &str, change: Value) -> TestResult {
        let written = self
            .change_incident_as(incident_id, change, &InteractionProps::root())
            .await?;
        assert_eq!(written, 1, "the incident changed");
        Ok(())
    }

    /// Writes `change` to the incident as the API does for `props`, and answers how many
    /// incidents that changed.
    async fn change_incident_as(
        &self,
        incident_id: &str,
        change: Value,
        props: &InteractionProps,
    ) -> Result<u64, Box<dyn std::error::Error>> {
        let incidents = find_table("Incident").ok_or("Incident is a model")?;
        let change: PgRow = serde_json::from_value(change)?;
        Ok(self
            .sources
            .service
            .update_one_by_id(
                incidents,
                Uuid::parse_str(incident_id)?,
                change,
                None,
                props,
            )
            .await?)
    }

    /// What `reader` may do with the incident's postmortem.
    async fn postmortem_access(
        &self,
        reader: &RealtimeReader,
        incident_id: &str,
    ) -> Result<PostmortemAccess, AuthProviderError> {
        self.provider
            .check_postmortem_access(reader, incident_id)
            .await
    }

    /// A team of `project_id` whose members are `people`.
    async fn team(
        &self,
        project_id: &str,
        people: &[&Person],
    ) -> Result<String, Box<dyn std::error::Error>> {
        let slug = format!("team-{}", Uuid::new_v4());
        let row = json!({ "projectId": project_id, "name": "Team", "slug": slug });
        let team = self.put("Team", row).await?;
        for person in people {
            let row = json!({
                "projectId": project_id,
                "teamId": team,
                "userId": person.user_id,
                "hasAcceptedInvitation": true,
            });
            self.put("TeamMember", row).await?;
        }
        Ok(team)
    }

    /// A label of `project_id`.
    async fn label(&self, project_id: &str) -> Result<String, Box<dyn std::error::Error>> {
        let label_id = Uuid::new_v4();
        if let Rows::Postgres(pool) = &self.rows {
            sqlx::query(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, 'Label', $3, '#000000')"#,
            )
            .bind(label_id)
            .bind(Uuid::parse_str(project_id)?)
            .bind(format!("label-{label_id}"))
            .execute(pool)
            .await?;
        }
        Ok(label_id.to_string())
    }

    /// An incident of `project_id` carrying `labels`.
    async fn incident(
        &self,
        project_id: &str,
        labels: &[&str],
    ) -> Result<String, Box<dyn std::error::Error>> {
        let incident_id = Uuid::new_v4();
        let project = Uuid::parse_str(project_id)?;
        match &self.rows {
            Rows::Memory(executor) => {
                let row: PgRow = serde_json::from_value(json!({
                    "_id": incident_id.to_string(),
                    "projectId": project_id,
                    "title": "Incident",
                    "deletedAt": Value::Null,
                }))?;
                executor.seed_row("Incident", row);
                for label in labels {
                    executor.seed_m2m("IncidentLabel", incident_id, Uuid::parse_str(label)?);
                }
            }
            Rows::Postgres(pool) => {
                sqlx::query(
                    r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId") VALUES ($1, 1, $2, 'Incident', $3, $4, $5)"#,
                )
                .bind(incident_id)
                .bind(project)
                .bind(format!("incident-{incident_id}"))
                .bind(parent_of(project, "IncidentState"))
                .bind(parent_of(project, "IncidentSeverity"))
                .execute(pool)
                .await?;
                for label in labels {
                    sqlx::query(
                        r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#,
                    )
                    .bind(incident_id)
                    .bind(Uuid::parse_str(label)?)
                    .execute(pool)
                    .await?;
                }
            }
        }
        Ok(incident_id.to_string())
    }

    /// Marks an incident soft-deleted (`deletedAt = now`) so `include_deleted` reads can still see it.
    async fn soft_delete_incident(
        &self,
        incident_id: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let id = Uuid::parse_str(incident_id)?;
        match &self.rows {
            Rows::Memory(executor) => {
                let table = find_table("Incident").ok_or("Incident is a model")?;
                let mut existing = self
                    .sources
                    .service
                    .find_one_by_id(table, id, None, &InteractionProps::root())
                    .await?
                    .ok_or("incident should exist")?;
                existing.insert(
                    "deletedAt".to_string(),
                    json!(chrono::Utc::now().to_rfc3339()),
                );
                self.sources
                    .service
                    .delete_one_by_id(table, id, false, &InteractionProps::root())
                    .await?;
                executor.seed_row("Incident", existing);
            }
            Rows::Postgres(pool) => {
                sqlx::query(r#"UPDATE "Incident" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
                    .bind(id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    /// A person with an account, signed in once.
    async fn person(&self, is_master_admin: bool) -> Result<Person, Box<dyn std::error::Error>> {
        let user_id = Uuid::new_v4().to_string();
        self.sources
            .identities
            .upsert_user(account(&user_id, is_master_admin, false))
            .await?;
        let session = self
            .sources
            .identities
            .create_session(&user_id, true, None, None)
            .await?;
        Ok(Person {
            user_id,
            session_id: session.id,
        })
    }

    /// `person`'s account, as `is_master_admin` and `is_blocked` say.
    async fn set_account(
        &self,
        person: &Person,
        is_master_admin: bool,
        is_blocked: bool,
    ) -> TestResult {
        self.sources
            .identities
            .upsert_user(account(&person.user_id, is_master_admin, is_blocked))
            .await?;
        Ok(())
    }

    /// Makes `person` a member of `project_id` holding `permissions`.
    fn member(&self, person: &Person, project_id: &str, permissions: Vec<UserPermission>) {
        self.resolver.inner.set_user_tenant_permissions(
            &person.user_id,
            project_id,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            vec![format!("{}", Uuid::new_v4())],
        );
    }

    /// The access token of `person`'s session, as `edit` leaves its claims, signed now.
    fn token_with(
        &self,
        person: &Person,
        edit: impl FnOnce(&mut UserSessionClaims),
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut claims = UserSessionClaims {
            user_id: person.user_id.clone(),
            email: format!("{}@example.com", person.user_id),
            name: "Person".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: person.session_id.clone(),
            signed_in_at: None,
            last_active_at: None,
        };
        edit(&mut claims);
        let now = chrono::DateTime::from_timestamp_millis(i64::try_from(self.clock.now_ms())?);
        Ok(JsonWebToken::sign_user_login_token(
            self.key(),
            &claims,
            15 * 60,
            now,
        )?)
    }

    fn token(&self, person: &Person) -> Result<String, Box<dyn std::error::Error>> {
        self.token_with(person, |_| {})
    }

    async fn join(
        &self,
        token: &str,
        project_id: &str,
        model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        self.provider
            .authenticate_join(&creds(token)?, project_id, model_name)
            .await
    }

    async fn reader(
        &self,
        person: &Person,
        is_master_admin: bool,
        project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        let identity = RealtimeReaderIdentity {
            user_id: person.user_id.clone(),
            is_master_admin,
        };
        self.provider.load_reader(&identity, project_id).await
    }
}

/// The handshake of a page carrying `token` as its `user-token` cookie.
fn creds(token: &str) -> Result<HandshakeCredentials, AuthProviderError> {
    let mut headers = HeaderMap::new();
    let cookie = HeaderValue::from_str(&format!("user-token={token}"))
        .map_err(|e| AuthProviderError(e.to_string()))?;
    headers.insert(http::header::COOKIE, cookie);
    Ok(HandshakeCredentials::from_headers(&headers))
}

fn account(user_id: &str, is_master_admin: bool, is_blocked: bool) -> UserRecord {
    UserRecord {
        id: user_id.to_string(),
        email: format!("{user_id}@example.com"),
        name: "Person".to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: format!("unused-{}", Uuid::new_v4()),
        password_salt: None,
        is_password_generated: false,
        is_email_verified: true,
        is_blocked,
        is_master_admin,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    }
}

/// The id of a project's one row of `table` (its incidents' state and severity).
fn parent_of(project: Uuid, table: &str) -> Uuid {
    let salt: u128 = if table == "IncidentState" { 1 } else { 2 };
    Uuid::from_u128(project.as_u128() ^ salt)
}

fn now_ms() -> Result<u64, Box<dyn std::error::Error>> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

fn member_of_everything() -> Vec<UserPermission> {
    vec![UserPermission::allow("ProjectMember")]
}

fn allowed(result: &HandshakeAuthResult) -> Option<(&RealtimeSocketSession, bool)> {
    match result {
        HandshakeAuthResult::Allowed {
            session,
            can_read_model,
        } => Some((session, *can_read_model)),
        _ => None,
    }
}

async fn a_member_joins_and_hears_what_they_read(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let other_project = world.project(|_| {}).await?;
    let person = world.person(false).await?;
    world.member(&person, &project, member_of_everything());
    let token = world.token(&person)?;

    let joined = world.join(&token, &project, Some("Incident")).await?;
    let (session, can_read_model) = allowed(&joined).ok_or("the member is let in")?;
    assert!(can_read_model);
    assert_eq!(session.user_id, person.user_id);
    assert!(!session.is_master_admin);
    assert_eq!(
        session.session_id.as_deref(),
        Some(person.session_id.as_str())
    );
    assert!(session.issued_at_ms <= world.clock.now_ms());
    assert!(session.expires_at_ms > world.clock.now_ms());
    // A token that does not say when its session began ends with its own expiry.
    assert_eq!(session.session_facts, None);

    // Project usage asks about no model.
    let usage = world.join(&token, &project, None).await?;
    assert_eq!(allowed(&usage).map(|(_, can_read)| can_read), Some(true));

    let reader = world
        .reader(&person, false, &project)
        .await?
        .ok_or("a member reads their project")?;
    // A regular member does not read private incidents or their parts, so neither table uses the
    // whole-project shortcut.
    assert!(!world.provider.reads_every_record(&reader, "Incident").await);
    assert_eq!(
        reader.get_remembered_answer("reads-every-record:Incident"),
        Some(false)
    );
    assert!(
        !world
            .provider
            .reads_every_record(&reader, "IncidentInternalNote")
            .await
    );
    // A table without hooks or per-record privacy filters still uses the whole-project shortcut
    // and remembers the answer on the reader.
    assert!(world.provider.reads_every_record(&reader, "Monitor").await);
    assert_eq!(
        reader.get_remembered_answer("reads-every-record:Monitor"),
        Some(true)
    );
    assert!(world.provider.reads_every_record(&reader, "Monitor").await);

    let mine = world.incident(&project, &[]).await?;
    let theirs = world.incident(&other_project, &[]).await?;
    let readable = world
        .provider
        .get_readable_ids(
            &reader,
            "Incident",
            &[mine.clone(), theirs, "not-an-id".to_string()],
            false,
        )
        .await?;
    assert_eq!(readable, vec![mine.clone()]);
    // Nothing is asked for ids that are none.
    let none = world
        .provider
        .get_readable_ids(&reader, "Incident", &["not-an-id".to_string()], false)
        .await?;
    assert!(none.is_empty());
    Ok(())
}

async fn labels_narrow_what_a_reader_hears(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let label = world.label(&project).await?;
    let labelled = world.incident(&project, &[&label]).await?;
    let unlabelled = world.incident(&project, &[]).await?;
    let person = world.person(false).await?;
    world.member(
        &person,
        &project,
        vec![UserPermission::allow("ReadProjectIncident").with_labels([label.clone()])],
    );

    let joined = world
        .join(&world.token(&person)?, &project, Some("Incident"))
        .await?;
    // The room is joined by whoever may read the model at all.
    assert_eq!(allowed(&joined).map(|(_, can_read)| can_read), Some(true));

    let reader = world
        .reader(&person, false, &project)
        .await?
        .ok_or("a member reads their project")?;
    assert!(!world.provider.reads_every_record(&reader, "Incident").await);
    let readable = world
        .provider
        .get_readable_ids(
            &reader,
            "Incident",
            &[labelled.clone(), unlabelled.clone()],
            false,
        )
        .await?;
    assert_eq!(readable, vec![labelled.clone()]);

    // The postmortem of what they read, which they may not change; nothing of the rest.
    assert_eq!(
        world
            .provider
            .check_postmortem_access(&reader, &labelled)
            .await?,
        PostmortemAccess::ReadOnly
    );
    assert_eq!(
        world
            .provider
            .check_postmortem_access(&reader, &unlabelled)
            .await?,
        PostmortemAccess::Denied
    );
    Ok(())
}

async fn a_join_is_refused_as_node_refuses_it(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let person = world.person(false).await?;
    world.member(&person, &project, member_of_everything());
    let required = HandshakeAuthResult::AuthenticationRequired;

    // No token, and one that is not a session's.
    let none = world
        .provider
        .authenticate_join(&HandshakeCredentials::default(), &project, None)
        .await?;
    assert_eq!(none, required);
    assert_eq!(world.join("not-a-token", &project, None).await?, required);

    // Signed with another key.
    let other_key =
        TokenSigningKey::from_encryption_secret(Some(&format!("another-{}", Uuid::new_v4())));
    let claims = UserSessionClaims {
        user_id: person.user_id.clone(),
        email: format!("{}@example.com", person.user_id),
        name: "Person".to_string(),
        timezone: None,
        is_master_admin: false,
        is_global_login: true,
        session_id: person.session_id.clone(),
        signed_in_at: None,
        last_active_at: None,
    };
    let forged = JsonWebToken::sign_user_login_token(&other_key, &claims, 60, None)?;
    assert_eq!(world.join(&forged, &project, None).await?, required);

    // One without a person.
    let nobody = world.token_with(&person, |claims| claims.user_id = String::new())?;
    assert_eq!(world.join(&nobody, &project, None).await?, required);

    // One naming a session that is not theirs, or none at all.
    let stranger = world.person(false).await?;
    let borrowed = world.token_with(&person, |claims| {
        claims.session_id.clone_from(&stranger.session_id);
    })?;
    assert_eq!(world.join(&borrowed, &project, None).await?, required);
    let unknown = world.token_with(&person, |claims| {
        claims.session_id = Uuid::new_v4().to_string();
    })?;
    assert_eq!(world.join(&unknown, &project, None).await?, required);

    // Expired.
    let token = world.token(&person)?;
    world.clock.advance_ms(16 * 60 * 1000);
    assert_eq!(world.join(&token, &project, None).await?, required);

    // Signed out, or blocked.
    let token = world.token(&person)?;
    assert!(allowed(&world.join(&token, &project, None).await?).is_some());
    world.set_account(&person, false, true).await?;
    assert_eq!(world.join(&token, &project, None).await?, required);
    world.set_account(&person, false, false).await?;
    assert!(allowed(&world.join(&token, &project, None).await?).is_some());
    world
        .sources
        .identities
        .revoke_session(&person.session_id, Some(&person.user_id), None)
        .await?;
    assert_eq!(world.join(&token, &project, None).await?, required);
    Ok(())
}

async fn a_project_is_asked_as_the_api_asks_it(world: &World) -> TestResult {
    let person = world.person(false).await?;
    let token = world.token(&person)?;

    // A project that is gone, and one they are not a member of.
    let gone = Uuid::new_v4().to_string();
    assert_eq!(
        world.join(&token, &gone, None).await?,
        HandshakeAuthResult::NotAuthorized
    );
    let theirs = world.project(|_| {}).await?;
    assert_eq!(
        world.join(&token, &theirs, None).await?,
        HandshakeAuthResult::NotAuthorized
    );

    // A blocked project refuses its members, and answers others as it always does.
    let blocked = world.project(|p| p.is_blocked = true).await?;
    assert_eq!(
        world.join(&token, &blocked, None).await?,
        HandshakeAuthResult::NotAuthorized
    );
    world.member(&person, &blocked, member_of_everything());
    assert_eq!(
        world.join(&token, &blocked, None).await?,
        HandshakeAuthResult::NotAuthorized
    );

    // A project that requires SSO: refused until the request carries a sign-in it takes.
    let sso = world.project(|p| p.requires_sso = true).await?;
    world.member(&person, &sso, member_of_everything());
    assert_eq!(
        world.join(&token, &sso, None).await?,
        HandshakeAuthResult::SsoRequired
    );
    // Asked of the handshake's own headers, as the API asks it of a request's.
    let mut verified = creds(&token)?;
    verified
        .headers
        .insert("x-sso-verified", HeaderValue::from_static("1"));
    let joined = world
        .provider
        .authenticate_join(&verified, &sso, None)
        .await?;
    assert!(allowed(&joined).is_some());
    world
        .resolver
        .inner
        .mark_sso_satisfied(&person.user_id, &sso);
    assert!(allowed(&world.join(&token, &sso, None).await?).is_some());
    // Not a member, even BEFORE satisfying SSO: must return NotAuthorized (identical to a
    // nonexistent or non-SSO project), never SsoRequired (no cross-tenant SSO oracle).
    let stranger = world.person(false).await?;
    assert_eq!(
        world.join(&world.token(&stranger)?, &sso, None).await?,
        HandshakeAuthResult::NotAuthorized
    );
    world
        .resolver
        .inner
        .mark_sso_satisfied(&stranger.user_id, &sso);
    assert_eq!(
        world.join(&world.token(&stranger)?, &sso, None).await?,
        HandshakeAuthResult::NotAuthorized
    );
    Ok(())
}

async fn the_model_a_page_listens_to_is_checked(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let person = world.person(false).await?;
    let token = world.token(&person)?;
    let can_read = |result: HandshakeAuthResult| allowed(&result).map(|(_, can)| can);

    // A permission for some other model.
    world.member(
        &person,
        &project,
        vec![UserPermission::allow("ReadProjectMonitor")],
    );
    assert_eq!(
        can_read(world.join(&token, &project, Some("Incident")).await?),
        Some(false)
    );
    assert_eq!(
        can_read(world.join(&token, &project, Some("Monitor")).await?),
        Some(true)
    );
    // A model that is none.
    assert_eq!(
        can_read(world.join(&token, &project, Some("NoSuchModel")).await?),
        Some(false)
    );

    // A block with no labels takes the model away; one with labels leaves the room open.
    world.member(
        &person,
        &project,
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ProjectMember"),
        ],
    );
    assert_eq!(
        can_read(world.join(&token, &project, Some("Incident")).await?),
        Some(false)
    );
    world.member(
        &person,
        &project,
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ProjectMember").with_labels([Uuid::new_v4().to_string()]),
        ],
    );
    assert_eq!(
        can_read(world.join(&token, &project, Some("Incident")).await?),
        Some(true)
    );

    // Read All Operational Resources reads an operational model, and no other.
    world.member(
        &person,
        &project,
        vec![UserPermission::allow("ReadAllOperationalResources")],
    );
    let incident = find_table("Incident").ok_or("Incident is a model")?;
    assert!(incident.is_operational_resource);
    assert_eq!(
        can_read(world.join(&token, &project, Some("Incident")).await?),
        Some(true)
    );

    // An analytics model, by its own permissions.
    let analytics = ou_schema_ir::find_ch_table("ExceptionItemV3").ok_or("an analytics model")?;
    let permission = analytics
        .read_permissions()
        .iter()
        .find(|p| !p.starts_with("Project"))
        .ok_or("a permission of its own")?;
    world.member(&person, &project, vec![UserPermission::allow(*permission)]);
    assert_eq!(
        can_read(
            world
                .join(&token, &project, Some("ExceptionItemV3"))
                .await?
        ),
        Some(true)
    );
    world.member(
        &person,
        &project,
        vec![
            UserPermission::allow(*permission),
            UserPermission::block(*permission),
        ],
    );
    assert_eq!(
        can_read(
            world
                .join(&token, &project, Some("ExceptionItemV3"))
                .await?
        ),
        Some(false)
    );
    world.member(
        &person,
        &project,
        vec![UserPermission::allow("ReadAllOperationalResources")],
    );
    assert_eq!(
        can_read(
            world
                .join(&token, &project, Some("ExceptionItemV3"))
                .await?
        ),
        Some(analytics.is_operational_resource)
    );
    // Nothing of an analytics model is told: nobody reads one of its records here.
    let reader = world
        .reader(&person, false, &project)
        .await?
        .ok_or("a member reads their project")?;
    assert!(world
        .provider
        .get_readable_ids(
            &reader,
            "ExceptionItemV3",
            &[Uuid::new_v4().to_string()],
            false
        )
        .await?
        .is_empty());
    assert!(
        !world
            .provider
            .reads_every_record(&reader, "ExceptionItemV3")
            .await
    );
    Ok(())
}

async fn a_master_admin_is_one_while_their_account_says_so(world: &World) -> TestResult {
    let blocked = world.project(|p| p.is_blocked = true).await?;
    let admin = world.person(true).await?;
    let token = world.token_with(&admin, |claims| claims.is_master_admin = true)?;

    // Every project, member or not, blocked or not, every model.
    let joined = world.join(&token, &blocked, Some("NoSuchModel")).await?;
    let (session, can_read_model) = allowed(&joined).ok_or("a master admin is let in")?;
    assert!(session.is_master_admin);
    assert!(can_read_model);
    let reader = world
        .reader(&admin, true, &blocked)
        .await?
        .ok_or("a master admin reads every project")?;
    assert!(reader.effective_master_admin);
    assert!(reader.props().is_master_admin);
    assert_eq!(reader.props().tenant_id.as_deref(), Some(blocked.as_str()));
    let incident = world.incident(&blocked, &[]).await?;
    assert!(world.provider.reads_every_record(&reader, "Incident").await);
    assert_eq!(
        world
            .provider
            .check_postmortem_access(&reader, &incident)
            .await?,
        PostmortemAccess::ReadWrite
    );

    // Their access taken away: the token's word is not taken, and they are who they are.
    world.set_account(&admin, false, false).await?;
    let joined = world.join(&token, &blocked, None).await?;
    assert_eq!(joined, HandshakeAuthResult::NotAuthorized);
    assert!(world.reader(&admin, true, &blocked).await?.is_none());
    // A token that never said so makes nobody one.
    let plain = world.person(true).await?;
    let open = world.project(|_| {}).await?;
    assert_eq!(
        world.join(&world.token(&plain)?, &open, None).await?,
        HandshakeAuthResult::NotAuthorized
    );
    Ok(())
}

async fn session_lengths_end_a_session(world: &World) -> TestResult {
    let lengths = Arc::new(FixedLengths::default());
    let provider = PgRealtimeAuthProvider::new(world.sources.clone())
        .with_clock(world.clock.clone())
        .with_session_lengths(lengths.clone());
    let project = world.project(|_| {}).await?;
    let person = world.person(false).await?;
    world.member(&person, &project, member_of_everything());
    let now = i64::try_from(world.clock.now_ms())?;
    let token = world.token_with(&person, |claims| {
        claims.signed_in_at = Some(now - 60_000);
        claims.last_active_at = Some(now - 1_000);
        claims.is_global_login = false;
    })?;

    // None set: the token's own expiry.
    let joined = provider
        .authenticate_join(&creds(&token)?, &project, None)
        .await?;
    let (session, _) = allowed(&joined).ok_or("a session within its lengths")?;
    let token_expiry = session.expires_at_ms;
    assert_eq!(
        session.session_facts,
        Some(SessionFacts {
            signed_in_at_ms: (now - 60_000).unsigned_abs(),
            last_active_at_ms: (now - 1_000).unsigned_abs(),
            is_sso_sign_in: true,
        })
    );
    assert_eq!(provider.session_lengths().await?, None);

    // An SSO sign-in held to a length that ends before its token does.
    let rule = SessionLengthRule {
        length_ms: Some(120_000),
        idle_timeout_ms: None,
    };
    *lengths.lengths.lock() = Some(SessionLengths {
        standard: SessionLengthRule::default(),
        sso: rule,
    });
    let joined = provider
        .authenticate_join(&creds(&token)?, &project, None)
        .await?;
    let (session, _) = allowed(&joined).ok_or("a session within its lengths")?;
    assert_eq!(session.expires_at_ms, (now + 60_000).unsigned_abs());
    assert!(session.expires_at_ms < token_expiry);

    // And one that has ended under them.
    *lengths.lengths.lock() = Some(SessionLengths {
        standard: SessionLengthRule::default(),
        sso: SessionLengthRule {
            length_ms: Some(30_000),
            idle_timeout_ms: None,
        },
    });
    assert_eq!(
        provider
            .authenticate_join(&creds(&token)?, &project, None)
            .await?,
        HandshakeAuthResult::AuthenticationRequired
    );

    // A last activity a token does not say is its sign-in.
    let unsaid = world.token_with(&person, |claims| {
        claims.signed_in_at = Some(now - 10_000);
        claims.last_active_at = Some(0);
    })?;
    let joined = world.join(&unsaid, &project, None).await?;
    let (session, _) = allowed(&joined).ok_or("a session within its lengths")?;
    let facts = session.session_facts.ok_or("its sign-in is said")?;
    assert_eq!(facts.last_active_at_ms, facts.signed_in_at_ms);
    assert!(!facts.is_sso_sign_in);

    // Lengths that cannot be read are an error, never "none".
    lengths.is_down.store(true, Ordering::SeqCst);
    assert!(provider
        .authenticate_join(&creds(&token)?, &project, None)
        .await
        .is_err());
    Ok(())
}

async fn readers_are_what_the_api_reads_as(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let person = world.person(false).await?;
    world.member(&person, &project, member_of_everything());
    world.resolver.inner.set_user_global_permissions(
        &person.user_id,
        UserGlobalAccessPermission {
            project_ids: vec![project.clone()],
            global_permissions: vec!["User".to_string()],
        },
    );
    world.resolver.inner.set_enterprise_edition(false);

    let reader = world
        .reader(&person, false, &project)
        .await?
        .ok_or("a member reads their project")?;
    assert_eq!(
        reader.key,
        RealtimeReaders::key_for(
            &RealtimeReaderIdentity {
                user_id: person.user_id.clone(),
                is_master_admin: false,
            },
            &project
        )
    );
    assert!(!reader.effective_master_admin);
    assert_eq!(reader.team_ids.len(), 1);
    let props = reader.props();
    assert_eq!(props.user_id.as_deref(), Some(person.user_id.as_str()));
    assert_eq!(props.tenant_id.as_deref(), Some(project.as_str()));
    assert!(props.user_tenant_access_permission.contains_key(&project));
    assert_eq!(props.user_team_ids, reader.team_ids);
    assert!(!props.is_enterprise_edition);
    assert_eq!(
        props
            .user_global_access_permission
            .as_ref()
            .map(|g| g.global_permissions.clone()),
        Some(vec!["User".to_string()])
    );

    // The token's master-admin word for one whose account does not say so: read as a member.
    let as_admin = world
        .reader(&person, true, &project)
        .await?
        .ok_or("read as the member they are")?;
    assert!(!as_admin.effective_master_admin);

    // A blocked person, a blocked project and a project they left read nothing.
    let blocked = world.project(|p| p.is_blocked = true).await?;
    world.member(&person, &blocked, member_of_everything());
    assert!(world.reader(&person, false, &blocked).await?.is_none());
    let other = world.project(|_| {}).await?;
    assert!(world.reader(&person, false, &other).await?.is_none());
    world.set_account(&person, false, true).await?;
    assert!(world.reader(&person, false, &project).await?.is_none());

    // Someone with no account at all is no master admin.
    let ghost = Person {
        user_id: Uuid::new_v4().to_string(),
        session_id: Uuid::new_v4().to_string(),
    };
    assert!(world.reader(&ghost, true, &project).await?.is_none());
    Ok(())
}

async fn a_delete_is_told_to_whoever_read_the_record(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let label = world.label(&project).await?;
    let incident = world.incident(&project, &[&label]).await?;
    let person = world.person(false).await?;
    world.member(
        &person,
        &project,
        vec![UserPermission::allow("ReadProjectIncident").with_labels([label.clone()])],
    );
    let reader = world
        .reader(&person, false, &project)
        .await?
        .ok_or("a member reads their project")?;
    world.soft_delete_incident(&incident).await?;

    let ids = [incident.clone()];
    let after = world
        .provider
        .get_readable_ids(&reader, "Incident", &ids, false)
        .await?;
    assert!(after.is_empty());
    let as_it_was = world
        .provider
        .get_readable_ids(&reader, "Incident", &ids, true)
        .await?;
    assert_eq!(as_it_was, vec![incident]);
    Ok(())
}

async fn a_postmortem_is_edited_by_whoever_may_change_its_note(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let label = world.label(&project).await?;
    let labelled = world.incident(&project, &[&label]).await?;
    let unlabelled = world.incident(&project, &[]).await?;

    // A member reads and edits every one.
    let member = world.person(false).await?;
    world.member(&member, &project, member_of_everything());
    let reader = world
        .reader(&member, false, &project)
        .await?
        .ok_or("a member reads their project")?;
    for incident in [&labelled, &unlabelled] {
        assert_eq!(
            world
                .provider
                .check_postmortem_access(&reader, incident)
                .await?,
            PostmortemAccess::ReadWrite
        );
    }
    // That they may read it is kept with the reader, for what its open pages are sent.
    assert_eq!(
        reader.get_remembered_answer(&format!("postmortem-document-read:{labelled}")),
        Some(true)
    );
    assert!(
        world
            .provider
            .may_read_postmortem(&reader, &labelled)
            .await?
    );

    // A viewer reads them, and changes none.
    let viewer = world.person(false).await?;
    world.member(&viewer, &project, vec![UserPermission::allow("Viewer")]);
    let reader = world
        .reader(&viewer, false, &project)
        .await?
        .ok_or("a viewer reads their project")?;
    assert_eq!(
        world
            .provider
            .check_postmortem_access(&reader, &labelled)
            .await?,
        PostmortemAccess::ReadOnly
    );

    // An editor limited to a label edits that label's, and reads every one.
    let editor = world.person(false).await?;
    world.member(
        &editor,
        &project,
        vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("EditProjectIncident").with_labels([label.clone()]),
        ],
    );
    let reader = world
        .reader(&editor, false, &project)
        .await?
        .ok_or("an editor reads their project")?;
    assert_eq!(
        world
            .provider
            .check_postmortem_access(&reader, &labelled)
            .await?,
        PostmortemAccess::ReadWrite
    );
    assert_eq!(
        world
            .provider
            .check_postmortem_access(&reader, &unlabelled)
            .await?,
        PostmortemAccess::ReadOnly
    );

    // An incident of another project, or none at all, is nobody's here: reading every
    // record of one project says nothing of another's, whoever reads.
    let elsewhere = world.project(|_| {}).await?;
    let foreign = world.incident(&elsewhere, &[]).await?;
    let project_admin = world.person(false).await?;
    world.member(
        &project_admin,
        &project,
        vec![UserPermission::allow("ProjectAdmin")],
    );
    let reader = world
        .reader(&project_admin, false, &project)
        .await?
        .ok_or("a project admin reads their project")?;
    assert!(world.provider.reads_every_record(&reader, "Incident").await);
    let admin = world.person(true).await?;
    let admin_reader = world
        .reader(&admin, true, &project)
        .await?
        .ok_or("a master admin reads every project")?;
    for reader in [&reader, &admin_reader] {
        for incident in [foreign.clone(), Uuid::new_v4().to_string()] {
            assert_eq!(
                world
                    .provider
                    .check_postmortem_access(reader, &incident)
                    .await?,
                PostmortemAccess::Denied
            );
        }
    }
    Ok(())
}

/// On a private incident the permissions of the teams that own it count, and those of the people
/// named as its owners: in the editor as in any other change of the note.
async fn a_private_incident_s_postmortem_is_edited_as_the_api_changes_it(
    world: &World,
) -> TestResult {
    let project = world.project(|_| {}).await?;
    let person = world.person(false).await?;
    let [owning, other] = [
        world.team(&project, &[&person]).await?,
        world.team(&project, &[&person]).await?,
    ];
    let strangers = world.team(&project, &[]).await?;
    let holds = |permission: &str, team: &str| {
        UserPermission::allow(permission).with_team(team, Some("Team"))
    };
    let edits_from = |team: &str| {
        vec![
            holds("ReadProjectIncident", &other),
            holds("EditProjectIncident", team),
        ]
    };

    // Who owns the private incident, what the person holds, and what they may do.
    let cases = [
        (
            "the permission of a team that owns it",
            (&owning, false),
            edits_from(&owning),
            PostmortemAccess::ReadWrite,
        ),
        (
            "the permission of another team only",
            (&owning, false),
            edits_from(&other),
            PostmortemAccess::ReadOnly,
        ),
        (
            "named as an owner, the permission of any team",
            (&strangers, true),
            edits_from(&other),
            PostmortemAccess::ReadWrite,
        ),
        (
            "named as an owner, no permission to change it",
            (&strangers, true),
            vec![holds("ReadProjectIncident", &other)],
            PostmortemAccess::ReadOnly,
        ),
        (
            "a Project Admin",
            (&strangers, false),
            vec![holds("ProjectAdmin", &other)],
            PostmortemAccess::ReadWrite,
        ),
        (
            "no owner",
            (&strangers, false),
            edits_from(&other),
            PostmortemAccess::Denied,
        ),
    ];
    for (who, (owner_team, is_named), permissions, may) in cases {
        let incident = world.incident(&project, &[]).await?;
        let owned = json!({ "projectId": project, "incidentId": incident, "teamId": owner_team });
        world.put("IncidentOwnerTeam", owned).await?;
        if is_named {
            let named =
                json!({ "projectId": project, "incidentId": incident, "userId": person.user_id });
            world.put("IncidentOwnerUser", named).await?;
        }
        world.member(&person, &project, permissions);
        let reader = world
            .reader(&person, false, &project)
            .await?
            .ok_or("a member reads their project")?;
        world
            .change_incident(&incident, json!({ "isPrivate": true }))
            .await?;

        let access = world.postmortem_access(&reader, &incident).await?;
        assert_eq!(access, may, "{who}");
        let note = json!({ "postmortemNote": "What happened." });
        let written = world
            .change_incident_as(&incident, note, reader.props())
            .await;
        assert_eq!(
            written.is_ok_and(|changed| changed == 1),
            may == PostmortemAccess::ReadWrite,
            "{who}, through the API"
        );
    }
    Ok(())
}

/// The right to write is asked about at each edit, and never kept: the same reader has it no more
/// once the incident is made private, or loses the owner or the label it came from.
async fn what_ends_the_right_to_write_a_postmortem_ends_it_at_once(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let person = world.person(false).await?;
    let label = world.label(&project).await?;
    let public = world.incident(&project, &[]).await?;
    let labelled = world.incident(&project, &[&label]).await?;
    let private = world.incident(&project, &[]).await?;
    world
        .change_incident(&private, json!({ "isPrivate": true }))
        .await?;
    let named = json!({ "projectId": project, "incidentId": private, "userId": person.user_id });
    let named = world.put("IncidentOwnerUser", named).await?;

    let reads = UserPermission::allow("ReadProjectIncident");
    let edits = UserPermission::allow("EditProjectIncident");
    let edits_labelled = edits.clone().with_labels([label.clone()]);
    world.member(&person, &project, vec![reads.clone(), edits]);
    let reader = world
        .reader(&person, false, &project)
        .await?
        .ok_or("a member reads their project")?;
    for incident in [&public, &private] {
        assert_eq!(
            world.postmortem_access(&reader, incident).await?,
            PostmortemAccess::ReadWrite
        );
    }
    world
        .change_incident(&public, json!({ "isPrivate": true }))
        .await?;
    let owners = find_table("IncidentOwnerUser").ok_or("IncidentOwnerUser is a model")?;
    world
        .sources
        .service
        .delete_one_by_id(
            owners,
            Uuid::parse_str(&named)?,
            true,
            &InteractionProps::root(),
        )
        .await?;
    for incident in [&public, &private] {
        assert_eq!(
            world.postmortem_access(&reader, incident).await?,
            PostmortemAccess::Denied
        );
    }

    world.member(&person, &project, vec![reads, edits_labelled]);
    let reader = world
        .reader(&person, false, &project)
        .await?
        .ok_or("a member reads their project")?;
    assert_eq!(
        world.postmortem_access(&reader, &labelled).await?,
        PostmortemAccess::ReadWrite
    );
    world
        .change_incident(&labelled, json!({ "labels": [] }))
        .await?;
    assert_eq!(
        world.postmortem_access(&reader, &labelled).await?,
        PostmortemAccess::ReadOnly
    );
    Ok(())
}

async fn a_table_with_hooks_is_read_a_batch_at_a_time(world: &World) -> TestResult {
    let mut service = PgService::new(world.executor.clone(), PgServiceConfig::default());
    service.register_hooks("Incident", Arc::new(NoopPgHooks));
    let sources = RealtimeAuthSources {
        service: Arc::new(service),
        ..world.sources.clone()
    };
    let provider = PgRealtimeAuthProvider::new(sources).with_clock(world.clock.clone());
    let project = world.project(|_| {}).await?;
    let incident = world.incident(&project, &[]).await?;
    let person = world.person(false).await?;
    world.member(&person, &project, member_of_everything());
    let reader = provider
        .load_reader(
            &RealtimeReaderIdentity {
                user_id: person.user_id.clone(),
                is_master_admin: false,
            },
            &project,
        )
        .await?
        .ok_or("a member reads their project")?;

    // Its hooks may narrow a read anywhere: the read itself is asked.
    assert!(!provider.reads_every_record(&reader, "Incident").await);
    let readable = provider
        .get_readable_ids(&reader, "Incident", std::slice::from_ref(&incident), false)
        .await?;
    assert_eq!(readable, vec![incident.clone()]);
    assert_eq!(
        provider.check_postmortem_access(&reader, &incident).await?,
        PostmortemAccess::ReadWrite
    );
    // A model without a project column is no project's to read whole.
    assert!(find_table("User").is_some_and(|t| t.tenant_column.is_none()));
    assert!(!provider.reads_every_record(&reader, "User").await);
    // And one they may not read at all.
    world.member(
        &person,
        &project,
        vec![UserPermission::allow("ReadProjectMonitor")],
    );
    let monitor_reader = provider
        .load_reader(&reader.identity, &project)
        .await?
        .ok_or("a member reads their project")?;
    assert!(!provider.reads_every_record(&monitor_reader, "Alert").await);
    Ok(())
}

/// Regression test for #16546 (`R3-T2-04`): `PgRealtimeAuthProvider` must hydrate `current_plan`
/// and `is_subscription_unpaid` from `ProjectAuthState` in both `authenticate_join`/`holds_model_read`
/// and `load_reader`, and return `Ok(None)` in `load_reader` when the project no longer exists.
async fn billing_plan_and_unpaid_lockout_are_enforced_on_cloud(world: &World) -> TestResult {
    let billing_cfg = PgServiceConfig {
        rbac: RbacEngine::new().with_billing_enabled(true),
        ..PgServiceConfig::default()
    };
    let billing_service = Arc::new(PgService::new(world.executor.clone(), billing_cfg));
    let provider = PgRealtimeAuthProvider::new(RealtimeAuthSources {
        service: billing_service,
        ..world.sources.clone()
    })
    .with_clock(world.clock.clone());

    let person = world.person(false).await?;
    let token = world.token(&person)?;

    // 1. Paid Scale project: allowed on Scale-gated model (`MonitorGroup`) AND `Incident`.
    let scale_project = world
        .project(|state| {
            state.current_plan = Some(PlanType::Scale);
            state.is_subscription_unpaid = false;
        })
        .await?;
    let scale_incident = world.incident(&scale_project, &[]).await?;
    world.member(&person, &scale_project, member_of_everything());

    let joined_mg = provider
        .authenticate_join(&creds(&token)?, &scale_project, Some("MonitorGroup"))
        .await?;
    assert_eq!(
        allowed(&joined_mg).map(|(_, can_read)| can_read),
        Some(true),
        "Scale project must be allowed to join Scale-gated MonitorGroup realtime room"
    );
    let scale_reader = provider
        .load_reader(
            &RealtimeReaderIdentity {
                user_id: person.user_id.clone(),
                is_master_admin: false,
            },
            &scale_project,
        )
        .await?
        .ok_or("expected Scale reader")?;
    assert_eq!(scale_reader.props().current_plan, Some(PlanType::Scale));
    assert!(!scale_reader.props().is_subscription_unpaid);
    assert!(
        provider
            .reads_every_record(&scale_reader, "MonitorGroup")
            .await,
        "Scale reader must pass TableBillingAccessControl for MonitorGroup"
    );
    assert_eq!(
        provider
            .check_postmortem_access(&scale_reader, &scale_incident)
            .await?,
        PostmortemAccess::ReadWrite
    );

    // 2. Free project: refused on Scale-gated `MonitorGroup`, still allowed on `Incident`.
    let free_project = world
        .project(|state| {
            state.current_plan = Some(PlanType::Free);
            state.is_subscription_unpaid = false;
        })
        .await?;
    world.member(&person, &free_project, member_of_everything());

    let free_mg = provider
        .authenticate_join(&creds(&token)?, &free_project, Some("MonitorGroup"))
        .await?;
    assert_eq!(
        allowed(&free_mg).map(|(_, can_read)| can_read),
        Some(false),
        "Free project must NOT pass MonitorGroup billing gate"
    );
    let free_reader = provider
        .load_reader(
            &RealtimeReaderIdentity {
                user_id: person.user_id.clone(),
                is_master_admin: false,
            },
            &free_project,
        )
        .await?
        .ok_or("expected Free reader")?;
    assert!(
        !provider
            .reads_every_record(&free_reader, "MonitorGroup")
            .await,
        "Free reader must NOT pass reads_every_record for Scale-gated MonitorGroup"
    );
    let free_inc = provider
        .authenticate_join(&creds(&token)?, &free_project, Some("Incident"))
        .await?;
    assert_eq!(
        allowed(&free_inc).map(|(_, can_read)| can_read),
        Some(true),
        "Free project must still be allowed to read Incident"
    );

    // 3. Unpaid Growth project: locked out of unpaid-blocked tables (`Incident`, `Monitor`) and postmortems!
    let unpaid_project = world
        .project(|state| {
            state.current_plan = Some(PlanType::Growth);
            state.is_subscription_unpaid = true;
        })
        .await?;
    let unpaid_incident = world.incident(&unpaid_project, &[]).await?;
    world.member(&person, &unpaid_project, member_of_everything());

    let unpaid_inc = provider
        .authenticate_join(&creds(&token)?, &unpaid_project, Some("Incident"))
        .await?;
    assert_eq!(
        allowed(&unpaid_inc).map(|(_, can_read)| can_read),
        Some(false),
        "unpaid Cloud project must be refused Incident realtime model room"
    );
    let unpaid_reader = provider
        .load_reader(
            &RealtimeReaderIdentity {
                user_id: person.user_id.clone(),
                is_master_admin: false,
            },
            &unpaid_project,
        )
        .await?
        .ok_or("expected reader carrying unpaid state")?;
    assert!(unpaid_reader.props().is_subscription_unpaid);
    assert!(
        !provider
            .reads_every_record(&unpaid_reader, "Incident")
            .await,
        "unpaid Cloud reader must never pass reads_every_record for Incident"
    );
    assert!(
        provider
            .get_readable_ids(
                &unpaid_reader,
                "Incident",
                std::slice::from_ref(&unpaid_incident),
                false,
            )
            .await
            .is_err(),
        "unpaid Cloud reader must be blocked by PaymentRequired in get_readable_ids"
    );
    assert!(
        provider
            .check_postmortem_access(&unpaid_reader, &unpaid_incident)
            .await
            .is_err(),
        "unpaid Cloud reader must be blocked from postmortem access"
    );

    // 4. Missing/deleted project returns Ok(None) in load_reader instead of proceeding with default props.
    let missing_project = Uuid::new_v4().to_string();
    world.member(&person, &missing_project, member_of_everything());
    let missing_reader = provider
        .load_reader(
            &RealtimeReaderIdentity {
                user_id: person.user_id.clone(),
                is_master_admin: false,
            },
            &missing_project,
        )
        .await?;
    assert!(
        missing_reader.is_none(),
        "deleted/nonexistent project must return Ok(None) from load_reader"
    );

    // 5. describe_person reads User name/email for server-side awareness identity stamping.
    let person_info = provider.describe_person(&person.user_id).await;
    assert_eq!(person_info.id, person.user_id.to_ascii_lowercase());
    assert_eq!(person_info.name, "Person");
    assert_eq!(
        person_info.color,
        pick_color_for_name(&person.user_id.to_ascii_lowercase())
    );

    Ok(())
}

async fn a_lookup_that_fails_is_an_error(world: &World) -> TestResult {
    let project = world.project(|_| {}).await?;
    let person = world.person(false).await?;
    world.member(&person, &project, member_of_everything());
    let token = world.token(&person)?;
    let reader = world
        .reader(&person, false, &project)
        .await?
        .ok_or("a member reads their project")?;

    world.resolver.is_down.store(true, Ordering::SeqCst);
    assert!(world.join(&token, &project, None).await.is_err());
    assert!(world.reader(&person, false, &project).await.is_err());
    world.resolver.is_down.store(false, Ordering::SeqCst);

    // A read that fails is an error; so is the incident read a postmortem's access asks.
    let reader_of_nothing = RealtimeReader::new(
        reader.key.clone(),
        reader.identity.clone(),
        reader.project_id.clone(),
        false,
        Vec::new(),
    )
    .with_props(InteractionProps {
        tenant_id: Some("not-a-project".to_string()),
        ..reader.props().clone()
    });
    assert!(world
        .provider
        .get_readable_ids(
            &reader_of_nothing,
            "Incident",
            &[Uuid::new_v4().to_string()],
            false
        )
        .await
        .is_err());
    assert!(world
        .provider
        .check_postmortem_access(&reader_of_nothing, &Uuid::new_v4().to_string())
        .await
        .is_err());

    // A reader made without permissions reads nothing, and edits nothing.
    let bare = RealtimeReader::new(
        reader.key.clone(),
        reader.identity.clone(),
        reader.project_id.clone(),
        false,
        Vec::new(),
    );
    let incident = world.incident(&project, &[]).await?;
    assert!(!world.provider.reads_every_record(&bare, "Incident").await);
    assert!(world
        .provider
        .get_readable_ids(&bare, "Incident", std::slice::from_ref(&incident), false)
        .await
        .map_or(true, |ids| ids.is_empty()));

    // The stores out of reach.
    if let Rows::Postgres(pool) = &world.rows {
        pool.close().await;
        assert!(world.join(&token, &project, None).await.is_err());
        assert!(world.reader(&person, false, &project).await.is_err());
    }
    Ok(())
}

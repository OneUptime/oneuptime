//! Whom a project's SCIM connection sees, and what it may do to them, asked over HTTP as Okta and
//! Microsoft Entra ID ask it, and checked by what the database holds afterwards (Node's `SCIM.ts`,
//! `ProjectSCIMAccountPolicy`, `SCIMGroupMatch` and `SCIMBelowPlan`).

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/logged.rs"]
mod logged;
#[path = "support/new_accounts.rs"]
mod new_accounts;
#[path = "support/scim.rs"]
mod scim;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use logged::Logged;
use new_accounts::AccountHearers;
use ou_app::licensing::{server_features, LicensingRelay};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings, HEADER_PROJECT_ID};
use ou_db_pg::PgService;
use ou_domain_core::{CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_ee::scim::{
    build_pg_scim_identity_router, PgScimApiState, PgScimStore, ScimConnectionConfig,
    SCIM_INTERNAL_ERROR_MESSAGE,
};
use ou_security::disposable_email::DISPOSABLE_EMAIL_SIGN_UP_MESSAGE;
use ou_testkit::{or_skip, TestPgDatabase};
use scim::{service, Refreshed};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const BEARER: &str = "the-connections-bearer-token";
const GROUP_FILTER: &str = "OneUptime filters groups by displayName, id and members.";

/// A project with one SCIM connection, and the server its identity provider asks.
struct Scene {
    _db: TestPgDatabase,
    pool: PgPool,
    project: Uuid,
    connection: Uuid,
    app: Router,
    refreshed: Arc<Refreshed>,
}

/// How a scene is set up.
#[derive(Clone, Copy, Default)]
struct Setup {
    /// OneUptime's hosted service, where a project below the Scale plan may only take access away.
    is_hosted: bool,
    plan: &'static str,
    pushes_groups: bool,
}

impl Scene {
    async fn new(setup: Setup) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let (project, connection) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
               VALUES ($1, 1, 'Acme', $2, $3)"#,
        )
        .bind(project)
        .bind(project.to_string())
        .bind(setup.plan)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectSCIM"
               (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers",
                "autoDeprovisionUsers", "enablePushGroups")
               VALUES ($1, 1, $2, 'Okta', $3, true, true, $4)"#,
        )
        .bind(connection)
        .bind(project)
        .bind(ScimConnectionConfig::hash_secret(BEARER))
        .bind(setup.pushes_groups)
        .execute(&pool)
        .await?;
        let refreshed = Arc::new(Refreshed::default());
        let service = service(&pool, setup.is_hosted, refreshed.clone())?;
        Ok(Some(Self {
            _db: db,
            app: answering(&pool, service, setup.is_hosted),
            pool,
            project,
            connection,
            refreshed,
        }))
    }

    /// An account, with the name and address its person gave it.
    async fn account(&self, name: &str, email: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, name, email, slug) VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(name)
        .bind(email)
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A team: one people made, or one OneUptime keeps.
    async fn team(&self, name: &str, is_kept: bool) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" (_id, version, "projectId", name, slug, "isTeamEditable",
                   "isTeamDeleteable", "shouldHaveAtLeastOneMember")
               VALUES ($1, 1, $2, $3, $4, NOT $5, NOT $5, $5)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(id.to_string())
        .bind(is_kept)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn join(&self, user: Uuid, team: Uuid, has_accepted: bool) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "TeamMember"
               (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(team)
        .bind(user)
        .bind(has_accepted)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `user`, signed in, leaves `team`: what an Enterprise server answers them.
    async fn leave(&self, user: Uuid, team: Uuid) -> TestResult<(StatusCode, Value)> {
        const SECRET: &str = "scim-people";
        let (session, email) = (Uuid::new_v4(), self.address_of(user).await?);
        sqlx::query(
            r#"INSERT INTO "UserSession"
               (_id, version, "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
               VALUES ($1, 1, $2, $1::text, now() + interval '1 day', false)"#,
        )
        .bind(session)
        .bind(user)
        .execute(&self.pool)
        .await?;
        let token = SessionTokenFields {
            user_id: user.to_string(),
            email,
            name: "Somebody".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: session.to_string(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        };
        let token = sign_session_token(SECRET, &token, chrono::Utc::now().timestamp() - 1, 900);
        let access = PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            enterprise_edition: true,
            ..PgAuthSettings::default()
        };
        let access =
            PgAuthResolver::with_signing_key(self.pool.clone(), access, SECRET.to_string());
        let config = CoreDomainConfig {
            encryption_secret: SECRET.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        };
        let store = PgCoreStore::new(self.pool.clone()).with_encryption_secret(SECRET);
        let mut server =
            CoreDomainState::with_in_memory_providers(config, Arc::new(access), Arc::new(store));
        server.enterprise_features = server_features(true, false, LicensingRelay::new());
        let membership: Uuid = sqlx::query_scalar(
            r#"SELECT _id FROM "TeamMember" WHERE "userId" = $1 AND "teamId" = $2"#,
        )
        .bind(user)
        .bind(team)
        .fetch_one(&self.pool)
        .await?;
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/team-member/{membership}/leave"))
            .header("authorization", format!("Bearer {token}"))
            .header(HEADER_PROJECT_ID, self.project.to_string())
            .body(Body::empty())?;
        let routes = ou_domain_core::build_router(Arc::new(server));
        let answer = routes.oneshot(request).await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    /// Makes `team` one the connection puts people in.
    async fn default_team(&self, team: Uuid) -> TestResult {
        sqlx::query(r#"INSERT INTO "ProjectScimTeam" ("projectScimId", "teamId") VALUES ($1, $2)"#)
            .bind(self.connection)
            .bind(team)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn ask(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let uri = format!("/scim/v2/{}/{path}", self.connection);
        self.ask_at(method, &uri, body).await
    }

    async fn ask_at(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {BEARER}"))
            .header("content-type", "application/scim+json");
        let body = match body {
            Some(body) => Body::from(serde_json::to_vec(&body)?),
            None => Body::empty(),
        };
        let answer = self.app.clone().oneshot(request.body(body)?).await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// The person the connection makes of `described`.
    async fn created(&self, described: Value) -> TestResult<Uuid> {
        let (status, created) = self.ask(Method::POST, "Users", Some(described)).await?;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        Ok(Uuid::parse_str(created["id"].as_str().ok_or("no id")?)?)
    }

    /// The person `user` is after these operations of a `PATCH`.
    async fn patched(&self, user: Uuid, operations: Value) -> TestResult<Value> {
        let (path, body) = (format!("Users/{user}"), json!({ "Operations": operations }));
        let (status, answer) = self.ask(Method::PATCH, &path, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    }

    async fn address_of(&self, user: Uuid) -> TestResult<String> {
        Ok(
            sqlx::query_scalar(r#"SELECT email FROM "User" WHERE _id = $1"#)
                .bind(user)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The phone number of an account, and whether it says that an administrator added it.
    async fn number_of(&self, user: Uuid) -> TestResult<(Option<String>, bool)> {
        Ok(sqlx::query_as(
            r#"SELECT "companyPhoneNumber", "isCompanyPhoneNumberAddedByAdmin"
                 FROM "User" WHERE _id = $1"#,
        )
        .bind(user)
        .fetch_one(&self.pool)
        .await?)
    }

    /// A status page with a connection of its own, and where that is asked.
    async fn status_page(&self) -> TestResult<(Uuid, String)> {
        let (page, connection) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug)
               VALUES ($1, 1, $2, 'Status', $3)"#,
        )
        .bind(page)
        .bind(self.project)
        .bind(page.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageSCIM"
               (_id, version, "projectId", "statusPageId", name, "bearerToken",
                "autoProvisionUsers", "autoDeprovisionUsers")
               VALUES ($1, 1, $2, $3, 'Okta', $4, true, true)"#,
        )
        .bind(connection)
        .bind(self.project)
        .bind(page)
        .bind(ScimConnectionConfig::hash_secret(BEARER))
        .execute(&self.pool)
        .await?;
        Ok((page, format!("/status-page-scim/v2/{connection}")))
    }

    /// Somebody who may read `page`.
    async fn reader(&self, page: Uuid, email: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPagePrivateUser" (_id, version, "projectId", "statusPageId", email)
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(page)
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The address a status page's user signs in with, while they are one.
    async fn address_of_reader(&self, reader: Uuid) -> TestResult<Option<String>> {
        Ok(
            sqlx::query_scalar(r#"SELECT email FROM "StatusPagePrivateUser" WHERE _id = $1"#)
                .bind(reader)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Puts the project on `plan`.
    async fn on_plan(&self, plan: &str) -> TestResult {
        sqlx::query(r#"UPDATE "Project" SET "planName" = $2 WHERE _id = $1"#)
            .bind(self.project)
            .bind(plan)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whether the status page's connection takes people off the page.
    async fn page_removes(&self, removes: bool) -> TestResult {
        sqlx::query(r#"UPDATE "StatusPageSCIM" SET "autoDeprovisionUsers" = $1"#)
            .bind(removes)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The names of the groups `query` lists, and how many there are of them.
    async fn groups(&self, query: &str) -> TestResult<(Vec<String>, i64)> {
        let (status, listed) = self
            .ask(Method::GET, &format!("Groups{query}"), None)
            .await?;
        assert_eq!(status, StatusCode::OK, "{query} {listed}");
        let groups = listed["Resources"].as_array().ok_or("no list")?;
        let names = groups
            .iter()
            .filter_map(|group| group["displayName"].as_str());
        let total = listed["totalResults"].as_i64().ok_or("no total")?;
        Ok((names.map(str::to_string).collect(), total))
    }

    /// The names of the teams `user` is in, sorted.
    async fn teams_of(&self, user: Uuid) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT t.name FROM "TeamMember" m JOIN "Team" t ON t._id = m."teamId"
               WHERE m."userId" = $1 AND m."projectId" = $2
                 AND m."deletedAt" IS NULL AND t."deletedAt" IS NULL
               ORDER BY t.name"#,
        )
        .bind(user)
        .bind(self.project)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn team_name(&self, team: Uuid) -> TestResult<Option<String>> {
        Ok(
            sqlx::query_scalar(r#"SELECT name FROM "Team" WHERE _id = $1 AND "deletedAt" IS NULL"#)
                .bind(team)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// What the connection's log says of each request, oldest first: the operation, how it was
    /// asked, its status, and whom or which group it was about.
    async fn log(&self) -> TestResult<Vec<LogRow>> {
        Ok(sqlx::query_as(
            r#"SELECT "operationType", "httpMethod", "httpStatusCode",
                      COALESCE("affectedUserEmail", "affectedGroupName", '')
                 FROM "ProjectSCIMLog" WHERE "projectId" = $1 ORDER BY "createdAt", _id"#,
        )
        .bind(self.project)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The newest entry of the log `table`: how the request ended, what is said of it, and the
    /// details.
    async fn logged(&self, table: &str) -> TestResult<(String, String, Value)> {
        let sql = format!(
            r#"SELECT status, "statusMessage", "logBody" FROM "{table}"
               WHERE "projectId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#
        );
        let (status, said, details): (String, String, String) =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(self.project)
                .fetch_one(&self.pool)
                .await?;
        Ok((status, said, serde_json::from_str(&details)?))
    }

    /// The steps the log has of these operations of a `PATCH` of `user`.
    async fn steps_of(&self, user: Uuid, operations: Value) -> TestResult<Vec<String>> {
        self.patched(user, operations).await?;
        let (status, _, details) = self.logged("ProjectSCIMLog").await?;
        assert_eq!(status, "Success");
        Ok(steps(&details))
    }

    /// Turns a switch of the project's connection.
    async fn switch(&self, column: &str, is_on: bool) -> TestResult {
        let sql = format!(r#"UPDATE "ProjectSCIM" SET "{column}" = $2 WHERE _id = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.connection)
            .bind(is_on)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Asks for an access token as a connection's client does.
    async fn token(&self, form: String) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/scim/oauth/token")
            .header("content-type", "application/x-www-form-urlencoded");
        let answer = self.app.clone().oneshot(request.body(Body::from(form))?);
        let answer = answer.await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    fn was_refreshed(&self, user: Uuid) -> bool {
        let built = self.refreshed.0.lock();
        built.contains(&(user.to_string(), self.project.to_string()))
    }
}

/// What answers an identity provider with the connections in `pool`, writing through `service`.
fn answering(pool: &PgPool, service: Arc<PgService>, is_hosted: bool) -> Router {
    let state = PgScimApiState {
        license: licensed(is_hosted),
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("scim-people")),
        public_url: "https://oneuptime.test".to_string(),
        store: Arc::new(PgScimStore::new(pool.clone(), service, is_hosted)),
    };
    build_pg_scim_identity_router(Arc::new(state))
}

type LogRow = (String, String, i32, String);

/// What a request did, step by step, as the details of its entry in the log have it.
fn steps(details: &Value) -> Vec<String> {
    let steps = details["executionSteps"].as_array().into_iter().flatten();
    let steps = steps.filter_map(Value::as_str);
    steps.map(str::to_string).collect()
}

/// A `PATCH` that switches somebody on or off.
fn switched(is_active: bool) -> Value {
    json!([{ "op": "replace", "path": "active", "value": is_active }])
}

/// The hosted service, or a server of the Enterprise Edition in the days it runs without a license.
fn licensed(is_hosted: bool) -> Arc<LicenseProvider> {
    let inputs = LicenseInputs {
        enterprise_edition_first_seen_at: Some(chrono::Utc::now()),
        is_billing_enabled: is_hosted,
        ..LicenseInputs::default()
    };
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(inputs));
    Arc::new(LicenseProvider::new(loader, TrustedLicenseKeyRing::empty()))
}

fn members(ids: &[Uuid]) -> Value {
    ids.iter().map(|id| json!({ "value": id })).collect()
}

fn filter(expression: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(expression.as_bytes()).collect();
    format!("?filter={encoded}")
}

/// An identity provider looks a group up before it pushes it, and keeps the single match as its
/// own: one that is not there is not found, and never another.
#[tokio::test]
async fn a_group_is_found_by_its_own_name_and_no_other() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let support = scene.team("Support", false).await?;
    let sales = scene.team("sales", false).await?;
    let ada = scene.account("Ada", "ada@acme.test").await?;
    scene.join(ada, sales, true).await?;
    sqlx::query(r#"UPDATE "Team" SET "scimGroupLinkedAt" = now() WHERE _id = $1"#)
        .bind(support)
        .execute(&scene.pool)
        .await?;

    for (expression, expected) in [
        (r#"displayName eq "Engineering""#.to_string(), vec![]),
        (r#"displayName eq "Support""#.to_string(), vec!["Support"]),
        // Read as one name while no identity provider holds the team; another's group is its own.
        (r#"displayName eq "Sales""#.to_string(), vec!["sales"]),
        (r#"displayName eq "support""#.to_string(), vec![]),
        (format!(r#"id eq "{support}""#), vec!["Support"]),
        (format!(r#"members[value eq "{ada}"]"#), vec!["sales"]),
        (format!(r#"members.value eq "{ada}""#), vec!["sales"]),
        (format!(r#"members eq "{support}""#), vec![]),
        (r#"members eq "nobody""#.to_string(), vec![]),
        (
            format!(r#"displayName eq "Support" and members eq "{ada}""#),
            vec![],
        ),
        ("displayName eq 5".to_string(), vec![]),
    ] {
        let (names, total) = scene.groups(&filter(&expression)).await?;
        assert_eq!(names, expected, "{expression}");
        assert_eq!(usize::try_from(total)?, expected.len(), "{expression}");
    }
    // Every team of the project is a group, whether or not one was pushed for it.
    assert_eq!(scene.groups("").await?.0, ["Support", "sales"]);
    assert_eq!(
        scene.groups("?startIndex=2&count=5").await?,
        (vec!["sales".to_string()], 2)
    );

    for refused in [
        r#"description eq "x""#,
        r#"emails[value eq "x"]"#,
        "displayName sw",
    ] {
        let path = format!("Groups{}", filter(refused));
        let (status, answer) = scene.ask(Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(answer["scimType"], "invalidFilter", "{refused}");
    }
    let path = format!("Groups{}", filter(r#"description eq "x""#));
    let (_, answer) = scene.ask(Method::GET, &path, None).await?;
    assert_eq!(answer["detail"], GROUP_FILTER);

    // Members are left out when the request says so.
    for (query, shows_members) in [
        ("", true),
        ("?excludedAttributes=members", false),
        ("?attributes=id,displayName", false),
        ("?attributes=displayName,members", true),
    ] {
        let (_, listed) = scene
            .ask(Method::GET, &format!("Groups{query}"), None)
            .await?;
        let path = format!("Groups/{sales}{query}");
        let (_, group) = scene.ask(Method::GET, &path, None).await?;
        for group in [&listed["Resources"][1], &group] {
            assert_eq!(group.get("members").is_some(), shows_members, "{query}");
        }
    }
    Ok(())
}

/// Somebody invited by hand, or before the connection was made, is one of its people: found by
/// their address, put in a pushed group, and taken out when the identity provider deletes them -
/// and what they could do ends at once.
#[tokio::test]
async fn somebody_the_connection_never_wrote_is_found_changed_and_removed() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let staff = scene.team("Staff", false).await?;
    scene.default_team(staff).await?;
    let alice = scene.account("Alice Liddell", "alice@acme.test").await?;
    scene.join(alice, staff, true).await?;
    let bob = scene.account("Bob", "bob@acme.test").await?;
    scene.join(bob, staff, false).await?;
    let stranger = scene.account("Mallory", "mallory@elsewhere.test").await?;

    let (_, everybody) = scene.ask(Method::GET, "Users", None).await?;
    assert_eq!(everybody["totalResults"], 2);
    // A member who joined is shown by name; one only invited by the address alone.
    let names: Vec<&Value> = (0..2)
        .map(|n| &everybody["Resources"][n]["displayName"])
        .collect();
    assert_eq!(names, [&json!("Alice Liddell"), &Value::Null]);
    for (expression, total) in [
        (r#"userName eq "ALICE@acme.test""#.to_string(), 1),
        (r#"userName eq "mallory@elsewhere.test""#.to_string(), 0),
        (format!(r#"id eq "{stranger}""#), 0),
        (r#"id eq "not-an-id""#.to_string(), 0),
        (r#"externalId eq "00u1""#.to_string(), 0),
    ] {
        let path = format!("Users{}", filter(&expression));
        let (status, found) = scene.ask(Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{expression}");
        assert_eq!(found["totalResults"], total, "{expression} {found}");
    }
    let (status, _) = scene
        .ask(Method::GET, &format!("Users/{stranger}"), None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A pushed group takes the project's people, and nobody else's account.
    let group = json!({ "displayName": "On Call", "members": members(&[alice, stranger]) });
    let (status, group) = scene.ask(Method::POST, "Groups", Some(group)).await?;
    assert_eq!(status, StatusCode::CREATED, "{group}");
    let shown = json!([{
        "value": alice, "display": "alice@acme.test",
        "$ref": format!("https://oneuptime.test/identity/scim/v2/{}/Users/{alice}", scene.connection),
    }]);
    assert_eq!(group["members"], shown);
    assert!(scene.teams_of(stranger).await?.is_empty());

    // Deactivated: out of the connection's teams, at once, and still its person.
    let off = json!({ "Operations": [{ "op": "Replace", "path": "active", "value": "False" }] });
    let path = format!("Users/{alice}");
    let (status, answer) = scene.ask(Method::PATCH, &path, Some(off)).await?;
    assert_eq!((status, &answer["active"]), (StatusCode::OK, &json!(false)));
    assert_eq!(scene.teams_of(alice).await?, ["On Call"]);
    assert!(scene.was_refreshed(alice));

    let (status, _) = scene
        .ask(Method::DELETE, &format!("Users/{bob}"), None)
        .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(scene.teams_of(bob).await?.is_empty());
    assert!(scene.was_refreshed(bob));
    let (status, _) = scene
        .ask(Method::DELETE, &format!("Users/{bob}"), None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

/// The teams OneUptime keeps are not an identity provider's to rename or delete, whatever it calls
/// its group, and a team that must keep somebody keeps its last member.
#[tokio::test]
async fn the_teams_oneuptime_keeps_stay() -> TestResult {
    let setup = Setup {
        pushes_groups: true,
        ..Setup::default()
    };
    let Some(scene) = Scene::new(setup).await? else {
        return Ok(());
    };
    let owners = scene.team("Owners", true).await?;
    let ada = scene.account("Ada", "ada@acme.test").await?;
    scene.join(ada, owners, true).await?;
    let path = format!("Groups/{owners}");
    let renamed = "Owners team cannot be updated because its a critical team for this project.";

    let put = json!({ "displayName": "Everybody", "members": members(&[ada]) });
    let patch = json!({ "Operations": [{ "op": "replace", "value": { "displayName": "X" } }] });
    for (method, body, detail) in [
        (Method::PUT, Some(put), renamed),
        (Method::PATCH, Some(patch), renamed),
        (Method::DELETE, None, "This group cannot be deleted"),
    ] {
        let (status, answer) = scene.ask(method.clone(), &path, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {answer}");
        assert_eq!(answer["detail"], detail, "{method}");
        assert_eq!(scene.team_name(owners).await?.as_deref(), Some("Owners"));
        assert_eq!(scene.teams_of(ada).await?, ["Owners"], "{method}");
    }
    // A push of the name takes the team: it is the group. Its members stay.
    let push = json!({ "displayName": "Owners", "members": [] });
    let (status, group) = scene.ask(Method::POST, "Groups", Some(push)).await?;
    assert_eq!((status, &group["id"]), (StatusCode::OK, &json!(owners)));
    assert_eq!(scene.teams_of(ada).await?, ["Owners"]);
    Ok(())
}

/// Groups say who is in: somebody taken out of their last one leaves the project, and is not kept
/// in it with a seat; whoever stays in a replaced group keeps their membership.
#[tokio::test]
async fn somebody_out_of_their_last_group_is_out_of_the_project() -> TestResult {
    let setup = Setup {
        pushes_groups: true,
        ..Setup::default()
    };
    let Some(scene) = Scene::new(setup).await? else {
        return Ok(());
    };
    let mut people = Vec::new();
    for name in ["ada", "bob", "cyd"] {
        let user = json!({ "userName": format!("{name}@acme.test"), "displayName": name });
        let (status, user) = scene.ask(Method::POST, "Users", Some(user)).await?;
        assert_eq!(status, StatusCode::CREATED, "{user}");
        people.push(Uuid::parse_str(user["id"].as_str().ok_or("no id")?)?);
    }
    let [ada, bob, cyd] = people[..] else {
        return Err("three people".into());
    };
    // Nobody pushed a group for them yet.
    assert_eq!(scene.teams_of(ada).await?, ["Unassigned"]);

    let group = json!({ "displayName": "Ops", "members": members(&[ada, bob, cyd]) });
    let (_, group) = scene.ask(Method::POST, "Groups", Some(group)).await?;
    let path = format!("Groups/{}", group["id"].as_str().ok_or("no id")?);
    for person in [ada, bob, cyd] {
        assert_eq!(scene.teams_of(person).await?, ["Ops"]);
    }
    let kept = r#"SELECT m._id FROM "TeamMember" m WHERE m."userId" = $1"#;
    let before: Uuid = sqlx::query_scalar(kept)
        .bind(ada)
        .fetch_one(&scene.pool)
        .await?;

    let only_ada = json!({ "displayName": "Ops", "members": members(&[ada, bob]) });
    let (status, _) = scene.ask(Method::PUT, &path, Some(only_ada)).await?;
    assert_eq!(status, StatusCode::OK);
    let out = format!(r#"members[value eq "{bob}"]"#);
    let out = json!({ "Operations": [{ "op": "remove", "path": out }] });
    let (status, group) = scene.ask(Method::PATCH, &path, Some(out)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(group["members"].as_array().map(Vec::len), Some(1));
    for person in [bob, cyd] {
        assert!(scene.teams_of(person).await?.is_empty());
        assert!(scene.was_refreshed(person));
    }
    let after: Uuid = sqlx::query_scalar(kept)
        .bind(ada)
        .fetch_one(&scene.pool)
        .await?;
    assert_eq!(before, after);

    let replaced = json!({ "Operations": [
        { "op": "replace", "path": "members", "value": members(&[cyd]) },
        { "op": "add", "path": "members", "value": members(&[bob]) },
        { "op": "replace", "path": "displayName", "value": "Operations" },
        { "op": "replace", "path": "description", "value": "left alone" },
    ] });
    let (status, group) = scene.ask(Method::PATCH, &path, Some(replaced)).await?;
    assert_eq!(
        (status, &group["displayName"]),
        (StatusCode::OK, &json!("Operations"))
    );
    assert!(scene.teams_of(ada).await?.is_empty());
    assert_eq!(scene.teams_of(bob).await?, ["Operations"]);

    let (status, _) = scene.ask(Method::DELETE, &path, None).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(scene.teams_of(cyd).await?.is_empty());
    let (status, _) = scene.ask(Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

/// On the hosted service a project below the Scale plan keeps its identity provider's removals:
/// what only takes access away, or changes nothing, goes through, and anything else is refused
/// before it is written.
#[tokio::test]
async fn below_the_plan_access_is_still_taken_away() -> TestResult {
    let setup = Setup {
        is_hosted: true,
        plan: "Free",
        ..Setup::default()
    };
    let Some(scene) = Scene::new(setup).await? else {
        return Ok(());
    };
    let staff = scene.team("Staff", false).await?;
    scene.default_team(staff).await?;
    let ada = scene.account("Ada", "ada@acme.test").await?;
    let bob = scene.account("Bob", "bob@acme.test").await?;
    let cyd = scene.account("Cyd", "cyd@acme.test").await?;
    for person in [ada, bob] {
        scene.join(person, staff, true).await?;
    }
    let refused = StatusCode::PAYMENT_REQUIRED;
    let (user, group) = (format!("Users/{ada}"), format!("Groups/{staff}"));
    let as_they_are = json!({ "userName": "Ada@acme.test", "displayName": "Ada", "active": true });
    let op = |value: Value| json!({ "Operations": [{ "op": "replace", "value": value }] });
    for (method, path, body, expected) in [
        // Okta sends the whole person with every sync.
        (Method::PUT, &user, as_they_are, StatusCode::OK),
        (
            Method::PUT,
            &user,
            json!({ "userName": "new@acme.test" }),
            refused,
        ),
        (
            Method::PATCH,
            &user,
            op(json!({ "name": { "formatted": "Countess" } })),
            refused,
        ),
        // The name OneUptime keeps is the full name: a display name beside it changes nothing.
        (
            Method::PATCH,
            &user,
            op(json!({ "displayName": "Countess" })),
            StatusCode::OK,
        ),
        (
            Method::PUT,
            &group,
            json!({ "displayName": "Staff", "members": members(&[ada, bob, cyd]) }),
            refused,
        ),
        (
            Method::PUT,
            &group,
            json!({ "displayName": "Crew", "members": members(&[ada, bob]) }),
            refused,
        ),
        (
            Method::PUT,
            &group,
            json!({ "displayName": "Crew", "members": members(&[ada]) }),
            StatusCode::OK,
        ),
        (
            Method::PUT,
            &group,
            json!({ "members": members(&[ada]) }),
            StatusCode::OK,
        ),
    ] {
        let (status, answer) = scene.ask(method.clone(), path, Some(body.clone())).await?;
        assert_eq!(status, expected, "{method} {path} {body} {answer}");
    }
    assert_eq!(scene.team_name(staff).await?.as_deref(), Some("Staff"));
    assert!(scene.teams_of(bob).await?.is_empty());
    assert_eq!(scene.teams_of(ada).await?, ["Staff"]);

    // A deactivation takes them out and leaves the rest as it was; they come back only on the plan.
    let off = json!({ "userName": "x@acme.test", "displayName": "X", "active": false });
    let (status, answer) = scene.ask(Method::PUT, &user, Some(off)).await?;
    assert_eq!(
        (status, &answer["userName"]),
        (StatusCode::OK, &json!("ada@acme.test"))
    );
    assert!(scene.teams_of(ada).await?.is_empty());
    let (status, _) = scene
        .ask(Method::PATCH, &user, Some(op(json!({ "active": true }))))
        .await?;
    assert_eq!(status, refused);
    let people = json!({ "userName": "new@acme.test" });
    let (status, _) = scene.ask(Method::POST, "Users", Some(people)).await?;
    assert_eq!(status, refused);
    let (status, _) = scene
        .ask(Method::POST, "Groups", Some(json!({ "displayName": "G" })))
        .await?;
    assert_eq!(status, refused);
    assert!(scene.teams_of(ada).await?.is_empty());
    Ok(())
}

/// What the project is told of an account is what its identity provider sent, so it does not learn
/// whether an address had one, or whose it is; and the account takes a new name or address only
/// where it is this project's alone.
#[tokio::test]
async fn an_account_elsewhere_is_never_described_or_changed() -> TestResult {
    let setup = Setup {
        is_hosted: true,
        plan: "Scale",
        ..Setup::default()
    };
    let Some(scene) = Scene::new(setup).await? else {
        return Ok(());
    };
    let staff = scene.team("Staff", false).await?;
    scene.default_team(staff).await?;
    let known = scene
        .account("Grace Hopper", "grace@elsewhere.test")
        .await?;
    let mut answers = Vec::new();
    for address in ["grace@elsewhere.test", "nobody@elsewhere.test"] {
        let person =
            json!({ "userName": address, "name": { "givenName": "G", "familyName": "H" } });
        let (status, mut created) = scene.ask(Method::POST, "Users", Some(person)).await?;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert!(!created.to_string().contains("Hopper"), "{created}");
        let id = Uuid::parse_str(created["id"].as_str().ok_or("no id")?)?;
        // Both are invited, by the name the identity provider gave them.
        let invitation: (bool, Option<String>) = sqlx::query_as(
            r#"SELECT "hasAcceptedInvitation", "inviteeName" FROM "TeamMember" WHERE "userId" = $1"#,
        )
        .bind(id)
        .fetch_one(&scene.pool)
        .await?;
        assert_eq!(invitation, (false, Some("G H".to_string())), "{address}");
        for field in ["id", "userName", "emails", "meta"] {
            created.as_object_mut().ok_or("no user")?.remove(field);
        }
        answers.push(created);
    }
    assert_eq!(answers[0], answers[1]);
    let taken = json!({ "userName": "grace@elsewhere.test" });
    let (status, _) = scene.ask(Method::POST, "Users", Some(taken)).await?;
    assert_eq!(status, StatusCode::CONFLICT);

    let path = format!("Users/{known}");
    let change = json!({ "Operations": [
        { "op": "replace", "path": "userName", "value": "taken-over@acme.test" },
        { "op": "replace", "path": "name.familyName", "value": "Mallory" },
    ] });
    let (status, answer) = scene.ask(Method::PATCH, &path, Some(change)).await?;
    assert_eq!(
        (status, &answer["userName"]),
        (StatusCode::OK, &json!("taken-over@acme.test"))
    );
    let account: (String, String) =
        sqlx::query_as(r#"SELECT name, email FROM "User" WHERE _id = $1"#)
            .bind(known)
            .fetch_one(&scene.pool)
            .await?;
    let own = (
        "Grace Hopper".to_string(),
        "grace@elsewhere.test".to_string(),
    );
    assert_eq!(account, own);
    let invited_as: Option<String> =
        sqlx::query_scalar(r#"SELECT "inviteeName" FROM "TeamMember" WHERE "userId" = $1"#)
            .bind(known)
            .fetch_one(&scene.pool)
            .await?;
    assert_eq!(invited_as.as_deref(), Some("G Mallory"));
    Ok(())
}

/// On a self-hosted install an account that is this project's alone follows its identity provider,
/// but never to an address somebody else signs in with.
#[tokio::test]
async fn an_account_of_the_project_alone_follows_its_identity_provider() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let staff = scene.team("Staff", false).await?;
    scene.default_team(staff).await?;
    scene.account("Other", "taken@acme.test").await?;
    let person = json!({
        "userName": "ada@acme.test", "externalId": "00u1", "displayName": "Ada",
        "phoneNumbers": [{ "value": "+1 555 0100", "type": "work" }],
    });
    let (status, created) = scene.ask(Method::POST, "Users", Some(person)).await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = Uuid::parse_str(created["id"].as_str().ok_or("no id")?)?;
    assert_eq!(scene.teams_of(id).await?, ["Staff"]);
    assert_eq!(created["externalId"], "00u1");
    let account = || async {
        let account: (String, String, Option<String>) = sqlx::query_as(
            r#"SELECT name, email, "companyPhoneNumber" FROM "User" WHERE _id = $1"#,
        )
        .bind(id)
        .fetch_one(&scene.pool)
        .await?;
        Ok::<_, sqlx::Error>(account)
    };
    let path = format!("Users/{id}");
    for (address, has) in [
        ("new@acme.test", "new@acme.test"),
        ("taken@acme.test", "new@acme.test"),
    ] {
        let put = json!({ "userName": address, "displayName": "Ada L" });
        let (status, answer) = scene.ask(Method::PUT, &path, Some(put)).await?;
        assert_eq!(
            (status, &answer["userName"]),
            (StatusCode::OK, &json!(address))
        );
        let phone = Some("+15550100".to_string());
        assert_eq!(
            account().await?,
            ("Ada L".to_string(), has.to_string(), phone)
        );
    }
    let (_, found) = scene
        .ask(
            Method::GET,
            &format!("Users{}", filter(r#"externalId eq "00u1""#)),
            None,
        )
        .await?;
    assert_eq!(
        found["totalResults"], 0,
        "a PUT is the whole person: {found}"
    );

    // The last of a team that must keep somebody is not taken out of it, and the answer says so.
    sqlx::query(r#"UPDATE "Team" SET "shouldHaveAtLeastOneMember" = true WHERE _id = $1"#)
        .bind(staff)
        .execute(&scene.pool)
        .await?;
    let (status, _) = scene.ask(Method::DELETE, &path, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(scene.teams_of(id).await?, ["Staff"]);
    let (status, _) = scene.ask(Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

/// An address that another account takes while a request is at it is that account's, as one it had
/// before: the person goes on signing in with their own, and the rest of what the identity provider
/// sent is saved. A deleted account that is still on record keeps its address too.
#[tokio::test]
async fn an_address_somebody_else_takes_meanwhile_is_theirs() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let staff = scene.team("Staff", false).await?;
    scene.default_team(staff).await?;
    let ada = scene
        .created(json!({ "userName": "ada@acme.test", "displayName": "Ada" }))
        .await?;
    let path = format!("Users/{ada}");

    let mut elsewhere = scene.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Other', 'new@acme.test', 'other')"#,
    )
    .bind(Uuid::new_v4())
    .execute(&mut *elsewhere)
    .await?;
    let taken_once_somebody_waits = async {
        let waits = r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
            WHERE datname = current_database() AND wait_event_type = 'Lock')"#;
        let mut is_waited_for = false;
        for _ in 0..500 {
            is_waited_for = sqlx::query_scalar(waits).fetch_one(&scene.pool).await?;
            if is_waited_for {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        elsewhere.commit().await?;
        Ok::<bool, sqlx::Error>(is_waited_for)
    };
    let put = json!({ "userName": "new@acme.test", "displayName": "Ada L" });
    let (answered, is_waited_for) = tokio::join!(
        scene.ask(Method::PUT, &path, Some(put)),
        taken_once_somebody_waits
    );
    assert!(is_waited_for?, "the request did not meet the other account");
    let (status, answer) = answered?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, saved) = scene.ask(Method::GET, &path, None).await?;
    assert_eq!(
        (&saved["userName"], &saved["displayName"]),
        (&json!("new@acme.test"), &json!("Ada L"))
    );
    assert_eq!(scene.address_of(ada).await?, "ada@acme.test");

    let gone = scene.account("Gone", "gone@acme.test").await?;
    sqlx::query(r#"UPDATE "User" SET "deletedAt" = now() WHERE _id = $1"#)
        .bind(gone)
        .execute(&scene.pool)
        .await?;
    let put = json!({ "userName": "gone@acme.test", "displayName": "Ada L" });
    let (status, answer) = scene.ask(Method::PUT, &path, Some(put)).await?;
    assert_eq!(
        (status, &answer["userName"]),
        (StatusCode::OK, &json!("gone@acme.test"))
    );
    assert_eq!(scene.address_of(ada).await?, "ada@acme.test");
    Ok(())
}

/// An address that the database does not take fails the request, so that the identity provider
/// sends it again: nobody is said to have an address that their account does not have.
#[tokio::test]
async fn an_address_that_could_not_be_written_fails_the_request() -> TestResult {
    let scene = or_skip!(Scene::new(Setup::default()).await?);
    let staff = scene.team("Staff", false).await?;
    scene.default_team(staff).await?;
    let ada = json!({ "userName": "ada@acme.test", "displayName": "Ada" });
    let ada = scene.created(ada).await?;
    let path = format!("Users/{ada}");
    let put = json!({ "userName": "new@acme.test", "displayName": "Ada" });
    for (first, status, address) in [
        (
            r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql
                   AS $$ BEGIN RAISE EXCEPTION 'the database refuses this row'; END $$;
               CREATE TRIGGER refuse BEFORE UPDATE OF email ON "User"
                   FOR EACH ROW EXECUTE FUNCTION refuse()"#,
            StatusCode::INTERNAL_SERVER_ERROR,
            "ada@acme.test",
        ),
        (
            r#"DROP TRIGGER refuse ON "User""#,
            StatusCode::OK,
            "new@acme.test",
        ),
    ] {
        sqlx::raw_sql(first).execute(&scene.pool).await?;
        let (answered, answer) = scene.ask(Method::PUT, &path, Some(put.clone())).await?;
        assert_eq!(answered, status, "{answer}");
        if status != StatusCode::OK {
            assert_eq!(answer["detail"], SCIM_INTERNAL_ERROR_MESSAGE);
        }
        let (_, kept) = scene.ask(Method::GET, &path, None).await?;
        assert_eq!(kept["userName"], address);
        assert_eq!(scene.address_of(ada).await?, address);
    }
    Ok(())
}

/// The log has a row for every request, so an admin sees whom their identity provider took out of
/// what, and what it could not do.
#[tokio::test]
async fn the_log_has_every_request() -> TestResult {
    let setup = Setup {
        pushes_groups: true,
        ..Setup::default()
    };
    let Some(scene) = Scene::new(setup).await? else {
        return Ok(());
    };
    let user = json!({ "userName": "ada@acme.test" });
    let (_, user) = scene.ask(Method::POST, "Users", Some(user)).await?;
    let ada = Uuid::parse_str(user["id"].as_str().ok_or("no id")?)?;
    let group = json!({ "displayName": "Ops", "members": members(&[ada]) });
    let (_, group) = scene.ask(Method::POST, "Groups", Some(group)).await?;
    let (user, group) = (
        format!("Users/{ada}"),
        format!("Groups/{}", group["id"].as_str().ok_or("no id")?),
    );
    let nobody = json!({ "displayName": "Ops", "members": [] });
    let no_ops = json!({ "Operations": [] });
    let gone = json!({ "Operations": [{ "method": "DELETE", "path": format!("/{group}") }],
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"] });
    for (method, path, body) in [
        (Method::GET, "Users", None),
        (Method::GET, user.as_str(), None),
        (Method::PATCH, user.as_str(), Some(no_ops.clone())),
        (Method::GET, "Groups", None),
        (Method::GET, group.as_str(), None),
        (Method::PUT, group.as_str(), Some(nobody)),
        (Method::PATCH, group.as_str(), Some(no_ops)),
        (Method::POST, "Bulk", Some(gone)),
        (Method::DELETE, group.as_str(), None),
        (Method::DELETE, user.as_str(), None),
    ] {
        scene.ask(method, path, body).await?;
    }
    let log = scene.log().await?;
    let row = |operation: &str, method: &str, status: i32, about: &str| {
        (
            operation.to_string(),
            method.to_string(),
            status,
            about.to_string(),
        )
    };
    let expected = [
        row("CreateUser", "POST", 201, "ada@acme.test"),
        row("CreateGroup", "POST", 201, "Ops"),
        row("ListUsers", "GET", 200, ""),
        row("GetUser", "GET", 200, "ada@acme.test"),
        row("UpdateUser", "PATCH", 200, "ada@acme.test"),
        row("ListGroups", "GET", 200, ""),
        row("GetGroup", "GET", 200, "Ops"),
        row("UpdateGroup", "PUT", 200, "Ops"),
        row("UpdateGroup", "PATCH", 200, "Ops"),
        row("BulkOperation", "POST", 200, ""),
        row("DeleteGroup", "DELETE", 404, ""),
        row("DeleteUser", "DELETE", 204, "ada@acme.test"),
    ];
    assert_eq!(log, expected);
    Ok(())
}

/// The details of an entry say what was done to somebody and what was not: which teams they came
/// into or left, and why they are still in one.
#[tokio::test]
async fn the_log_says_step_by_step_what_was_done_to_a_person() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (ops, help) = (
        scene.team("Ops", false).await?,
        scene.team("Help", false).await?,
    );
    scene.default_team(ops).await?;
    scene.default_team(help).await?;
    let ada = json!({ "userName": "ada@acme.test", "displayName": "Ada" });
    let ada = scene.created(ada).await?;
    let (status, said, details) = scene.logged("ProjectSCIMLog").await?;
    assert_eq!(
        (status.as_str(), said.as_str()),
        ("Success", "User provisioned")
    );
    let expected = [
        "The person signs in to OneUptime with ada@acme.test.",
        r#"Added the user to the team "Help"."#,
        r#"Added the user to the team "Ops"."#,
    ];
    assert_eq!(steps(&details), expected);
    let who = json!({ "userId": ada, "email": "ada@acme.test", "name": "Ada", "active": true });
    assert_eq!(details["userDetails"], who);

    let nothing_new = "Nothing of what the identity provider sent of the user is new.";
    let is_switched = "New in what the identity provider sent of the user: active.";
    let out = [
        r#"Took the user out of the team "Help"."#,
        r#"Took the user out of the team "Ops"."#,
    ];
    assert_eq!(scene.steps_of(ada, json!([])).await?, [nothing_new]);
    let left = scene.steps_of(ada, switched(false)).await?;
    assert_eq!(left, [is_switched, out[0], out[1]]);
    let again = scene.steps_of(ada, switched(false)).await?;
    assert_eq!(
        again,
        [nothing_new, "There was no team to take the user out of."]
    );
    scene.join(ada, ops, true).await?;
    let back = [
        is_switched,
        r#"Added the user to the team "Help"."#,
        r#"The user is in the team "Ops" already."#,
    ];
    assert_eq!(scene.steps_of(ada, switched(true)).await?, back);

    // A connection that removes nobody says that nobody was removed.
    scene.switch("autoDeprovisionUsers", false).await?;
    let kept = scene.steps_of(ada, switched(false)).await?;
    let nobody =
        "Auto-deprovisioning is off for this connection, so nothing is taken from the user.";
    assert_eq!(kept, [is_switched, nobody]);
    assert_eq!(scene.teams_of(ada).await?, ["Help", "Ops"]);
    let path = format!("Users/{ada}");
    let (code, refused) = scene.ask(Method::DELETE, &path, None).await?;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (status, said, details) = scene.logged("ProjectSCIMLog").await?;
    assert_eq!(
        (status.as_str(), json!(said)),
        ("Error", refused["detail"].clone())
    );
    assert_eq!(steps(&details), [format!("Stopped: {said}")]);
    assert_eq!(details["userDetails"], json!({ "userId": ada }));

    scene.switch("autoDeprovisionUsers", true).await?;
    scene.ask(Method::DELETE, &path, None).await?;
    let (_, _, details) = scene.logged("ProjectSCIMLog").await?;
    let gone = "The connection has no record of the user any more. Their OneUptime account stays.";
    assert_eq!(steps(&details), [out[0], out[1], gone]);
    let who = json!({ "userId": ada, "email": "ada@acme.test" });
    assert_eq!(details["userDetails"], who);
    let idle = json!({ "userName": "grace@acme.test", "active": false });
    scene.created(idle).await?;
    let (_, _, details) = scene.logged("ProjectSCIMLog").await?;
    let expected = [
        "The person signs in to OneUptime with grace@acme.test.",
        "The identity provider created the user as inactive, so they are added to no team.",
    ];
    assert_eq!(steps(&details), expected);
    Ok(())
}

/// Somebody off all their teams is back on the connection's with the identity provider's next
/// update of them, whatever it is about. So whoever leaves one team after the other cannot leave
/// the last one while it blocks something for them: they would be back without that block.
#[tokio::test]
async fn nobody_comes_back_without_the_block_of_a_team_they_left() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (staff, contractors) = (
        scene.team("Staff", false).await?,
        scene.team("Contractors", false).await?,
    );
    scene.default_team(staff).await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission"
           (_id, version, "projectId", "teamId", permission, "isBlockPermission", scope)
           VALUES ($1, 1, $2, $3, 'ManageProjectBilling', true, 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(scene.project)
    .bind(contractors)
    .execute(&scene.pool)
    .await?;
    let ada = scene
        .created(json!({ "userName": "ada@acme.test" }))
        .await?;
    scene.join(ada, contractors, true).await?;

    let (status, body) = scene.leave(ada, staff).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = scene.leave(ada, contractors).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(scene.teams_of(ada).await?, ["Contractors"]);
    scene.patched(ada, switched(true)).await?;
    assert_eq!(scene.teams_of(ada).await?, ["Contractors", "Staff"]);
    Ok(())
}

/// The log says that an account may not have taken a new address, name or number, in the same
/// words whether it did or not: which of the two would tell whether the person's account is used
/// elsewhere. On the hosted service, where no account ever takes an address, it says so.
#[tokio::test]
async fn the_log_says_what_an_account_may_not_have_taken() -> TestResult {
    for (is_hosted, has, of_address) in [
        (
            false,
            "new@acme.test",
            "The SCIM user keeps the new address",
        ),
        (
            true,
            "ada@acme.test",
            "Email change not applied to the OneUptime account",
        ),
    ] {
        let setup = Setup {
            is_hosted,
            plan: "Scale",
            ..Setup::default()
        };
        let Some(scene) = Scene::new(setup).await? else {
            return Ok(());
        };
        scene.account("Other", "taken@acme.test").await?;
        let ada = scene
            .created(json!({ "userName": "ada@acme.test" }))
            .await?;
        let change = |address: &str, name: &str, number: &str| {
            json!([
                { "op": "replace", "path": "userName", "value": address },
                { "op": "replace", "path": "displayName", "value": name },
                { "op": "replace", "path": "phoneNumbers",
                  "value": [{ "type": "work", "value": number }] },
            ])
        };
        let taken = scene
            .steps_of(ada, change("new@acme.test", "Ada", "+15550100"))
            .await?;
        let begins = [
            "New in what the identity provider sent of the user: displayName, phoneNumbers, userName.",
            of_address,
            "The SCIM user keeps the new name the identity provider sent.",
            "The SCIM user keeps the new phone number the identity provider sent.",
        ];
        assert_eq!(taken.len(), begins.len(), "{taken:?}");
        for (step, begin) in taken.iter().zip(begins) {
            assert!(step.starts_with(begin), "{step}");
        }
        let change = change("taken@acme.test", "Ada L", "+15550101");
        assert_eq!(scene.steps_of(ada, change.clone()).await?, taken);
        assert_eq!(scene.address_of(ada).await?, has);
        let again = scene.steps_of(ada, change).await?;
        let nothing_new = "Nothing of what the identity provider sent of the user is new.";
        assert_eq!(again, [nothing_new]);

        if is_hosted {
            // Below the plan SCIM needs, only the deactivation is done.
            sqlx::query(r#"UPDATE "Project" SET "planName" = 'Free' WHERE _id = $1"#)
                .bind(scene.project)
                .execute(&scene.pool)
                .await?;
            let out = json!([
                { "op": "replace", "path": "active", "value": false },
                { "op": "replace", "path": "displayName", "value": "Mallory" },
            ]);
            let out = scene.steps_of(ada, out).await?;
            assert!(out[0].starts_with("The project's plan does not include SCIM"));
            assert_eq!(out[1..], [r#"Took the user out of the team "Unassigned"."#]);
        }
    }
    Ok(())
}

/// With Push Groups, the log says that somebody waits in "Unassigned" until a group takes them,
/// and what each push did to a team and its members.
#[tokio::test]
async fn the_log_says_what_a_pushed_group_did() -> TestResult {
    let setup = Setup {
        pushes_groups: true,
        ..Setup::default()
    };
    let Some(scene) = Scene::new(setup).await? else {
        return Ok(());
    };
    let made_by_hand = scene.team("ops", false).await?;
    let ada = scene
        .created(json!({ "userName": "ada@acme.test" }))
        .await?;
    let (_, _, details) = scene.logged("ProjectSCIMLog").await?;
    let expected = [
        "The person signs in to OneUptime with ada@acme.test.",
        r#"The connection puts nobody into a team itself, so the user waits in "Unassigned" until they are given one."#,
        r#"Added the user to the team "Unassigned"."#,
    ];
    assert_eq!(steps(&details), expected);

    let (group, nobody) = (format!("Groups/{made_by_hand}"), Uuid::new_v4());
    let pushed = json!({ "displayName": "Ops", "members": members(&[ada, nobody]) });
    let named =
        |name: &str, ids: &[Uuid]| Some(json!({ "displayName": name, "members": members(ids) }));
    let out = json!({ "Operations": [
        { "op": "remove", "path": format!(r#"members[value eq "{ada}"]"#) },
    ] });
    let requests = [
        (
            Method::POST,
            "Groups",
            Some(pushed),
            vec![
                r#"The team "ops" has the group's name, so it is the group from now on."#,
                r#"Renamed the team "ops" to "Ops"."#,
                "Members to add: 2. Added: 1, in the team already: 0, left out because the connection has no such user: 1.",
                r#"Members who do not wait in "Unassigned" any more: 1."#,
            ],
        ),
        (
            Method::PATCH,
            group.as_str(),
            Some(json!({ "Operations": [] })),
            vec!["Nothing in the request changes the group's name or its members."],
        ),
        (
            Method::PATCH,
            group.as_str(),
            Some(out),
            vec!["Members taken out of the team: 1."],
        ),
        (
            Method::PUT,
            group.as_str(),
            named("Operations", &[ada]),
            vec![
                r#"Renamed the team "Ops" to "Operations"."#,
                "Members who stay in the team: 0, taken out of it: 0.",
                "Members to add: 1. Added: 1, in the team already: 0, left out because the connection has no such user: 0.",
            ],
        ),
        (
            Method::DELETE,
            group.as_str(),
            None,
            vec![r#"Took all members (1) out of the team "Operations", and deleted it."#],
        ),
        (
            Method::POST,
            "Groups",
            named("Sales", &[]),
            vec![r#"Made the team "Sales"."#],
        ),
    ];
    for (method, path, body, expected) in requests {
        let (code, answer) = scene.ask(method.clone(), path, body).await?;
        assert!(code.is_success(), "{method} {path}: {answer}");
        let (status, _, details) = scene.logged("ProjectSCIMLog").await?;
        assert_eq!(status, "Success");
        assert_eq!(steps(&details), expected, "{method} {path}");
        if method == Method::PUT {
            let which =
                json!({ "groupId": made_by_hand, "displayName": "Operations", "memberCount": 1 });
            assert_eq!(details["groupDetails"], which);
        }
    }

    let decided = "Push Groups is on for this connection: the identity provider's groups decide which teams the user is in.";
    let left = scene.steps_of(ada, switched(false)).await?;
    let is_switched = "New in what the identity provider sent of the user: active.";
    assert_eq!(
        left,
        [
            is_switched,
            decided,
            "There was no team to take the user out of."
        ]
    );
    let path = format!("Users/{ada}");
    scene.ask(Method::DELETE, &path, None).await?;
    let (_, _, details) = scene.logged("ProjectSCIMLog").await?;
    let expected = [
        decided,
        "There was no team to take the user out of.",
        "The connection has no record of the user any more. Their OneUptime account stays.",
    ];
    assert_eq!(steps(&details), expected);
    Ok(())
}

/// A status page's connection says in its own log what it did to a user.
#[tokio::test]
async fn the_log_says_what_was_done_to_a_status_pages_user() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (_, connection) = scene.status_page().await?;
    let users = format!("{connection}/Users");
    let described = || Some(json!({ "userName": "ada@acme.test" }));
    let (_, ada) = scene.ask_at(Method::POST, &users, described()).await?;
    let ada = ada["id"].as_str().ok_or("no id")?.to_string();
    let path = format!("{users}/{ada}");
    let (_, _, details) = scene.logged("StatusPageSCIMLog").await?;
    assert_eq!(steps(&details), ["Added ada@acme.test to the status page."]);
    assert_eq!(details["userDetails"]["userId"], json!(ada));

    let patch = |operations: Value| Some(json!({ "Operations": operations }));
    let address = json!([{ "op": "replace", "path": "userName", "value": "new@acme.test" }]);
    scene.page_removes(false).await?;
    for (method, uri, body, expected) in [
        (
            Method::POST,
            &users,
            described(),
            "ada@acme.test is a user of the status page already.",
        ),
        (
            Method::PATCH,
            &path,
            patch(address),
            "The user's address was ada@acme.test, and is new@acme.test now.",
        ),
        (
            Method::PATCH,
            &path,
            patch(switched(true)),
            "The request changes nothing: of a status page's user, only the address is kept.",
        ),
        (
            Method::PATCH,
            &path,
            patch(switched(false)),
            "Auto-deprovisioning is off for this connection, so nothing is taken from the user.",
        ),
    ] {
        let (code, answer) = scene.ask_at(method, uri, body).await?;
        assert!(code.is_success(), "{answer}");
        let (status, _, details) = scene.logged("StatusPageSCIMLog").await?;
        assert_eq!(status, "Success");
        assert_eq!(steps(&details), [expected]);
    }
    scene.page_removes(true).await?;
    let (code, _) = scene.ask_at(Method::DELETE, &path, None).await?;
    assert_eq!(code, StatusCode::NO_CONTENT);
    let (_, _, details) = scene.logged("StatusPageSCIMLog").await?;
    let gone = "The user may not read the status page any more, and is signed out of it.";
    assert_eq!(steps(&details), [gone]);
    let who = json!({ "userId": ada, "email": "new@acme.test" });
    assert_eq!(details["userDetails"], who);
    Ok(())
}

/// A Bulk request some of whose operations failed is a warning that says how many, and its steps
/// say what each operation did, why one failed and how many were not run.
#[tokio::test]
async fn a_bulk_request_with_failed_operations_is_a_warning() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let nobody = format!("/Users/{}", Uuid::new_v4());
    let add = |address: &str| json!({ "method": "POST", "path": "/Users", "data": { "userName": address } });
    let bulk = |operations: Value, limit: Value| {
        let mut bulk = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
            "Operations": operations,
        });
        if !limit.is_null() {
            bulk["failOnErrors"] = limit;
        }
        Some(bulk)
    };
    let three = json!([
        add("ada@acme.test"),
        { "method": "PATCH", "path": nobody, "data": { "Operations": switched(false) } },
        { "method": "DELETE", "path": nobody },
    ]);
    let (code, answer) = scene
        .ask(Method::POST, "Bulk", bulk(three.clone(), json!(1)))
        .await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    let why = answer["Operations"][1]["response"]["detail"].as_str();
    let (status, said, details) = scene.logged("ProjectSCIMLog").await?;
    assert_eq!(
        (status.as_str(), said.as_str()),
        ("Warning", "Processed 2 operations with 1 errors")
    );
    let counts = json!({
        "totalOperations": 3, "successfulOperations": 1, "failedOperations": 1, "failOnErrors": 1,
    });
    assert_eq!(details["additionalContext"], counts);
    let expected = [
        "Operation 1: POST /Users".to_string(),
        "The person signs in to OneUptime with ada@acme.test.".to_string(),
        r#"The connection puts nobody into a team itself, so the user waits in "Unassigned" until they are given one."#.to_string(),
        r#"Added the user to the team "Unassigned"."#.to_string(),
        format!("Operation 2: PATCH {nobody}"),
        format!("Operation 2 failed: {}", why.ok_or("no reason")?),
        "Stopped here, as failOnErrors asks. Operations not run: 1.".to_string(),
    ];
    assert_eq!(steps(&details), expected);

    let one = bulk(json!([add("grace@acme.test")]), Value::Null);
    scene.ask(Method::POST, "Bulk", one).await?;
    let (status, said, details) = scene.logged("ProjectSCIMLog").await?;
    assert_eq!(
        (status.as_str(), said.as_str()),
        ("Success", "Processed 1 operations with 0 errors")
    );
    let counts = json!({ "totalOperations": 1, "successfulOperations": 1, "failedOperations": 0 });
    assert_eq!(details["additionalContext"], counts);

    // A status page's connection, where every operation failed.
    let (_, connection) = scene.status_page().await?;
    let two = bulk(json!([add("nobody"), three[2]]), Value::Null);
    let uri = format!("{connection}/Bulk");
    scene.ask_at(Method::POST, &uri, two).await?;
    let (status, said, _) = scene.logged("StatusPageSCIMLog").await?;
    assert_eq!(
        (status.as_str(), said.as_str()),
        ("Warning", "Processed 2 operations with 2 errors")
    );
    Ok(())
}

/// An identity provider asks for somebody before it adds them: that nobody is there is what it
/// wants to know, and no error. A change of somebody who is not there is one. The entry of a list
/// says what was asked for.
#[tokio::test]
async fn a_lookup_that_finds_nobody_is_no_error() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (_, connection) = scene.status_page().await?;
    let own = format!("/scim/v2/{}", scene.connection);
    let nobody = Uuid::new_v4();
    let change = json!({ "Operations": switched(false) });
    for (log, base, kinds) in [
        ("ProjectSCIMLog", &own, &["Users", "Groups"][..]),
        ("StatusPageSCIMLog", &connection, &["Users"][..]),
    ] {
        for kind in kinds {
            let uri = format!("{base}/{kind}/{nobody}");
            for (method, body, expected) in [
                (Method::GET, None, "Success"),
                (Method::DELETE, None, "Success"),
                (Method::PATCH, Some(change.clone()), "Error"),
            ] {
                let (code, answer) = scene.ask_at(method.clone(), &uri, body).await?;
                assert_eq!(code, StatusCode::NOT_FOUND, "{method} {uri}");
                let (status, said, _) = scene.logged(log).await?;
                assert_eq!(
                    (status.as_str(), &json!(said)),
                    (expected, &answer["detail"])
                );
            }
        }
        let expression = r#"userName eq "ada@acme.test""#;
        let uri = format!("{base}/Users{}&startIndex=1&count=50", filter(expression));
        let (code, answer) = scene.ask_at(Method::GET, &uri, None).await?;
        assert_eq!((code, &answer["totalResults"]), (StatusCode::OK, &json!(0)));
        let (status, _, details) = scene.logged(log).await?;
        assert_eq!(status, "Success");
        let asked = json!({ "filter": expression, "startIndex": 1, "count": 50 });
        assert_eq!(details["queryParameters"], asked);
        scene
            .ask_at(Method::GET, &format!("{base}/Users"), None)
            .await?;
        let (_, _, details) = scene.logged(log).await?;
        assert_eq!(details["queryParameters"], Value::Null);
    }
    Ok(())
}

/// Whoever set up the identity provider reads why a filter is refused, in the answer and in the
/// connection's log. The filter itself, which names people, is not repeated.
#[tokio::test]
async fn a_filter_is_refused_with_the_reason() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (_, connection) = scene.status_page().await?;
    let own = format!("/scim/v2/{}", scene.connection);
    let long = format!(r#"userName eq "{}""#, "a".repeat(4096));
    let no_attribute =
        r#"A filter starts with an attribute, as in userName eq "someone@example.com"."#;
    let only_equalities = r#"OneUptime answers filters of equalities (eq) joined by "and"; other operators, "or", "not" and parentheses are not supported."#;
    let no_value = "A filter compares with a quoted string, true, false, null or a number.";
    for (refused, why) in [
        (
            long.as_str(),
            "A filter may be at most 4096 characters long.",
        ),
        (" ", "The filter is empty."),
        (r#""ada""#, no_attribute),
        (
            r#"urn:ietf:params:scim:schemas:core:2.0:User: eq "ada""#,
            no_attribute,
        ),
        (r#"userName eq "ada" and "#, no_attribute),
        (r#"(userName eq "ada")"#, only_equalities),
        (r#"not (userName eq "ada")"#, only_equalities),
        ("userName pr", only_equalities),
        (r#"userName sw "ada""#, only_equalities),
        (r#"userName eq "ada" or userName eq "bob""#, only_equalities),
        (r#"userName eq "ada")"#, only_equalities),
        ("userName", r#"Expected "eq" in the filter."#),
        (
            r#"userName eq "ada" "bob""#,
            r#"Expected "and" in the filter."#,
        ),
        (
            "members[]",
            r#"A value path names a part of its attribute, as in members[value eq "..."]."#,
        ),
        (
            r#"members[value eq "ada""#,
            r#"Expected "]" in the filter."#,
        ),
        ("userName eq ada", no_value),
        ("userName eq", no_value),
        (r#"userName eq "ada"#, "A filter string is not closed."),
        (
            r#"userName eq "ada\q""#,
            "A filter string has an escape or a character that JSON does not allow.",
        ),
    ] {
        for (log, uri) in [
            ("ProjectSCIMLog", format!("{own}/Users")),
            ("ProjectSCIMLog", format!("{own}/Groups")),
            ("StatusPageSCIMLog", format!("{connection}/Users")),
        ] {
            let uri = format!("{uri}{}", filter(refused));
            let (status, answer) = scene.ask_at(Method::GET, &uri, None).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
            assert_eq!(answer["scimType"], "invalidFilter", "{refused}");
            assert_eq!(answer["detail"], why, "{refused}");
            assert_eq!(scene.logged(log).await?.1, why, "{refused}");
        }
    }
    Ok(())
}

/// What a filter compares with is read as JSON has it, `true`, `false` and `null` in any case.
/// Nobody is without a userName, so that asking for `null` finds nobody, as it does for the id of
/// the identity provider.
#[tokio::test]
async fn a_filter_compares_with_numbers_and_null() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (page, connection) = scene.status_page().await?;
    scene.reader(page, "null").await?;
    scene.team("null", false).await?;
    for (address, external) in [
        ("ada@acme.test", "4.5"),
        ("bob@acme.test", "4711"),
        ("eve@acme.test", "true"),
        ("mallory@acme.test", "null"),
    ] {
        let person = json!({ "userName": address, "externalId": external });
        scene.created(person).await?;
    }
    let own = format!("/scim/v2/{}", scene.connection);
    for (uri, asked, expected) in [
        (format!("{own}/Users"), "externalId eq 4.50", 1),
        (format!("{own}/Users"), "externalId eq 4711", 1),
        (format!("{own}/Users"), "externalId eq TRUE", 1),
        (format!("{own}/Users"), r#"externalId eq "null""#, 1),
        (format!("{own}/Users"), "externalId eq null", 0),
        (format!("{own}/Users"), "userName eq Null", 0),
        (format!("{own}/Users"), "id eq null", 0),
        (
            format!("{own}/Users"),
            r#"userName eq "ada@acme.test" and externalId eq null"#,
            0,
        ),
        (format!("{own}/Groups"), r#"displayName eq "null""#, 1),
        (format!("{own}/Groups"), "displayName eq null", 0),
        (format!("{connection}/Users"), r#"userName eq "null""#, 1),
        (format!("{connection}/Users"), "userName eq null", 0),
    ] {
        let uri = format!("{uri}{}", filter(asked));
        let (status, answer) = scene.ask_at(Method::GET, &uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{asked} {answer}");
        assert_eq!(answer["totalResults"], expected, "{asked}");
    }
    Ok(())
}

/// A list says how many there are and gives them in pages: 100 when the request does not say, 200
/// at most, as the connection says of itself. The pages together have everybody once.
#[tokio::test]
async fn a_list_comes_in_pages() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (page, connection) = scene.status_page().await?;
    let staff = scene.team("Staff", false).await?;
    for sql in [
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           SELECT md5('user' || n)::uuid, 1, 'Person', 'person' || n || '@acme.test', 'person' || n
             FROM generate_series(1, 230) n"#,
        r#"INSERT INTO "TeamMember"
             (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           SELECT gen_random_uuid(), 1, $1, $2, md5('user' || n)::uuid, true
             FROM generate_series(1, 230) n WHERE $3::uuid IS NOT NULL"#,
        r#"INSERT INTO "StatusPagePrivateUser" (_id, version, "projectId", "statusPageId", email)
           SELECT gen_random_uuid(), 1, $1, $3, 'reader' || n || '@acme.test'
             FROM generate_series(1, 230) n WHERE $2::uuid IS NOT NULL"#,
    ] {
        let insert = sqlx::query(sql);
        let insert = match sql.contains("$1") {
            true => insert.bind(scene.project).bind(staff).bind(page),
            false => insert,
        };
        insert.execute(&scene.pool).await?;
    }
    for base in [format!("/scim/v2/{}", scene.connection), connection] {
        for (asked, start, given) in [
            ("", 1, 100),
            ("?count=5", 1, 5),
            ("?count=1000", 1, 200),
            ("?startIndex=201&count=200", 201, 30),
            ("?startIndex=231", 231, 0),
            ("?startIndex=0&count=0", 1, 0),
            ("?startIndex=-3&count=-1", 1, 0),
            ("?startIndex=&count=many", 1, 100),
            // It says of itself that it sorts nothing: asked to, it lists them as ever.
            ("?count=5&sortBy=userName", 1, 5),
        ] {
            let uri = format!("{base}/Users{asked}");
            let (status, list) = scene.ask_at(Method::GET, &uri, None).await?;
            assert_eq!(status, StatusCode::OK, "{uri} {list}");
            let resources = list["Resources"].as_array().map(Vec::len);
            assert_eq!(resources, Some(given), "{uri}");
            let said = (&list["totalResults"], &list["startIndex"]);
            assert_eq!(said, (&json!(230), &json!(start)), "{uri}");
            assert_eq!(list["itemsPerPage"], given, "{uri}");
        }
        let mut seen = BTreeSet::new();
        for start in [1, 101, 201] {
            let uri = format!("{base}/Users?startIndex={start}");
            let (_, list) = scene.ask_at(Method::GET, &uri, None).await?;
            let people = list["Resources"].as_array().into_iter().flatten();
            seen.extend(people.map(|person| person["userName"].to_string()));
        }
        assert_eq!(seen.len(), 230);
        let uri = format!("{base}/ServiceProviderConfig");
        let (_, says) = scene.ask_at(Method::GET, &uri, None).await?;
        assert_eq!(says["filter"]["maxResults"], 200);
    }
    Ok(())
}

/// An identity provider reads how to sign in, and which attributes a person and a group have,
/// with the parts of a name, an address and a member.
#[tokio::test]
async fn a_connection_says_what_it_takes() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (_, connection) = scene.status_page().await?;
    let person = json!([
        "userName",
        ["name", "formatted", "familyName", "givenName"],
        "displayName",
        ["emails", "value", "type", "primary"],
        "active",
    ]);
    let mut project_person = person.clone();
    let numbers = json!(["phoneNumbers", "value", "type", "primary"]);
    project_person
        .as_array_mut()
        .ok_or("no list")?
        .push(numbers);
    let group = json!(["displayName", ["members", "value", "$ref", "display"]]);
    let own = format!("/scim/v2/{}", scene.connection);
    for (base, expected, endpoints) in [
        (
            &own,
            vec![project_person, group],
            json!(["/Users", "/Groups"]),
        ),
        (&connection, vec![person], json!(["/Users"])),
    ] {
        let ask = async |what: &str| {
            let uri = format!("{base}/{what}");
            let (status, answer) = scene.ask_at(Method::GET, &uri, None).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
            Ok::<_, Box<dyn std::error::Error>>(answer)
        };
        let says = ask("ServiceProviderConfig").await?;
        let ways = says["authenticationSchemes"].as_array().ok_or("no ways")?;
        let kinds: Vec<_> = ways
            .iter()
            .map(|way| (&way["type"], &way["primary"]))
            .collect();
        let (token, oauth) = (json!("httpbearer"), json!("oauthbearertoken"));
        assert_eq!(
            kinds,
            [(&token, &json!(true)), (&oauth, &Value::Null)],
            "{says}"
        );
        let guide = "https://oneuptime.com/docs/identity/scim";
        assert_eq!(says["documentationUri"], guide);

        let schemas = ask("Schemas").await?;
        let schemas = schemas["Resources"].as_array().ok_or("no schemas")?;
        let names = schemas.iter().map(|schema| named(&schema["attributes"]));
        assert_eq!(names.collect::<Option<Vec<Value>>>(), Some(expected));

        let kinds = ask("ResourceTypes").await?;
        let kinds = kinds["Resources"].as_array().ok_or("no kinds")?;
        let found: Value = kinds.iter().map(|kind| kind["endpoint"].clone()).collect();
        assert_eq!(found, endpoints);
        assert!(kinds
            .iter()
            .all(|kind| kind["schemaExtensions"] == json!([])));
    }
    Ok(())
}

/// The names of attributes, one with parts as a list of its name and theirs. `None` when one of
/// them is not described.
fn named(attributes: &Value) -> Option<Value> {
    let attributes = attributes.as_array()?.iter();
    let names = attributes.map(|attribute| {
        attribute["description"].as_str()?;
        let name = attribute["name"].clone();
        if attribute["type"] != "complex" {
            return Some(name);
        }
        let mut parts = named(&attribute["subAttributes"])?;
        parts.as_array_mut()?.insert(0, name);
        Some(parts)
    });
    names.collect()
}

/// An address another user of the page has is taken, which an identity provider reads as a clash
/// and not as a request it wrote wrongly. Of groups, and of somebody who is not there, it is told
/// that they are not the status page's.
#[tokio::test]
async fn a_status_pages_connection_refuses_in_its_own_words() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (page, connection) = scene.status_page().await?;
    let reader = scene.reader(page, "ada@acme.test").await?;
    scene.reader(page, "Bob@acme.test").await?;
    let path = format!("{connection}/Users/{reader}");
    let taken = json!({ "userName": "bob@ACME.test" });
    let (status, answer) = scene.ask_at(Method::PUT, &path, Some(taken)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let said = (&answer["scimType"], &answer["detail"]);
    let expected = r#"Another user of this status page has the userName "bob@acme.test"."#;
    assert_eq!(said, (&json!("uniqueness"), &json!(expected)));
    let has = scene.address_of_reader(reader).await?;
    assert_eq!(has.as_deref(), Some("ada@acme.test"));

    let nobody = format!("{connection}/Users/{}", Uuid::new_v4());
    let (status, answer) = scene.ask_at(Method::GET, &nobody, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let expected = "User not found or not part of this status page";
    assert_eq!(answer["detail"], expected);

    let bulk = json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
        "Operations": [{
            "method": "POST", "path": "/Groups", "bulkId": "one",
            "data": { "displayName": "Readers" },
        }],
    });
    let uri = format!("{connection}/Bulk");
    let (_, answer) = scene.ask_at(Method::POST, &uri, Some(bulk)).await?;
    assert_eq!(
        answer["Operations"][0]["response"]["detail"],
        "Groups are not supported for Status Page SCIM. Only Users are available."
    );
    Ok(())
}

/// A connection whose client secret expired gets no access token, and provisioning stops. Its log
/// says why, and has every token that was given; the client is told one sentence for every secret
/// that is not good, and one of no connection leaves no entry.
#[tokio::test]
async fn each_request_for_an_access_token_is_in_the_log_with_its_reason() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (_, page) = scene.status_page().await?;
    let page = page.rsplit('/').next().ok_or("no connection")?.to_string();
    let mut told = BTreeSet::new();
    for (table, client) in [
        ("ProjectSCIM", scene.connection.to_string()),
        ("StatusPageSCIM", page),
    ] {
        let log = format!("{table}Log");
        let secrets = |newest: &'static str| {
            let (pool, client) = (&scene.pool, client.clone());
            async move {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "oauthClientSecretHash" = $2, "oauthClientSecretExpiresAt" = $3::timestamptz,
                           "oauthPreviousClientSecretHash" = $4,
                           "oauthPreviousClientSecretExpiresAt" = '2026-01-02T03:04:05Z'
                       WHERE _id = $1::uuid"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(client)
                    .bind(ScimConnectionConfig::hash_secret("newest"))
                    .bind(newest)
                    .bind(ScimConnectionConfig::hash_secret("former"))
                    .execute(pool)
                    .await
            }
        };
        let expired = |at: &str| {
            format!("Refused: The client secret expired on {at} UTC. Make a new one for this connection, and enter it in your identity provider.")
        };
        for (grant, secret, newest, code, expected) in [
            (
                "client_credentials",
                "newest",
                None,
                StatusCode::UNAUTHORIZED,
                "Refused: This connection has no client secret. Make one, and enter it in your identity provider.".to_string(),
            ),
            (
                "client_credentials",
                "newest",
                Some("2999-01-01T00:00:00Z"),
                StatusCode::OK,
                "Issued an access token for 60 minutes.".to_string(),
            ),
            (
                "client_credentials",
                "former",
                None,
                StatusCode::UNAUTHORIZED,
                expired("2026-01-02 at 03:04"),
            ),
            (
                "client_credentials",
                "wrong",
                None,
                StatusCode::UNAUTHORIZED,
                "Refused: The client secret is not one of this connection's. Enter the newest one in your identity provider, or make a new one.".to_string(),
            ),
            (
                "password",
                "newest",
                None,
                StatusCode::BAD_REQUEST,
                "Refused: SCIM connections take the client_credentials grant only.".to_string(),
            ),
            (
                "client_credentials",
                "newest",
                Some("2026-03-04T05:06:07Z"),
                StatusCode::UNAUTHORIZED,
                expired("2026-03-04 at 05:06"),
            ),
        ] {
            if let Some(newest) = newest {
                secrets(newest).await?;
            }
            let form = format!("grant_type={grant}&client_id={client}&client_secret={secret}");
            let (answered, answer) = scene.token(form).await?;
            assert_eq!(answered, code, "{answer}");
            if code == StatusCode::UNAUTHORIZED {
                told.insert(answer["error_description"].to_string());
            }
            let (status, said, details) = scene.logged(&log).await?;
            let ended = if code == StatusCode::OK { "Success" } else { "Error" };
            assert_eq!((status.as_str(), said.as_str()), (ended, expected.as_str()));
            assert_eq!(steps(&details), [expected]);
            assert!(!details.to_string().contains(secret), "{details}");
        }
        let form = format!(
            "grant_type=client_credentials&client_id={}&client_secret=newest",
            Uuid::new_v4()
        );
        let (code, answer) = scene.token(form).await?;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        told.insert(answer["error_description"].to_string());
        let sql = format!(
            r#"SELECT "operationType", "httpMethod", "httpStatusCode", "requestPath"
                 FROM "{log}" ORDER BY "createdAt""#
        );
        let entries: Vec<LogRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&scene.pool)
            .await?;
        let expected = [401, 200, 401, 401, 400, 401].map(|code| {
            let texts = ["IssueAccessToken", "POST", "/scim/oauth/token"].map(str::to_string);
            let [operation, method, path] = texts;
            (operation, method, code, path)
        });
        assert_eq!(entries, expected);
    }
    assert_eq!(told.len(), 1, "{told:?}");
    Ok(())
}

/// A write the database fails is answered as a failure, and nothing is said to be done. The
/// identity provider is told Node's sentence for a failure nobody expected, never what the
/// database said - for a request on its own and for an operation of a Bulk request, of a
/// project's connection and of a status page's.
#[tokio::test]
async fn a_membership_that_could_not_be_written_fails_the_request() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let said = "the database refuses this row";
    for sql in [
        format!("CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION '{said}'; END $$"),
        r#"CREATE TRIGGER refuse_members BEFORE INSERT ON "TeamMember" FOR EACH ROW EXECUTE FUNCTION refuse()"#.to_string(),
        r#"CREATE TRIGGER refuse_readers BEFORE INSERT ON "StatusPagePrivateUser" FOR EACH ROW EXECUTE FUNCTION refuse()"#.to_string(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&scene.pool).await?;
    }
    let user = json!({ "userName": "ada@acme.test" });
    let (status, answer) = scene.ask(Method::POST, "Users", Some(user.clone())).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    assert_eq!(answer["detail"], SCIM_INTERNAL_ERROR_MESSAGE);
    assert!(!answer.to_string().contains(said), "{answer}");
    let (_, found) = scene.ask(Method::GET, "Users", None).await?;
    assert_eq!(found["totalResults"], 0);

    let bulk = json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
        "Operations": [{ "method": "POST", "path": "/Users", "bulkId": "ada", "data": user }],
    });
    let failed_operation = |answer: &Value| {
        let operation = &answer["Operations"][0];
        assert_eq!(operation["bulkId"], "ada", "{answer}");
        assert_eq!(operation["status"], "500", "{answer}");
        assert_eq!(operation["response"]["detail"], SCIM_INTERNAL_ERROR_MESSAGE);
        assert!(!answer.to_string().contains(said), "{answer}");
    };
    let (status, answer) = scene.ask(Method::POST, "Bulk", Some(bulk.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    failed_operation(&answer);

    // A status page's connection, adding a reader the same way.
    let (page, connection) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Status', $3)"#,
    )
    .bind(page)
    .bind(scene.project)
    .bind(page.to_string())
    .execute(&scene.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSCIM"
           (_id, version, "projectId", "statusPageId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
           VALUES ($1, 1, $2, $3, 'Okta', $4, true, true)"#,
    )
    .bind(connection)
    .bind(scene.project)
    .bind(page)
    .bind(ScimConnectionConfig::hash_secret(BEARER))
    .execute(&scene.pool)
    .await?;
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/status-page-scim/v2/{connection}/Bulk"))
        .header("authorization", format!("Bearer {BEARER}"))
        .header("content-type", "application/scim+json")
        .body(Body::from(bulk.to_string()))?;
    let answered = scene.app.clone().oneshot(request).await?;
    assert_eq!(answered.status(), StatusCode::OK);
    let bytes = answered.into_body().collect().await?.to_bytes();
    failed_operation(&serde_json::from_slice(&bytes)?);
    let readers: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPagePrivateUser" WHERE "statusPageId" = $1"#,
    )
    .bind(page)
    .fetch_one(&scene.pool)
    .await?;
    assert_eq!(readers, 0);
    Ok(())
}

/// What identity providers send in shapes of their own is read as Node read it: a PATCH that
/// sends attributes with no `Operations`, a group member named by something that is not an id,
/// and another person's userName, which the connection keeps for that person. A member who has
/// joined is described with their account's phone; an account this project does not manage keeps
/// the address it signs in with.
#[tokio::test]
async fn what_identity_providers_send_in_their_own_shapes_is_read_as_before() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let staff = scene.team("Staff", false).await?;
    let crew = scene.team("Crew", false).await?;
    let ada = scene.account("Ada Lovelace", "ada@acme.test").await?;
    let bob = scene.account("Bob", "bob@acme.test").await?;
    sqlx::query(r#"UPDATE "User" SET "companyPhoneNumber" = '+15550100' WHERE _id = $1"#)
        .bind(ada)
        .execute(&scene.pool)
        .await?;
    for person in [ada, bob] {
        scene.join(person, staff, true).await?;
    }

    // A member the connection never wrote is described with their account, phone included.
    let (status, described) = scene
        .ask(Method::GET, &format!("Users/{ada}"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{described}");
    assert_eq!(described["phoneNumbers"][0]["value"], json!("+15550100"));

    // A PATCH of attributes with no Operations replaces them.
    let (status, patched) = scene
        .ask(
            Method::PATCH,
            &format!("Users/{bob}"),
            Some(json!({ "userName": "bob@acme.test", "displayName": "Robert" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["displayName"], json!("Robert"));

    // A record the database turns away as another's (two writes at once) is answered as a
    // conflict, and nothing of it is kept.
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION scim_people_race() RETURNS trigger AS $$
           BEGIN
             IF NEW."userName" = 'race@acme.test' THEN
               RAISE EXCEPTION 'taken' USING ERRCODE = '23505';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql;"#,
    )
    .execute(&scene.pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER scim_people_race BEFORE UPDATE ON "ProjectSCIMUser"
           FOR EACH ROW EXECUTE FUNCTION scim_people_race();"#,
    )
    .execute(&scene.pool)
    .await?;
    let race = json!({ "Operations": [{ "op": "replace", "path": "userName", "value": "race@acme.test" }] });
    let (status, refused) = scene
        .ask(Method::PATCH, &format!("Users/{bob}"), Some(race))
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    sqlx::query(r#"DROP TRIGGER scim_people_race ON "ProjectSCIMUser""#)
        .execute(&scene.pool)
        .await?;

    // A record Node wrote with a name of parts alone is answered with the name formatted.
    sqlx::query(
        r#"UPDATE "ProjectSCIMUser"
           SET "scimAttributes" = '{"name": {"givenName": "Bob", "familyName": "Builder"}}'::jsonb
           WHERE "userId" = $1"#,
    )
    .bind(bob)
    .execute(&scene.pool)
    .await?;
    let (status, described) = scene
        .ask(Method::GET, &format!("Users/{bob}"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{described}");
    assert_eq!(described["name"]["formatted"], json!("Bob Builder"));
    // One with no parts a name is made of is answered as it is.
    sqlx::query(
        r#"UPDATE "ProjectSCIMUser" SET "scimAttributes" = '{"name": {"honorificPrefix": "Dr"}}'::jsonb
           WHERE "userId" = $1"#,
    )
    .bind(bob)
    .execute(&scene.pool)
    .await?;
    let (status, described) = scene
        .ask(Method::GET, &format!("Users/{bob}"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{described}");
    assert_eq!(described["name"], json!({ "honorificPrefix": "Dr" }));
    // An operation with no path whose value is not attributes changes nothing.
    let nothing = json!({ "Operations": [{ "op": "replace", "value": "not attributes" }] });
    let (status, answer) = scene
        .ask(Method::PATCH, &format!("Users/{bob}"), Some(nothing))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["name"], json!({ "honorificPrefix": "Dr" }));

    // A member named by something that is not an id is passed over; the others are added.
    let add = json!({ "Operations": [{
        "op": "add",
        "path": "members",
        "value": [{ "value": "not-an-id" }, { "value": ada.to_string() }]
    }] });
    let (status, answer) = scene
        .ask(Method::PATCH, &format!("Groups/{crew}"), Some(add))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(scene.teams_of(ada).await?, ["Crew", "Staff"]);
    // A group name two teams answer to (no identity provider holds either) finds both, the one
    // spelled exactly so first.
    scene.team("Deck", false).await?;
    scene.team("DECK", false).await?;
    let (names, total) = scene.groups(&filter(r#"displayName eq "DECK""#)).await?;
    assert_eq!(
        (names, total),
        (vec!["DECK".to_string(), "Deck".to_string()], 2)
    );

    // An account that is in another project too keeps the address it signs in with.
    let elsewhere = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Else', $2)"#)
        .bind(elsewhere)
        .bind(elsewhere.to_string())
        .execute(&scene.pool)
        .await?;
    let their_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'T', $3)"#,
    )
    .bind(their_team)
    .bind(elsewhere)
    .bind(their_team.to_string())
    .execute(&scene.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(elsewhere)
    .bind(their_team)
    .bind(ada)
    .execute(&scene.pool)
    .await?;
    let (status, readdressed) = scene
        .ask(
            Method::PUT,
            &format!("Users/{ada}"),
            Some(json!({ "userName": "countess@acme.test", "active": true })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{readdressed}");
    assert_eq!(readdressed["userName"], json!("countess@acme.test"));
    let address: String = sqlx::query_scalar(r#"SELECT email FROM "User" WHERE _id = $1"#)
        .bind(ada)
        .fetch_one(&scene.pool)
        .await?;
    assert_eq!(address, "ada@acme.test");
    Ok(())
}

/// A status page's connection on a project below the plan SCIM needs still takes a reader out,
/// and changes nothing else of them (`SCIMBelowPlan`).
#[tokio::test]
async fn below_the_plan_a_status_page_reader_is_still_taken_out() -> TestResult {
    let setup = Setup {
        is_hosted: true,
        plan: "Free",
        ..Setup::default()
    };
    let Some(scene) = Scene::new(setup).await? else {
        return Ok(());
    };
    let (page, connection) = scene.status_page().await?;
    let reader = scene.reader(page, "reader@acme.test").await?;
    let path = format!("{connection}/Users/{reader}");
    let ask = |body: Value| {
        let (scene, path) = (&scene, &path);
        async move {
            let answer = scene.ask_at(Method::PATCH, path, Some(body)).await;
            answer.map(|(status, _)| status)
        }
    };
    let rename = json!({ "Operations": [{ "op": "replace", "path": "userName", "value": "other@acme.test" }] });
    assert_eq!(ask(rename).await?, StatusCode::PAYMENT_REQUIRED);
    // On the plan, an address another reader of the page has is refused as one that is not free
    // (RFC 7644, section 3.12).
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Scale' WHERE _id = $1"#)
        .bind(scene.project)
        .execute(&scene.pool)
        .await?;
    scene.reader(page, "taken@acme.test").await?;
    let taken = json!({ "Operations": [{ "op": "replace", "path": "userName", "value": "taken@acme.test" }] });
    assert_eq!(ask(taken).await?, StatusCode::CONFLICT);
    // The address the reader has, in another case, is no change.
    let same = json!({ "Operations": [{ "op": "replace", "path": "userName", "value": "Reader@ACME.test" }] });
    assert_eq!(ask(same).await?, StatusCode::OK);
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Free' WHERE _id = $1"#)
        .bind(scene.project)
        .execute(&scene.pool)
        .await?;
    let out = json!({ "Operations": [{ "op": "replace", "path": "active", "value": false }] });
    assert_eq!(ask(out).await?, StatusCode::OK);
    let left: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "StatusPagePrivateUser" WHERE _id = $1"#)
            .bind(reader)
            .fetch_one(&scene.pool)
            .await?;
    assert_eq!(left, 0);
    Ok(())
}

/// Below the plan SCIM needs, a request about a status page's user that changes nothing is answered
/// as before: Okta sends the whole person again with every small change in its directory. One with
/// another address is refused, unless it takes them off the page.
#[tokio::test]
async fn below_the_plan_a_request_that_changes_nothing_of_a_reader_is_answered() -> TestResult {
    let setup = Setup {
        is_hosted: true,
        plan: "Free",
        ..Setup::default()
    };
    let Some(scene) = Scene::new(setup).await? else {
        return Ok(());
    };
    let (page, connection) = scene.status_page().await?;
    let reader = scene.reader(page, "reader@acme.test").await?;
    let path = format!("{connection}/Users/{reader}");
    let whole = |address: &str, active: Value| json!({ "userName": address, "active": active });
    let patch = |operations: Value| json!({ "Operations": operations });
    let other = json!([{ "op": "replace", "path": "userName", "value": "other@acme.test" }]);
    // Neither says whether the user is active.
    let unread = json!([
        { "op": "replace", "path": "a".repeat(257), "value": false },
        { "op": "replace", "path": "active", "value": "maybe" },
    ]);
    let (is_answered, is_refused) = (StatusCode::OK, StatusCode::PAYMENT_REQUIRED);
    for (method, body, expected) in [
        (
            Method::PUT,
            whole("reader@acme.test", json!(true)),
            is_answered,
        ),
        (
            Method::PUT,
            whole("Reader@ACME.test", json!("true")),
            is_answered,
        ),
        (Method::PATCH, patch(switched(true)), is_answered),
        (Method::PATCH, patch(unread), is_answered),
        (
            Method::PUT,
            whole("other@acme.test", json!(true)),
            is_refused,
        ),
        (Method::PATCH, patch(other), is_refused),
    ] {
        let (status, answer) = scene.ask_at(method, &path, Some(body)).await?;
        assert_eq!(status, expected, "{answer}");
        if status == is_answered {
            let user = (&answer["userName"], &answer["active"]);
            assert_eq!(user, (&json!("reader@acme.test"), &json!(true)));
        }
    }

    // Where the connection removes nobody, another address with `active: false` is a change like
    // any other: refused below the plan, and done on it.
    scene.page_removes(false).await?;
    let moved = whole("other@acme.test", json!(false));
    for (plan, expected, address) in [
        ("Free", is_refused, "reader@acme.test"),
        ("Scale", is_answered, "other@acme.test"),
    ] {
        scene.on_plan(plan).await?;
        let (status, answer) = scene
            .ask_at(Method::PUT, &path, Some(moved.clone()))
            .await?;
        assert_eq!(status, expected, "{answer}");
        let has = scene.address_of_reader(reader).await?;
        assert_eq!(has.as_deref(), Some(address));
    }

    // Of a Bulk request, below the plan, only one of deletes is run.
    scene.on_plan("Free").await?;
    scene.page_removes(true).await?;
    let bulk = |method: &str| {
        json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkRequest"],
            "Operations": [{
                "method": method, "path": format!("/Users/{}", Uuid::new_v4()),
                "data": { "active": false },
            }],
        })
    };
    let uri = format!("{connection}/Bulk");
    for (method, expected) in [("PATCH", is_refused), ("delete", is_answered)] {
        let (status, answer) = scene.ask_at(Method::POST, &uri, Some(bulk(method))).await?;
        assert_eq!(status, expected, "{answer}");
    }
    let out = whole("third@acme.test", json!("false"));
    let (status, answer) = scene.ask_at(Method::PUT, &path, Some(out)).await?;
    assert_eq!(
        (status, &answer["active"]),
        (is_answered, &json!(false)),
        "{answer}"
    );
    assert_eq!(scene.address_of_reader(reader).await?, None);
    Ok(())
}

/// The phone numbers of a person as they are answered, by their kind.
fn numbers(person: &Value) -> BTreeMap<&str, &str> {
    let numbers = person["phoneNumbers"].as_array().into_iter().flatten();
    numbers
        .filter_map(|number| Some((number["type"].as_str()?, number["value"].as_str()?)))
        .collect()
}

/// Microsoft Entra ID sends each number as a change of its own, all in one request or each in one,
/// and reads afterwards whether it stands there. Each is kept with its kind, whatever happens to
/// the others, and the account has the best of them, marked as added by an administrator.
#[tokio::test]
async fn each_number_of_a_person_is_kept_with_its_kind() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let give = |kind: &str, number: &str| {
        let path = format!(r#"phoneNumbers[type eq "{kind}"].value"#);
        json!({ "op": "Add", "path": path, "value": number })
    };
    let mobile = give("mobile", "+14155550102");
    let fax = give("fax", "+14155550103");
    let work = give("work", "+1 415 555 0101");
    let all = BTreeMap::from([
        ("fax", "+14155550103"),
        ("mobile", "+14155550102"),
        ("work", "+1 415 555 0101"),
    ]);
    let of_the_account = |number: &str| (Some(number.to_string()), true);
    for (name, requests) in [
        ("ada", vec![json!([mobile, fax, work])]),
        ("bob", vec![json!([work]), json!([fax]), json!([mobile])]),
    ] {
        let user = scene
            .created(json!({ "userName": format!("{name}@acme.test") }))
            .await?;
        for operations in &requests {
            scene.patched(user, operations.clone()).await?;
        }
        let path = format!("Users/{user}");
        let (_, described) = scene.ask(Method::GET, &path, None).await?;
        assert_eq!(numbers(&described), all, "{name}");
        assert_eq!(scene.number_of(user).await?, of_the_account("+14155550101"));
        // The same once more changes nothing.
        for operations in &requests {
            scene.patched(user, operations.clone()).await?;
        }
        let (_, again) = scene.ask(Method::GET, &path, None).await?;
        assert_eq!(again["phoneNumbers"], described["phoneNumbers"], "{name}");
    }

    let user = scene
        .created(json!({ "userName": "eve@acme.test", "phoneNumbers": [
            { "value": "+14155550103", "type": "fax" },
            { "value": "+14155550102", "type": "mobile" },
            { "value": "+14155550101", "type": "work" },
        ] }))
        .await?;
    assert_eq!(scene.number_of(user).await?, of_the_account("+14155550101"));
    let changed = json!([
        { "op": "Replace", "path": "phoneNumbers[type eq \"mobile\"].value", "value": "+14155550112" },
        { "op": "Remove", "path": "phoneNumbers[type eq \"work\"].value" },
        { "op": "Add", "path": "phoneNumbers", "value": [{ "value": "+14155550104", "type": "pager" }] },
    ]);
    let answer = scene.patched(user, changed).await?;
    let mut expected = BTreeMap::from([
        ("fax", "+14155550103"),
        ("mobile", "+14155550112"),
        ("pager", "+14155550104"),
    ]);
    assert_eq!(numbers(&answer), expected);
    assert_eq!(scene.number_of(user).await?, of_the_account("+14155550112"));
    // Text that is no phone number is kept for the identity provider, and is nobody's number.
    let answer = scene
        .patched(user, json!([give("work", "ask at the desk")]))
        .await?;
    expected.insert("work", "ask at the desk");
    assert_eq!(numbers(&answer), expected);
    assert_eq!(scene.number_of(user).await?, of_the_account("+14155550112"));
    // What the identity provider takes back, it takes from the account too.
    let nothing = json!([{ "op": "Remove", "path": "phoneNumbers" }]);
    let answer = scene.patched(user, nothing).await?;
    assert_eq!(answer.get("phoneNumbers"), None, "{answer}");
    assert_eq!(scene.number_of(user).await?, (None, false));
    Ok(())
}

/// The identity provider takes back only what it gave: a number somebody entered themselves stays
/// theirs, also when it is one the identity provider has sent.
#[tokio::test]
async fn a_number_somebody_entered_themselves_stays() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let given = json!({ "userName": "ada@acme.test", "phoneNumbers": [
        { "value": "+14155550101", "type": "work" },
    ] });
    let user = scene.created(given).await?;
    sqlx::query(
        r#"UPDATE "User" SET "companyPhoneNumber" = '+14155550177',
                  "isCompanyPhoneNumberAddedByAdmin" = false WHERE _id = $1"#,
    )
    .bind(user)
    .execute(&scene.pool)
    .await?;
    let theirs = (Some("+14155550177".to_string()), false);
    let nothing = json!([{ "op": "remove", "path": "phoneNumbers" }]);
    scene.patched(user, nothing.clone()).await?;
    assert_eq!(scene.number_of(user).await?, theirs);
    let same =
        json!([{ "op": "add", "path": "phoneNumbers", "value": [{ "value": "+14155550177" }] }]);
    scene.patched(user, same).await?;
    assert_eq!(scene.number_of(user).await?, theirs);
    scene.patched(user, nothing).await?;
    assert_eq!(scene.number_of(user).await?, theirs);
    Ok(())
}

/// Somebody whose user name is no address signs in with their address at work, on a server a
/// company runs itself: another one of theirs is kept beside it and never becomes that.
#[tokio::test]
async fn a_change_of_the_home_address_leaves_the_one_to_sign_in_with() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let described = json!({
        "userName": "ada", "displayName": "Ada", "name": { "givenName": "Ada" },
        "emails": [{ "value": "ada@acme.test", "type": "work" }],
    });
    let user = scene.created(described).await?;
    let give = |kind: &str, address: &str| {
        let path = format!(r#"emails[type eq "{kind}"].value"#);
        json!([{ "op": "Replace", "path": path, "value": address }])
    };
    for home in ["ada@home.test", "ada@new-home.test"] {
        let answer = scene.patched(user, give("home", home)).await?;
        let both = json!([
            { "value": "ada@acme.test", "type": "work" },
            { "value": home, "type": "home" },
        ]);
        assert_eq!(answer["emails"], both);
        assert_eq!(scene.address_of(user).await?, "ada@acme.test");
    }
    let answer = scene
        .patched(user, give("work", "countess@acme.test"))
        .await?;
    assert_eq!(answer["emails"][1]["value"], "ada@new-home.test");
    assert_eq!(scene.address_of(user).await?, "countess@acme.test");

    // One whose addresses are all taken away is answered without any, and keeps their account's;
    // nor has one a name whose every part is taken away.
    assert_eq!(answer["name"]["givenName"], "Ada");
    for name in ["name.givenName", "name"] {
        let nothing =
            json!([{ "op": "remove", "path": "emails" }, { "op": "remove", "path": name }]);
        let answer = scene.patched(user, nothing).await?;
        assert_eq!((answer.get("emails"), answer.get("name")), (None, None));
    }
    assert_eq!(scene.address_of(user).await?, "countess@acme.test");
    Ok(())
}

/// Of a status page's reader only the address they sign in with is kept: the one at work.
#[tokio::test]
async fn a_readers_home_address_is_not_the_one_they_sign_in_with() -> TestResult {
    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let (page, connection) = scene.status_page().await?;
    let reader = scene.reader(page, "reader@acme.test").await?;
    let path = format!("{connection}/Users/{reader}");
    let give = |kind: &str, address: &str| {
        let path = format!(r#"emails[type eq "{kind}"].value"#);
        json!({ "Operations": [{ "op": "Replace", "path": path, "value": address }] })
    };
    let both = json!({ "emails": [
        { "value": "reader@home.test", "type": "home" },
        { "value": "editor@acme.test", "type": "work" },
    ] });
    for (method, change, address) in [
        (
            Method::PATCH,
            give("home", "reader@home.test"),
            "reader@acme.test",
        ),
        (
            Method::PATCH,
            give("work", "writer@acme.test"),
            "writer@acme.test",
        ),
        (Method::PUT, both, "editor@acme.test"),
    ] {
        let (status, answer) = scene.ask_at(method, &path, Some(change)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let emails = json!([{ "value": address, "type": "work", "primary": true }]);
        assert_eq!(answer["emails"], emails);
        let kept: String =
            sqlx::query_scalar(r#"SELECT email FROM "StatusPagePrivateUser" WHERE _id = $1"#)
                .bind(reader)
                .fetch_one(&scene.pool)
                .await?;
        assert_eq!(kept, address);
    }
    Ok(())
}

/// OneUptime Cloud makes no account that a sign-up would be refused, and the identity provider
/// reads why. An account the address has already joins the project as before, and a self-hosted
/// server's identity provider decides itself.
#[tokio::test]
async fn on_cloud_a_connection_makes_no_account_that_may_not_sign_up() -> TestResult {
    let hosted = Setup {
        is_hosted: true,
        plan: "Scale",
        ..Setup::default()
    };
    let Some(scene) = Scene::new(hosted).await? else {
        return Ok(());
    };
    scene
        .default_team(scene.team("Staff", false).await?)
        .await?;
    let known = scene
        .account("Grace Hopper", "grace@euploading.com")
        .await?;
    let stranger = json!({ "userName": "someone@euploading.com" });
    let (status, refused) = scene
        .ask(Method::POST, "Users", Some(stranger.clone()))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["detail"], json!(DISPOSABLE_EMAIL_SIGN_UP_MESSAGE));
    let accounts: Vec<Uuid> = sqlx::query_scalar(r#"SELECT _id FROM "User""#)
        .fetch_all(&scene.pool)
        .await?;
    assert_eq!(accounts, [known]);
    let joined = scene
        .created(json!({ "userName": "grace@euploading.com" }))
        .await?;
    assert_eq!(joined, known);

    let Some(scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let made = scene.created(stranger).await?;
    assert_eq!(scene.address_of(made).await?, "someone@euploading.com");
    Ok(())
}

/// An account the connection makes is told of as any other new one: the people who run the server
/// read of it once, with the name and the number the identity provider gave, and it counts as a
/// sign-up. Of somebody who had one nobody hears, nor of a person who is sent again. An account
/// that nobody can be told of is made all the same, and the log says so (#18596).
#[tokio::test]
async fn an_account_the_connection_makes_is_told_of_once() -> TestResult {
    let Some(mut scene) = Scene::new(Setup::default()).await? else {
        return Ok(());
    };
    let hearers = AccountHearers::default();
    let records = hearers.records(&scene.pool, "secret").await?;
    scene.app = answering(&scene.pool, records, false);
    scene
        .default_team(scene.team("Support", false).await?)
        .await?;
    scene.account("Grace Hopper", "grace@acme.test").await?;
    scene
        .created(json!({ "userName": "grace@acme.test" }))
        .await?;
    let ada = json!({ "userName": "ada@acme.test", "displayName": "Ada Lovelace",
                      "phoneNumbers": [{ "value": "+14155550101", "type": "work" }] });
    scene.created(ada.clone()).await?;
    let (status, _) = scene.ask(Method::POST, "Users", Some(ada)).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    scene
        .created(json!({ "userName": "bob@acme.test", "active": false }))
        .await?;
    let read = [
        "*New OneUptime User:*\n*Email:* ada@acme.test\n*Name:* Ada Lovelace\n*Phone:* +14155550101\n*Company:* N/A",
        "*New OneUptime User:*\n*Email:* bob@acme.test\n*Name:* N/A\n*Phone:* N/A\n*Company:* N/A",
    ];
    assert_eq!(hearers.read(2).await, read);
    let signed_up = ["ada@acme.test", "bob@acme.test"];
    assert_eq!(hearers.signed_up(2).await, signed_up);

    let unread = PgPool::connect_lazy("postgres://127.0.0.1:1/none")?;
    unread.close().await;
    let records = service(&unread, false, scene.refreshed.clone())?;
    scene.app = answering(&scene.pool, records, false);
    let (logged, _guard) = Logged::start();
    let eve = scene
        .created(json!({ "userName": "eve@acme.test", "active": false }))
        .await?;
    assert_eq!(scene.address_of(eve).await?, "eve@acme.test");
    let said = logged.with("Nobody could be told of the new account");
    assert_eq!(said.len(), 1, "{said:?}");
    Ok(())
}

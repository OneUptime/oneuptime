//! The server setup checklist on a live PostgreSQL (#14998, Node's
//! `ServerSetupChecklist.readFacts` and `ServerSetupChecklistUtil.evaluate`):
//! each row the Node release read from what the server is - which master
//! admins a password alone signs in, the global probes and Runners, the
//! global LLM providers and single sign-on, the browser push keys, the update
//! check and whom the outage notifications reach - as the Admin Dashboard
//! reads `GET /api/global-config/setup-checklist`, and the global probes in
//! `GET /api/global-config/sending-status`. A fact that cannot be read is
//! named in `unreadable` and taken as none.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_admin::server_setup::{
    setup_findings, with_scrubbed_reasons, ServerSetupSource, MASTER_ADMIN_WITHOUT_2FA,
    OUTAGE_NOTIFICATIONS_REACH_NOBODY,
};
use ou_admin::status_health::InstallationHealthLevel;
use ou_base_api::{InMemoryAuthResolver, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::setup_checklist::HealthServerSetup;
use ou_domain_core::state::BrowserPushKeys;
use ou_domain_core::{build_router, CommunityEditionFeatures, CoreDomainConfig, CoreDomainState};
use ou_testkit::or_skip;
use ou_workers::executors::server_alert_test::LiveServerAlertTests;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const JWT_SECRET: &str = "setup-checklist-pg-secret";

/// A row of `table` written as it is, with the defaults of the columns it leaves out.
async fn written(pool: &PgPool, table: &str, mut data: Value) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    data["_id"] = json!(id);
    data["version"] = json!(1);
    let columns: Vec<String> = data
        .as_object()
        .into_iter()
        .flat_map(|row| row.keys())
        .map(|column| format!("\"{column}\""))
        .collect();
    let columns = columns.join(", ");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    )))
    .bind(data)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Runs `statement` against the test's database.
async fn run(pool: &PgPool, statement: &'static str) -> TestResult {
    sqlx::query(statement).execute(pool).await?;
    Ok(())
}

/// A person, with Node's columns set as `data` says.
async fn person(pool: &PgPool, name: &str, data: Value) -> Result<Uuid, AnyError> {
    let mut row = json!({
        "name": name,
        "email": format!("{}@example.test", name.to_lowercase()),
        "slug": format!("{}-{}", name.to_lowercase(), Uuid::new_v4().simple()),
        "isEmailVerified": true,
    });
    for (column, value) in data.as_object().into_iter().flatten() {
        row[column] = value.clone();
    }
    written(pool, "User", row).await
}

/// The server's routes over the test's database, as a master admin reads them.
struct World {
    pool: PgPool,
    admin: Uuid,
    admin_jwt: String,
    resolver: Arc<InMemoryAuthResolver>,
}

async fn world(pool: PgPool) -> Result<World, AnyError> {
    // What the baseline holds of these, so each test starts from none.
    for table in [
        "Probe",
        "Runner",
        "LlmProvider",
        "GlobalSSO",
        "GlobalOIDC",
        "InstanceVapidKey",
        "User",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{table}""#)))
            .execute(&pool)
            .await?;
    }
    let admin = person(
        &pool,
        "Ada",
        json!({ "isMasterAdmin": true, "enableTwoFactorAuth": false }),
    )
    .await?;
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let admin_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: admin.to_string(),
        is_master_admin: true,
        session_id: None,
        exp: None,
    })?;
    Ok(World {
        pool,
        admin,
        admin_jwt,
        resolver,
    })
}

impl World {
    /// Whom the server's outage notifications reach, read as the Outage
    /// Notifications card reads it.
    fn server_alert_tests(&self) -> Arc<LiveServerAlertTests> {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let deps = ExecutorDeps::new(
            self.pool.clone(),
            Arc::new(service),
            Arc::new(LocalCacheBackend::new(1_000)),
        )
        .with_env(Arc::new(EnvSource::from_pairs([(
            "HOST",
            "status.example.test",
        )])));
        Arc::new(LiveServerAlertTests::new(deps))
    }

    /// The routes of a server whose settings `config` says.
    fn app(&self, config: CoreDomainConfig) -> Router {
        let mut state = CoreDomainState::with_in_memory_providers(
            config,
            self.resolver.clone(),
            Arc::new(PgCoreStore::new(self.pool.clone())),
        );
        state.server_alert_tests = self.server_alert_tests();
        build_router(Arc::new(state))
    }

    /// `method` on `uri` as the master admin: the status and the JSON answered.
    async fn call(
        &self,
        app: &Router,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), AnyError> {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", format!("user-token={}", self.admin_jwt))
            .header("content-type", "application/json")
            .body(match body {
                Some(body) => Body::from(serde_json::to_vec(&body)?),
                None => Body::empty(),
            })?;
        let response = app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    /// The checklist, as the Admin Dashboard's Server setup page reads it.
    async fn checklist(&self, app: &Router) -> Result<Value, AnyError> {
        let (status, answer) = self
            .call(app, Method::GET, "/api/global-config/setup-checklist", None)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    }

    /// The checklist's row of `id`, or `None` when it is not listed.
    async fn row(&self, app: &Router, id: &str) -> Result<Option<Value>, AnyError> {
        let answer = self.checklist(app).await?;
        Ok(answer["checks"]
            .as_array()
            .and_then(|checks| checks.iter().find(|check| check["id"] == id))
            .cloned())
    }

    /// The listed row of `id`.
    async fn listed(&self, app: &Router, id: &str) -> Result<Value, AnyError> {
        self.row(app, id)
            .await?
            .ok_or_else(|| format!("no {id} row").into())
    }
}

/// The master admins a password alone signs in are named by email (#12782):
/// not one with two-factor authentication on, nor one whose password OneUptime
/// generated for single sign-on, nor a blocked one, nor anyone who is not a
/// master admin. While the server requires it of every master admin (#13125)
/// the row is done, names nobody, and counts who has yet to set it up.
#[tokio::test]
async fn the_checklist_names_the_master_admins_a_password_alone_signs_in() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    for (name, columns) in [
        (
            "Bea",
            json!({ "isMasterAdmin": true, "enableTwoFactorAuth": true }),
        ),
        (
            "Cid",
            json!({ "isMasterAdmin": true, "isPasswordGenerated": true }),
        ),
        ("Dee", json!({ "isMasterAdmin": true, "isBlocked": true })),
        ("Eve", json!({ "isMasterAdmin": false })),
    ] {
        person(&world.pool, name, columns).await?;
    }
    let app = world.app(CoreDomainConfig::default());

    let row = world.listed(&app, "master-admin-two-factor").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["tier"], "recommended");
    assert_eq!(row["isFinished"], false);
    assert_eq!(
        row["masterAdminsWithoutTwoFactor"],
        json!(["ada@example.test"])
    );
    assert_eq!(row["canChoose"], Value::Null);
    // The checks are in the catalogue's order: right after sign-ups.
    let answer = world.checklist(&app).await?;
    let ids: Vec<&str> = answer["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|check| check["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "email",
            "https",
            "signups",
            "master-admin-two-factor",
            "sms-and-calls",
            "probes",
            "backups",
            "update-checks",
            "outage-notifications",
            "browser-push",
            "slack-and-microsoft-teams",
            "ai-provider",
            "single-sign-on",
        ]
    );
    assert!(answer.get("unreadable").is_none(), "{answer}");

    run(
        &world.pool,
        r#"UPDATE "GlobalConfig" SET "requireTwoFactorAuthForMasterAdmins" = TRUE"#,
    )
    .await?;
    let row = world.listed(&app, "master-admin-two-factor").await?;
    assert_eq!(row["status"], "done", "{row}");
    assert_eq!(row["isRequiredOfMasterAdmins"], true);
    assert_eq!(row["masterAdminsYetToSetUpCount"], 1);
    assert!(row.get("masterAdminsWithoutTwoFactor").is_none());

    run(
        &world.pool,
        r#"UPDATE "GlobalConfig" SET "requireTwoFactorAuthForMasterAdmins" = FALSE"#,
    )
    .await?;
    sqlx::query(r#"UPDATE "User" SET "enableTwoFactorAuth" = TRUE WHERE "_id" = $1"#)
        .bind(world.admin)
        .execute(&world.pool)
        .await?;
    let row = world.listed(&app, "master-admin-two-factor").await?;
    assert_eq!(row["status"], "done", "{row}");
    assert_eq!(row["isFinished"], true);
    assert!(row.get("masterAdminsWithoutTwoFactor").is_none());
    assert!(row.get("isRequiredOfMasterAdmins").is_none());
    Ok(())
}

/// The email row says which setting the server's email lacks, as Settings >
/// Emails names it, and in words that the page says in its reader's language
/// (#17976). The scope of a sign-in with OAuth is one of them.
#[tokio::test]
async fn the_checklist_says_which_setting_the_servers_email_lacks() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let app = world.app(CoreDomainConfig::default());

    let row = world.listed(&app, "email").await?;
    let nothing = "Nothing is set up under Settings > Emails yet.";
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["reason"], nothing);
    assert_eq!(
        row["reasonWords"],
        json!({ "template": nothing, "values": {} })
    );

    run(
        &world.pool,
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP', "smtpTransportType" = 'Microsoft Graph',
               "smtpFromEmail" = 'oneuptime@example.com', "smtpFromName" = 'OneUptime',
               "smtpClientId" = 'client', "smtpClientSecret" = 'secret',
               "smtpTokenUrl" = 'https://login.example.com/oauth2/token'"#,
    )
    .await?;
    let row = world.listed(&app, "email").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(
        row["reason"],
        "Microsoft Graph: the OAuth Scope is not set under Settings > Emails."
    );
    let words = json!({
        "template": "{{provider}}: the {{field}} is not set under Settings > Emails.",
        "values": { "provider": "Microsoft Graph", "field": "OAuth Scope" },
    });
    assert_eq!(row["reasonWords"], words);
    assert_eq!(row["channels"][0]["setUpProblemWords"], words);

    run(
        &world.pool,
        r#"UPDATE "GlobalConfig" SET "smtpScope" = 'mail.send'"#,
    )
    .await?;
    let row = world.listed(&app, "email").await?;
    assert_eq!(row["status"], "untested", "{row}");
    assert_eq!(row["reason"], Value::Null);
    assert!(row.get("reasonWords").is_none(), "{row}");
    Ok(())
}

/// The Probes row is done once a global probe reports, and the sending
/// status counts the global probes and those that report
/// (`getGlobalProbesStatus`); a project's own probe counts for neither. The
/// Global Runners row is listed only while there is a global Runner, done
/// while one heartbeated within the alive window.
#[tokio::test]
async fn the_checklist_reads_the_global_probes_and_runners() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let app = world.app(CoreDomainConfig::default());
    let probe = |name: &str, is_global: bool, status: &str| {
        json!({
            "name": name, "slug": format!("{}-{}", name, Uuid::new_v4().simple()),
            "key": Uuid::new_v4().to_string(), "probeVersion": "18.8.0",
            "isGlobalProbe": is_global, "connectionStatus": status,
        })
    };

    let row = world.listed(&app, "probes").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["canChoose"], "skipped");
    assert!(world.row(&app, "global-runners").await?.is_none());
    let (status, sending) = world
        .call(&app, Method::GET, "/api/global-config/sending-status", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{sending}");
    assert_eq!(sending["globalProbes"], Value::Null);

    written(&world.pool, "Probe", probe("us-east", true, "disconnected")).await?;
    written(&world.pool, "Probe", probe("acme", false, "connected")).await?;
    let row = world.listed(&app, "probes").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    written(&world.pool, "Probe", probe("eu-west", true, "connected")).await?;
    let row = world.listed(&app, "probes").await?;
    assert_eq!(row["status"], "done", "{row}");
    assert_eq!(row["canChoose"], Value::Null);
    let (_, sending) = world
        .call(&app, Method::GET, "/api/global-config/sending-status", None)
        .await?;
    assert_eq!(
        sending["globalProbes"],
        json!({ "total": 2, "reporting": 1 })
    );

    let runner = written(
        &world.pool,
        "Runner",
        json!({
            "name": "Global runner", "slug": format!("runner-{}", Uuid::new_v4().simple()),
            "key": Uuid::new_v4().to_string(), "isGlobalRunner": true,
        }),
    )
    .await?;
    run(
        &world.pool,
        r#"UPDATE "Runner" SET "lastAlive" = now() - interval '1 hour'"#,
    )
    .await?;
    let row = world.listed(&app, "global-runners").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["tier"], "optional");
    assert_eq!(row["canChoose"], Value::Null);
    sqlx::query(r#"UPDATE "Runner" SET "lastAlive" = now() WHERE "_id" = $1"#)
        .bind(runner)
        .execute(&world.pool)
        .await?;
    let row = world.listed(&app, "global-runners").await?;
    assert_eq!(row["status"], "done", "{row}");
    Ok(())
}

/// A global LLM provider sets up OneUptime AI, and a global single sign-on
/// provider that is on sets up single sign-on; a project's own provider and
/// one switched off count for nothing. Browser push is set up with both
/// VAPID keys, or with neither and the installation's own pair, never with
/// one of them; the test push is offered while push is not turned off.
#[tokio::test]
async fn the_checklist_reads_llm_providers_single_sign_on_and_push_keys() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let app = world.app(CoreDomainConfig {
        install_kind: ou_config::setup::InstallKind::DockerCompose,
        ..CoreDomainConfig::default()
    });
    let provider = |is_global: bool| {
        json!({
            "name": "Claude", "slug": format!("llm-{}", Uuid::new_v4().simple()),
            "llmType": "Anthropic", "isGlobalLlm": is_global,
        })
    };
    let oidc = |is_enabled: bool| {
        json!({
            "name": "Okta", "description": "Company sign-in",
            "discoveryURL": "https://idp.example.test/.well-known/openid-configuration",
            "issuerURL": "https://idp.example.test", "clientId": "oneuptime",
            "clientSecret": "secret", "scopes": "openid email profile",
            "emailClaimName": "email", "nameClaimName": "name", "isEnabled": is_enabled,
        })
    };

    for id in ["ai-provider", "single-sign-on", "browser-push"] {
        let row = world.listed(&app, id).await?;
        assert_eq!(row["status"], "not-set-up", "{row}");
        assert_eq!(row["tier"], "optional");
    }
    let push = world.listed(&app, "browser-push").await?;
    assert_eq!(push["installKind"], "docker-compose");
    assert_eq!(push["tests"], json!(["push"]));

    written(&world.pool, "LlmProvider", provider(false)).await?;
    written(&world.pool, "GlobalOIDC", oidc(false)).await?;
    assert_eq!(
        world.listed(&app, "ai-provider").await?["status"],
        "not-set-up"
    );
    assert_eq!(
        world.listed(&app, "single-sign-on").await?["status"],
        "not-set-up"
    );
    written(&world.pool, "LlmProvider", provider(true)).await?;
    written(&world.pool, "GlobalOIDC", oidc(true)).await?;
    assert_eq!(world.listed(&app, "ai-provider").await?["status"], "done");
    assert_eq!(
        world.listed(&app, "single-sign-on").await?["status"],
        "done"
    );

    sqlx::query(
        r#"INSERT INTO "InstanceVapidKey" ("_id", "version", "publicKey", "privateKey")
           VALUES ($1, 1, 'BPublicKey', 'encrypted-private-key')"#,
    )
    .bind(Uuid::nil())
    .execute(&world.pool)
    .await?;
    assert_eq!(world.listed(&app, "browser-push").await?["status"], "done");
    let one_key = world.app(CoreDomainConfig {
        browser_push_keys: BrowserPushKeys::One,
        ..CoreDomainConfig::default()
    });
    assert_eq!(
        world.listed(&one_key, "browser-push").await?["status"],
        "not-set-up"
    );
    run(&world.pool, r#"DELETE FROM "InstanceVapidKey""#).await?;
    let both_keys = world.app(CoreDomainConfig {
        browser_push_keys: BrowserPushKeys::Both,
        ..CoreDomainConfig::default()
    });
    assert_eq!(
        world.listed(&both_keys, "browser-push").await?["status"],
        "done"
    );

    // Push turned off for the server: no test push is offered.
    run(
        &world.pool,
        r#"UPDATE "GlobalConfig" SET "disablePushNotifications" = TRUE"#,
    )
    .await?;
    let push = world.listed(&both_keys, "browser-push").await?;
    assert_eq!(push["tests"], json!([]), "{push}");
    Ok(())
}

/// Update checks say whether the last one reached GitHub, and why not, and
/// are off with `DISABLE_UPDATE_CHECK`. Outage notifications are not set up
/// while nobody would be told when the server's email stops working, done
/// once an alert destination would be, and an admin may do without them:
/// the choice is kept, and says who made it.
#[tokio::test]
async fn the_update_check_and_outage_notifications_rows_say_where_they_stand() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let app = world.app(CoreDomainConfig::default());

    run(
        &world.pool,
        r#"UPDATE "GlobalConfig" SET "updateCheckLastFailure" = 'GitHub answered 503.',
               "latestReleaseCheckedAt" = '2026-12-17T08:00:00Z'"#,
    )
    .await?;
    let row = world.listed(&app, "update-checks").await?;
    assert_eq!(row["status"], "failing", "{row}");
    assert_eq!(row["reason"], "GitHub answered 503.");
    assert_eq!(row["time"], "2026-12-17T08:00:00.000Z");
    assert_eq!(row["canChoose"], "skipped");
    let off = world.app(CoreDomainConfig {
        update_check_disabled: true,
        ..CoreDomainConfig::default()
    });
    let row = world.listed(&off, "update-checks").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["time"], Value::Null);
    assert_eq!(row["reason"], Value::Null);

    let row = world.listed(&app, "outage-notifications").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["canChoose"], "skipped");
    let (status, answer) = world
        .call(
            &app,
            Method::POST,
            "/api/global-config/setup-checklist/choice",
            Some(json!({ "check": "outage-notifications", "choice": "skipped" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let row = world.listed(&app, "outage-notifications").await?;
    assert_eq!(row["status"], "skipped", "{row}");
    assert_eq!(row["isFinished"], true);
    assert_eq!(row["choice"]["byUserId"], json!(world.admin.to_string()));
    assert_eq!(row["choice"]["byName"], "Ada");

    run(
        &world.pool,
        r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" =
               '[{"id":"hook","kind":"webhook","name":"Ops","url":"https://hooks.example.test/in","secret":"a-shared-secret-of-32-characters"}]'"#,
    )
    .await?;
    let row = world.listed(&app, "outage-notifications").await?;
    assert_eq!(row["status"], "done", "{row}");
    assert_eq!(row["choice"], Value::Null);
    assert_eq!(row["canChoose"], Value::Null);

    // HTTP_PROTOCOL is not https: not set up, with no reason of OneUptime's own.
    let row = world.listed(&app, "https").await?;
    assert_eq!(row["status"], "not-set-up", "{row}");
    assert_eq!(row["reason"], Value::Null);
    Ok(())
}

/// A fact the checklist cannot read is taken as none and named in the
/// answer's `unreadable` (#12759), so OneUptime Health says the checklist
/// was not all read; the rest of the checklist is answered.
#[tokio::test]
async fn a_fact_that_cannot_be_read_is_named_and_taken_as_none() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let app = world.app(CoreDomainConfig::default());
    run(&world.pool, r#"DROP TABLE "LlmProvider" CASCADE"#).await?;
    let answer = world.checklist(&app).await?;
    assert_eq!(
        answer["unreadable"],
        json!(["the global LLM providers"]),
        "{answer}"
    );
    let ai = answer["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["id"] == "ai-provider"))
        .ok_or("no ai-provider row")?;
    assert_eq!(ai["status"], "not-set-up");
    Ok(())
}

/// OneUptime Health reads the same checklist (`server-setup`, Node's
/// `setupFindings`) through `HealthServerSetup`: a required step that is
/// open is something to fix, in the checklist's words; a recommended one is
/// worth a look; the master admins a password alone signs in are named; and
/// outage notifications that reach nobody are said in words of their own.
#[tokio::test]
async fn oneuptime_health_says_the_open_steps_of_the_same_checklist() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let source = HealthServerSetup::new(
        Arc::new(PgCoreStore::new(world.pool.clone())),
        CoreDomainConfig::default(),
        Arc::new(CommunityEditionFeatures),
        world.server_alert_tests(),
        "",
    );
    let answer = with_scrubbed_reasons(source.checklist().await?);
    let found = setup_findings(&answer, ou_config::setup::InstallKind::DockerCompose);
    let level_of = |id: &str| {
        found
            .iter()
            .find(|finding| finding.id == id)
            .map(|finding| finding.level)
    };
    // HTTP_PROTOCOL is http and anyone may sign up: required, so to fix.
    assert_eq!(
        level_of("setup-https"),
        Some(InstallationHealthLevel::Fix),
        "{found:?}"
    );
    assert_eq!(
        level_of("setup-signups"),
        Some(InstallationHealthLevel::Fix)
    );
    // No global probe reports, and nothing backs the server up: worth a look.
    assert_eq!(
        level_of("setup-probes"),
        Some(InstallationHealthLevel::Warn)
    );
    assert_eq!(
        level_of("setup-backups"),
        Some(InstallationHealthLevel::Warn)
    );
    // Ada is a master admin a password alone signs in, and nobody is told when email stops.
    let named = found
        .iter()
        .find(|finding| finding.id == MASTER_ADMIN_WITHOUT_2FA)
        .ok_or_else(|| format!("no {MASTER_ADMIN_WITHOUT_2FA}: {found:?}"))?;
    assert_eq!(
        named.values.get("emails").map(String::as_str),
        Some("ada@example.test")
    );
    assert_eq!(
        level_of(OUTAGE_NOTIFICATIONS_REACH_NOBODY),
        Some(InstallationHealthLevel::Warn)
    );
    // An optional step that is not set up is a choice, not a fault.
    assert_eq!(level_of("setup-ai-provider"), None);
    assert_eq!(level_of("setup-master-admin-two-factor"), None);
    Ok(())
}

//! A playbook's webhooks are signed with the secret of their own step, which whoever may change
//! the playbook is shown once and can have made anew (#18751): the server's routes and its runs
//! on one test PostgreSQL, and a receiver that checks what it is sent.

use super::{email_of, step, world, TestResult, World, SECRET};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use chrono::Utc;
use ou_base_api::pg_auth::{PgAuthResolver, PgAuthSettings};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::{build_router, PlatformAuth};
use ou_http_kit::sign_oneuptime_webhook;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

/// A webhook as its receiver got it: the signature, and the body as it came.
type Received = (String, Bytes);

/// Whether the receiver, holding `secret`, finds that OneUptime sent what it got.
fn is_signed_with(secret: &str, (signature, body): &Received) -> bool {
    *signature == sign_oneuptime_webhook(secret, body)
}

async fn keep(
    State(received): State<Arc<Mutex<Vec<Received>>>>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let signature = headers.get("x-oneuptime-signature");
    let signature = signature.and_then(|value| value.to_str().ok());
    let signature = signature.unwrap_or_default().to_string();
    received.lock().push((signature, body));
    StatusCode::OK
}

async fn serve(app: Router) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

/// The world of the runs, with a receiver for their webhooks and the server's own routes.
struct Signing {
    w: World,
    received: Arc<Mutex<Vec<Received>>>,
    /// Where the receiver takes webhooks.
    receiver: String,
    /// The server.
    api: String,
    audit: Arc<RecordingAuditEmitter>,
}

/// Who asks the server.
#[derive(Clone, Copy)]
enum Caller<'a> {
    Nobody,
    Ana,
    Ben,
    ApiKey(&'a str),
}

/// An answer of the server.
struct Answer {
    status: StatusCode,
    cache_control: String,
    body: Value,
}

impl Answer {
    fn secret(&self) -> TestResult<String> {
        let secret = self.body["secret"].as_str();
        Ok(secret.ok_or("the answer holds a secret")?.to_string())
    }
}

async fn signing(pool: &PgPool) -> TestResult<Signing> {
    let mut w = world(pool).await?;
    let received = Arc::new(Mutex::new(Vec::new()));
    let receiver = Router::new()
        .route("/case", post(keep))
        .with_state(Arc::clone(&received));
    let receiver = format!("{}/case", serve(receiver).await?);
    w.deps = w.deps.clone().with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
        // The receiver is on this machine: an operator lets webhooks reach it so.
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
    ]));
    for user in [w.ana, w.ben] {
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken",
                   "refreshTokenExpiresAt", "isRevoked", "createdAt", "updatedAt")
               VALUES ($1, 1, $1, $2, NOW() + INTERVAL '1 day', FALSE, NOW(), NOW())"#,
        )
        .bind(user)
        .bind(format!("refresh-{}", user.simple()))
        .execute(pool)
        .await?;
    }

    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        },
    );
    let config = PlatformConfig {
        encryption_secret: SECRET.to_string(),
        token_signing_key: SECRET.to_string(),
        ..PlatformConfig::default()
    };
    let store = PgPlatformStore::new(pool.clone(), &config);
    let state = PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_hooked_service(Arc::new(service));
    let callers = PgAuthResolver::new(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            ..PgAuthSettings::default()
        },
    )
    .await?;
    let api = serve(build_router(
        Arc::new(state),
        PlatformAuth::new(Arc::new(callers)),
    ))
    .await?;
    Ok(Signing {
        w,
        received,
        receiver,
        api,
        audit,
    })
}

impl Signing {
    /// A playbook that adds a note and then sends the case to the receiver.
    async fn playbook(&self) -> TestResult<Uuid> {
        let steps = json!([
            step("note", "Add Case Note", json!({ "note": "On it." })),
            step("hook", "Send Webhook", json!({ "url": self.receiver })),
        ]);
        self.w.playbook("Hand on", steps).await
    }

    async fn ask(
        &self,
        caller: Caller<'_>,
        path: &str,
        playbook: &str,
        step: &str,
    ) -> TestResult<Answer> {
        let request = reqwest::Client::new()
            .post(format!(
                "{}/api/security-playbook/{playbook}/{path}",
                self.api
            ))
            .header("tenantid", self.w.project.to_string())
            .json(&json!({ "stepId": step }));
        let signed_in = |user: Uuid, name: &str| {
            let now = Utc::now().timestamp();
            let fields = SessionTokenFields {
                user_id: user.to_string(),
                email: email_of(name),
                name: name.to_string(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: user.to_string(),
                signed_in_at_ms: Some(now * 1_000),
                last_active_at_ms: Some(now * 1_000),
            };
            let token = sign_session_token(SECRET, &fields, now, 3_600);
            format!("user-token={token}")
        };
        let request = match caller {
            Caller::Nobody => request,
            Caller::Ana => request.header("cookie", signed_in(self.w.ana, "Ana")),
            Caller::Ben => request.header("cookie", signed_in(self.w.ben, "Ben")),
            Caller::ApiKey(key) => request.header("apikey", key),
        };
        let answer = request.send().await?;
        let cache_control = answer.headers().get("cache-control");
        let cache_control = cache_control.and_then(|value| value.to_str().ok());
        Ok(Answer {
            status: StatusCode::from_u16(answer.status().as_u16())?,
            cache_control: cache_control.unwrap_or_default().to_string(),
            body: serde_json::from_str(&answer.text().await?).unwrap_or_default(),
        })
    }

    /// Ana opens the signing secret of the playbook's webhook.
    async fn open(&self, playbook: Uuid) -> TestResult<Answer> {
        let playbook = playbook.to_string();
        let path = "webhook-secret";
        self.ask(Caller::Ana, path, &playbook, "hook").await
    }

    /// Ana has a new one made.
    async fn renew(&self, playbook: Uuid) -> TestResult<Answer> {
        let playbook = playbook.to_string();
        let path = "renew-webhook-secret";
        self.ask(Caller::Ana, path, &playbook, "hook").await
    }

    /// Runs the playbook on the case: what its last step said, and what the receiver got.
    async fn run(&self, playbook: Uuid) -> TestResult<(String, Vec<Received>)> {
        self.received.lock().clear();
        let run = self.w.start(playbook).await?;
        self.w.run_queued().await?;
        self.outcome(run).await
    }

    async fn outcome(&self, run: Uuid) -> TestResult<(String, Vec<Received>)> {
        let words = self.w.step_words(run).await?;
        let said = words.last().cloned().unwrap_or_default();
        Ok((said, self.received.lock().clone()))
    }

    async fn secrets_kept(&self) -> TestResult<Vec<String>> {
        let kept = sqlx::query_scalar(r#"SELECT "secret" FROM "ou_playbook_webhook_secrets""#);
        Ok(kept.fetch_all(&self.w.pool).await?)
    }
}

/// The step shows its secret once, and the receiver checks its webhooks with it. From then on the
/// step shows the secret's last four characters.
#[tokio::test]
async fn a_webhook_is_signed_with_the_secret_its_step_showed_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = signing(&pool).await?;
    let playbook = s.playbook().await?;

    let first = s.open(playbook).await?;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert!(first.cache_control.contains("no-store"));
    let secret = first.secret()?;
    assert_eq!(secret.len(), 64);
    assert_eq!(first.body["secretHint"], json!(secret[60..]));

    let (said, got) = s.run(playbook).await?;
    assert_eq!(got.len(), 1, "{said}");
    assert!(is_signed_with(&secret, &got[0]));
    assert!(!is_signed_with("another secret", &got[0]));
    let case: Value = serde_json::from_slice(&got[0].1)?;
    assert_eq!(case["case"]["id"], json!(s.w.case.to_string()));

    let again = s.open(playbook).await?;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.body, json!({ "secretHint": secret[60..] }));
    Ok(())
}

/// A step saved before it had a secret is signed from its next run on, with the one secret it
/// shows whoever opens it later.
#[tokio::test]
async fn a_step_that_showed_no_secret_yet_is_signed_too() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = signing(&pool).await?;
    let playbook = s.playbook().await?;

    let (_, first) = s.run(playbook).await?;
    let (_, second) = s.run(playbook).await?;
    let secret = s.open(playbook).await?.secret()?;
    for got in [&first, &second] {
        assert_eq!(got.len(), 1);
        assert!(is_signed_with(&secret, &got[0]));
    }

    // Each playbook's step has its own, also where the steps have the same id.
    let other = s.playbook().await?;
    assert_ne!(s.open(other).await?.secret()?, secret);
    Ok(())
}

/// A new secret signs from the next webhook on, and the audit log says who had it made, without
/// the secret. Opening one is no change of the playbook.
#[tokio::test]
async fn a_new_secret_signs_from_the_next_webhook_on() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = signing(&pool).await?;
    let playbook = s.playbook().await?;
    let old = s.open(playbook).await?.secret()?;
    assert!(s.audit.events().is_empty());

    let renewed = s.renew(playbook).await?;
    assert_eq!(renewed.status, StatusCode::OK, "{}", renewed.body);
    assert!(renewed.cache_control.contains("no-store"));
    let new = renewed.secret()?;
    assert_ne!(new, old);
    assert_eq!(renewed.body["secretHint"], json!(new[60..]));
    let events = s.audit.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].table_name, "SecurityPlaybook");
    assert_eq!(events[0].operation, "update");
    assert_eq!(events[0].record_id, playbook.to_string());
    assert_eq!(events[0].user_id, Some(s.w.ana.to_string()));

    let (_, got) = s.run(playbook).await?;
    assert_eq!(got.len(), 1);
    assert!(is_signed_with(&new, &got[0]));
    assert!(!is_signed_with(&old, &got[0]));
    let again = s.open(playbook).await?;
    assert_eq!(again.body, json!({ "secretHint": new[60..] }));

    // A step that never had one can start with a new one.
    let fresh = s.playbook().await?;
    let secret = s.renew(fresh).await?.secret()?;
    let (_, got) = s.run(fresh).await?;
    assert!(is_signed_with(&secret, &got[0]));
    Ok(())
}

/// Who may change the playbook opens the secret of its webhook and has a new one made, a person
/// or an API key; whoever may only read and run it does not.
#[tokio::test]
async fn a_secret_is_for_whoever_may_change_the_playbook() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = signing(&pool).await?;
    let playbook = s.playbook().await?;
    let id = playbook.to_string();

    let other_project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Other', $2, NOW(), NOW())"#,
    )
    .bind(other_project)
    .bind(format!("other-{}", other_project.simple()))
    .execute(&pool)
    .await?;
    let theirs = s.playbook().await?;
    sqlx::query(r#"UPDATE "SecurityPlaybook" SET "projectId" = $2 WHERE "_id" = $1"#)
        .bind(theirs)
        .bind(other_project)
        .execute(&pool)
        .await?;
    let (theirs, missing) = (theirs.to_string(), Uuid::new_v4().to_string());

    for path in ["webhook-secret", "renew-webhook-secret"] {
        for (caller, playbook, step, refusal) in [
            (Caller::Nobody, &id, "hook", StatusCode::UNAUTHORIZED),
            (Caller::Ben, &id, "hook", StatusCode::UNPROCESSABLE_ENTITY),
            (Caller::Ana, &theirs, "hook", StatusCode::NOT_FOUND),
            (Caller::Ana, &missing, "hook", StatusCode::NOT_FOUND),
            // Steps of the playbook that send no webhook, or that it does not have.
            (Caller::Ana, &id, "note", StatusCode::NOT_FOUND),
            (Caller::Ana, &id, "gone", StatusCode::NOT_FOUND),
            (Caller::Ana, &id, "", StatusCode::NOT_FOUND),
        ] {
            let refused = s.ask(caller, path, playbook, step).await?;
            assert_eq!(refused.status, refusal, "{path} {step}: {}", refused.body);
            assert!(refused.body.get("secret").is_none());
            assert!(refused.body.get("secretHint").is_none());
        }
        let no_id = s.ask(Caller::Ana, path, "not-an-id", "hook").await?;
        assert_eq!(no_id.status, StatusCode::BAD_REQUEST);
    }
    assert!(s.secrets_kept().await?.is_empty());

    let (key_id, key) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "projectId", "name", "slug", "apiKey", "expiresAt",
               "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Playbooks', $3, $4, NOW() + INTERVAL '30 days', NOW(), NOW(), 1)"#,
    )
    .bind(key_id)
    .bind(s.w.project)
    .bind(format!("key-{}", key_id.simple()))
    .bind(key)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "projectId", "apiKeyId", "permission",
               "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'EditSecurityPlaybook', FALSE, NOW(), NOW(), 1),
                  ($4, $2, $3, 'ReadSecurityPlaybook', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.w.project)
    .bind(key_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let key = key.to_string();
    let opened = s.ask(Caller::ApiKey(&key), "webhook-secret", &id, "hook");
    let secret = opened.await?.secret()?;
    let (_, got) = s.run(playbook).await?;
    assert!(is_signed_with(&secret, &got[0]));
    Ok(())
}

/// The secret is kept encrypted, and whoever reads the playbook, its run, the case's timeline or
/// the webhook log does not read it there.
#[tokio::test]
async fn a_secret_is_in_nothing_that_a_reader_gets() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = signing(&pool).await?;
    let playbook = s.playbook().await?;
    let secret = s.open(playbook).await?.secret()?;
    let (_, got) = s.run(playbook).await?;
    assert_eq!(got.len(), 1);

    let kept = s.secrets_kept().await?;
    assert_eq!(kept.len(), 1);
    assert!(kept[0].starts_with("U2FsdGVkX1") && !kept[0].contains(&secret));
    for table in [
        "SecurityPlaybook",
        "SecurityPlaybookRun",
        "SecurityCaseFeed",
        "WebhookLog",
    ] {
        let rows = format!(r#"SELECT whole::text FROM "{table}" AS whole"#);
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
            .fetch_all(&pool)
            .await?;
        assert!(!rows.is_empty(), "{table}");
        for row in rows {
            assert!(!row.contains(&secret), "{table}");
            assert!(!row.contains(&got[0].0), "{table}");
        }
    }
    let webhook_log_ids: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "_id" FROM "WebhookLog""#)
        .fetch_all(&pool)
        .await?;
    assert!(!webhook_log_ids.is_empty());
    assert!(webhook_log_ids.iter().all(|id| id.get_version_num() == 7));

    // It goes with its playbook.
    sqlx::query(r#"DELETE FROM "SecurityPlaybook" WHERE "_id" = $1"#)
        .bind(playbook)
        .execute(&pool)
        .await?;
    assert!(s.secrets_kept().await?.is_empty());
    Ok(())
}

/// A case is never sent without a signature: a run whose playbook was deleted, and a step whose
/// secret this server cannot decrypt, say so. A new secret helps the second.
#[tokio::test]
async fn a_webhook_that_cannot_be_signed_is_not_sent() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = signing(&pool).await?;
    let playbook = s.playbook().await?;
    let secret = s.open(playbook).await?.secret()?;
    sqlx::query(r#"UPDATE "ou_playbook_webhook_secrets" SET "secret" = 'enc:v1:of-another-key'"#)
        .execute(&pool)
        .await?;

    let (said, got) = s.run(playbook).await?;
    assert!(got.is_empty());
    assert!(
        said.contains("does not decrypt") && said.contains("rotate it"),
        "{said}"
    );
    let opened = s.open(playbook).await?;
    assert_eq!(opened.status, StatusCode::OK);
    assert_eq!(opened.body, json!({ "secretHint": null }));
    let new = s.renew(playbook).await?.secret()?;
    assert_ne!(new, secret);
    let (_, got) = s.run(playbook).await?;
    assert_eq!(got.len(), 1);
    assert!(is_signed_with(&new, &got[0]));

    s.received.lock().clear();
    let run = s.w.start(playbook).await?;
    sqlx::query(r#"DELETE FROM "SecurityPlaybook" WHERE "_id" = $1"#)
        .bind(playbook)
        .execute(&pool)
        .await?;
    s.w.run_queued().await?;
    let (said, got) = s.outcome(run).await?;
    assert!(got.is_empty());
    assert!(said.contains("playbook was deleted"), "{said}");
    Ok(())
}

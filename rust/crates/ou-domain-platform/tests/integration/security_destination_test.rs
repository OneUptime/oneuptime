//! `POST /security-event-destination/test` (`SecurityEventDestinationAPI`'s test), through the
//! platform's routes on the test PostgreSQL with a fake SIEM behind them: who may ask, whose
//! destination it is, the settings tested - a saved destination's with the form's values over
//! them, or settings never saved - and what the SIEM was sent and answered.
use crate::common::{
    member_headers, platform_parts, router, send, send_json, HttpResponse, TestResult,
};
use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use axum::http::{Method, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::security_event_forward::destination_test::TEST_EVENT_SENT;
use ou_domain_platform::security_event_forward::send::{
    DestinationAnswer, DestinationRequest, DestinationTransport,
};
use ou_testkit::TestPgDatabase;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const NOT_ALLOWED: &str =
    "Testing a destination takes Security Admin, or Project Owner or Project Admin.";
const NOT_THEIRS: &str = "You are not authorized to access this project's data.";

/// A SIEM that answers every request alike, and keeps what it was asked.
#[derive(Debug)]
struct FakeSiem {
    answer: Mutex<(u16, Value)>,
    asked: Mutex<Vec<DestinationRequest>>,
}

impl FakeSiem {
    fn answering(status: u16, body: Value) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new((status, body)),
            asked: Mutex::new(Vec::new()),
        })
    }

    /// Each request asked: where, its `authorization` header, and its body.
    fn asked(&self) -> Vec<(String, String, String)> {
        self.asked
            .lock()
            .iter()
            .map(|request| {
                let authorization = request
                    .headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default();
                (request.url.clone(), authorization, request.body.clone())
            })
            .collect()
    }
}

#[async_trait]
impl DestinationTransport for FakeSiem {
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
        self.asked.lock().push(request);
        let (status, body) = self.answer.lock().clone();
        Ok(DestinationAnswer {
            status,
            body: body.to_string(),
        })
    }
}

/// A server with one project, its routes sending to `siem`.
struct Server {
    pool: PgPool,
    project: Uuid,
    router: Router,
    _postgres: TestPgDatabase,
}

impl Server {
    async fn new(siem: &Arc<FakeSiem>) -> TestResult<Option<Self>> {
        let Some((postgres, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 'Destinations', $2, 1, 'System', NOW(), NOW())"#,
        )
        .bind(project)
        .bind(project.simple().to_string())
        .execute(&pool)
        .await?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "destinations-test-encryption-secret-0123456789".to_string(),
                ..PgServiceConfig::default()
            },
        );
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::new(service),
            Arc::new(LocalCacheBackend::new(1024)),
        );
        let connections = SecurityConnections::new(deps)
            .with_destination_transport(Arc::clone(siem) as Arc<dyn DestinationTransport>);
        let (state, _) = platform_parts();
        Ok(Some(Self {
            pool,
            project,
            router: router(Arc::new(state.with_security_connections(connections))),
            _postgres: postgres,
        }))
    }

    /// A destination of the project to `provider`, its credentials stored as a save stores
    /// them.
    async fn destination(&self, provider: &str, config: Value, secrets: Value) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "SecurityEventDestination"
                   ("version", "projectId", "name", "provider", "config", "secrets", "createdByActorType")
               VALUES (1, $1, 'SIEM', $2, $3, $4, 'System') RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(provider)
        .bind(config)
        .bind(secrets.to_string())
        .fetch_one(&self.pool)
        .await?)
    }

    /// A destination's settings as they are stored.
    async fn stored(&self, id: Uuid) -> TestResult<(Value, String)> {
        Ok(sqlx::query_as(
            r#"SELECT "config", "secrets" FROM "SecurityEventDestination" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn test_as(&self, headers: &[(&str, &str)], body: &Value) -> TestResult<HttpResponse> {
        send_json(
            &self.router,
            Method::POST,
            "/api/security-event-destination/test",
            headers,
            body,
        )
        .await
    }
}

/// A Google Cloud service account's key file, as a person pastes it.
fn service_account_json() -> TestResult<String> {
    let pair = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'_> = pair.as_der()?;
    let private_key = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    Ok(json!({
        "type": "service_account",
        "client_email": "importer@example-project.iam.gserviceaccount.com",
        "private_key": private_key,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

/// The answer to a test the server took: `isSuccessful` and `message`.
fn answered(response: &HttpResponse) -> TestResult<(bool, String)> {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.text());
    let body = response.json()?;
    Ok((
        body.get("isSuccessful")
            .and_then(Value::as_bool)
            .ok_or("isSuccessful")?,
        body.get("message")
            .and_then(Value::as_str)
            .ok_or("message")?
            .to_string(),
    ))
}

/// What a refused request is answered with.
fn refused(response: &HttpResponse) -> TestResult<(StatusCode, String)> {
    let body = response.json()?;
    Ok((
        response.status,
        body.get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    ))
}

fn bad_data(message: &str) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, message.to_string())
}

#[tokio::test]
async fn only_who_may_change_a_destination_tests_it_and_only_their_projects_own() -> TestResult {
    let siem = FakeSiem::answering(200, json!({ "errors": false }));
    let server = ou_testkit::or_skip!(Server::new(&siem).await?);
    let destination = server
        .destination(
            "elastic-security",
            json!({ "elasticsearchUrl": "https://es.example.com" }),
            json!({ "apiKey": "stored-key" }),
        )
        .await?;
    let body = json!({ "destinationId": destination });
    let (user, project) = (Uuid::new_v4().to_string(), server.project.to_string());
    let other_project = Uuid::new_v4().to_string();

    let anonymous = send(
        &server.router,
        Method::POST,
        "/api/security-event-destination/test",
        &[],
        None,
    )
    .await?;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    for role in ["SecurityViewer", "SecurityMember", "ProjectMember"] {
        let response = server
            .test_as(&member_headers(&user, &project, role), &body)
            .await?;
        assert_eq!(
            refused(&response)?,
            (StatusCode::UNPROCESSABLE_ENTITY, NOT_ALLOWED.to_string()),
            "{role}"
        );
    }
    // Who may, in another project: the destination is answered as one that is nowhere.
    let response = server
        .test_as(
            &member_headers(&user, &other_project, "ProjectOwner"),
            &body,
        )
        .await?;
    assert_eq!(
        refused(&response)?,
        (StatusCode::UNPROCESSABLE_ENTITY, NOT_THEIRS.to_string())
    );
    assert!(siem.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_saved_destination_is_tested_with_the_form_s_values_over_it() -> TestResult {
    let siem = FakeSiem::answering(200, json!({ "errors": false }));
    let server = ou_testkit::or_skip!(Server::new(&siem).await?);
    let config = json!({ "elasticsearchUrl": "https://es.example.com" });
    let secrets = json!({ "apiKey": "stored-key" });
    let destination = server
        .destination("elastic-security", config.clone(), secrets.clone())
        .await?;
    let user = Uuid::new_v4().to_string();
    let project = server.project.to_string();
    let admin = member_headers(&user, &project, "SecurityAdmin");

    // As it is saved: its address, and its stored key, never returned.
    let response = server
        .test_as(&admin, &json!({ "destinationId": destination }))
        .await?;
    assert_eq!(answered(&response)?, (true, TEST_EVENT_SENT.to_string()));
    assert!(!response.text()?.contains("stored-key"));
    let asked = siem.asked();
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0].0.starts_with("https://es.example.com/"),
        "{}",
        asked[0].0
    );
    assert_eq!(asked[0].1, "ApiKey stored-key");
    assert!(asked[0].2.contains(
        "OneUptime connection test: this destination can send security events to Elastic Security."
    ));

    // The edit form's unsaved values over it: an address and a key typed, or a key left empty.
    let response = server
        .test_as(
            &admin,
            &json!({
                "destinationId": destination,
                "config": { "elasticsearchUrl": "https://es2.example.com" },
                "secrets": { "apiKey": "typed-key" },
            }),
        )
        .await?;
    assert!(answered(&response)?.0);
    let response = server
        .test_as(
            &admin,
            &json!({ "destinationId": destination, "secrets": { "apiKey": "" } }),
        )
        .await?;
    assert!(answered(&response)?.0);
    let asked = siem.asked();
    assert!(asked[1].0.starts_with("https://es2.example.com/"));
    assert_eq!(asked[1].1, "ApiKey typed-key");
    assert!(asked[2].0.starts_with("https://es.example.com/"));
    assert_eq!(asked[2].1, "ApiKey stored-key");

    // A key taken away is one the test cannot sign in with.
    let response = server
        .test_as(
            &admin,
            &json!({ "destinationId": destination, "secrets": { "apiKey": null } }),
        )
        .await?;
    assert_eq!(
        refused(&response)?,
        bad_data("API key is required for Elastic Security.")
    );
    assert_eq!(siem.asked().len(), 3);

    // Nothing the test was given is kept.
    let (stored_config, stored_secrets) = server.stored(destination).await?;
    assert_eq!(stored_config, config);
    assert_eq!(serde_json::from_str::<Value>(&stored_secrets)?, secrets);

    // A destination taken off, or an id that is none, is answered so.
    let response = server
        .test_as(&admin, &json!({ "destinationId": "not-an-id" }))
        .await?;
    assert_eq!(
        refused(&response)?,
        bad_data("A valid destination ID is required.")
    );
    sqlx::query(r#"UPDATE "SecurityEventDestination" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(destination)
        .execute(&server.pool)
        .await?;
    let response = server
        .test_as(&admin, &json!({ "destinationId": destination }))
        .await?;
    assert_eq!(
        refused(&response)?,
        (StatusCode::UNPROCESSABLE_ENTITY, NOT_THEIRS.to_string())
    );
    Ok(())
}

#[tokio::test]
async fn settings_never_saved_are_tested_as_a_save_would_check_them_and_a_refusal_is_said(
) -> TestResult {
    let siem = FakeSiem::answering(200, json!({ "text": "Success", "code": 0 }));
    let server = ou_testkit::or_skip!(Server::new(&siem).await?);
    let user = Uuid::new_v4().to_string();
    let project = server.project.to_string();
    let admin = member_headers(&user, &project, "ProjectAdmin");
    let splunk = |config: Value, secrets: Value| json!({ "provider": "splunk", "config": config, "secrets": secrets });
    let hec = json!({ "hecUrl": "https://splunk.example.com:8088" });
    let secops = |key: &str| {
        json!({
            "provider": "google-secops",
            "config": { "region": "us", "instanceResourceName": "projects/p/locations/us/instances/i" },
            "secrets": { "serviceAccountJson": key },
        })
    };

    let response = server
        .test_as(
            &admin,
            &splunk(hec.clone(), json!({ "hecToken": "0000-token" })),
        )
        .await?;
    assert_eq!(answered(&response)?, (true, TEST_EVENT_SENT.to_string()));
    let asked = siem.asked();
    assert!(
        asked[0].0.starts_with("https://splunk.example.com:8088/"),
        "{}",
        asked[0].0
    );
    assert_eq!(asked[0].1, "Splunk 0000-token");

    // The SIEM's refusal, in its words.
    *siem.answer.lock() = (403, json!({ "text": "Invalid token", "code": 4 }));
    let response = server
        .test_as(
            &admin,
            &splunk(hec.clone(), json!({ "hecToken": "revoked" })),
        )
        .await?;
    assert_eq!(
        answered(&response)?,
        (
            false,
            "Splunk refused the HEC token (HTTP 403, Invalid token). Check that the token is right and enabled.".to_string()
        )
    );

    // Settings a save would refuse are refused before anything is sent.
    for (body, words) in [
        (
            json!({ "provider": "splunks", "config": hec, "secrets": {} }),
            "Provider must be one of the SIEMs OneUptime can send security events to.",
        ),
        (
            splunk(hec.clone(), json!({})),
            "HEC token is required for Splunk.",
        ),
        (
            splunk(
                json!({ "hecUrl": "https://splunk.example.com:8088", "indx": "main" }),
                json!({ "hecToken": "t" }),
            ),
            "Configuration contains an unknown setting \"indx\" for Splunk.",
        ),
        (
            splunk(json!(3), json!({ "hecToken": "t" })),
            "Configuration must be a JSON object.",
        ),
        (
            splunk(
                json!({ "hecUrl": "http://splunk.example.com:8088" }),
                json!({ "hecToken": "t" }),
            ),
            "HEC URL must start with https://: the HEC token travels with every request.",
        ),
        // Held to Google SecOps's rules before anything is sent.
        (
            secops("{\"client_email\":\"a@b.c\"}"),
            "Service account JSON must contain client_email and private_key as strings.",
        ),
    ] {
        let response = server.test_as(&admin, &body).await?;
        assert_eq!(refused(&response)?, bad_data(words), "{body}");
    }
    assert_eq!(siem.asked().len(), 2);

    // Valid Google SecOps settings exchange a service account token and import one GENERIC_EVENT.
    *siem.answer.lock() = (
        200,
        json!({ "access_token": "secops-token", "expires_in": 3600 }),
    );
    let valid_key = service_account_json()?;
    let response = server.test_as(&admin, &secops(&valid_key)).await?;
    assert_eq!(answered(&response)?, (true, TEST_EVENT_SENT.to_string()));
    let asked = siem.asked();
    assert_eq!(asked.len(), 4);
    assert_eq!(asked[2].0, "https://oauth2.googleapis.com/token");
    assert_eq!(
        asked[3].0,
        "https://us-chronicle.googleapis.com/v1alpha/projects/p/locations/us/instances/i/events:import"
    );
    assert_eq!(asked[3].1, "Bearer secops-token");
    assert!(asked[3].2.contains("\"eventType\":\"GENERIC_EVENT\""));
    assert!(asked[3].2.contains(
        "OneUptime connection test: this destination can send security events to Google SecOps."
    ));
    Ok(())
}

#[tokio::test]
async fn a_destination_is_tested_with_its_saved_credential_only_at_the_address_it_was_entered_for(
) -> TestResult {
    let siem = FakeSiem::answering(200, json!({ "text": "Success", "code": 0 }));
    let Some(server) = Server::new(&siem).await? else {
        return Ok(());
    };
    let user_str = Uuid::new_v4().to_string();
    let project_str = server.project.to_string();
    let admin = member_headers(&user_str, &project_str, "SecurityAdmin");
    let dest_id = server
        .destination(
            "splunk",
            json!({ "hecUrl": "https://splunk.corp.example:8088", "index": "sec_prod" }),
            json!({ "hecToken": "super-secret-splunk-token" }),
        )
        .await?;

    // Another index at the same address, in another spelling, keeps the stored token.
    let same_target = server
        .test_as(
            &admin,
            &json!({
                "destinationId": dest_id,
                "config": { "hecUrl": "https://Splunk.corp.example:8088/", "index": "sec_stage" },
                "secrets": {}
            }),
        )
        .await?;
    assert_eq!(same_target.status, StatusCode::OK);
    assert_eq!(siem.asked().len(), 1);
    assert_eq!(siem.asked()[0].1, "Splunk super-secret-splunk-token");

    // Another address asks for the token again, and tests with the one that is entered.
    let elsewhere = |secrets: Value| {
        json!({
            "destinationId": dest_id,
            "config": { "hecUrl": "https://splunk.new.example:8088", "index": "sec_prod" },
            "secrets": secrets
        })
    };
    let refused = server.test_as(&admin, &elsewhere(json!({}))).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    let enter_it_again = "Enter the HEC token again: a saved HEC token is only sent to the address it was entered for.";
    assert!(refused.json()?.to_string().contains(enter_it_again));
    assert_eq!(siem.asked().len(), 1);
    let entered = json!({ "hecToken": "another-token" });
    let tested = server.test_as(&admin, &elsewhere(entered)).await?;
    assert_eq!(tested.status, StatusCode::OK);
    assert_eq!(siem.asked()[1].1, "Splunk another-token");
    Ok(())
}

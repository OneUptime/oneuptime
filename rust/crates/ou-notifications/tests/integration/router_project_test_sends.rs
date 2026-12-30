//! Send Test SMS and Send Test Call on a project's own Twilio configuration, through the router
//! against a real PostgreSQL and a local server in Twilio's place: which number a test goes out
//! from, what the person who sent it is told, what the project's log keeps, and who may send one.
use crate::router_support::{
    counted_fields, failed_projects, get_with_headers, post_json, post_json_with_headers, router,
    OwnLedger, TestAuthFixture, TestResult,
};
use crate::support::{Answer, FakeServer};
use axum::http::StatusCode;
use axum::Router;
use ou_cache::testing::ValkeyAway;
use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::test_send_limit::{
    count_tests_sent_before, MOST_TESTS_AN_HOUR, TESTS_CANNOT_BE_COUNTED,
};
use ou_schema_ir::find_pg_table;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type BoxError = Box<dyn std::error::Error>;

const US: &str = "+14155550100";
const UK: &str = "+447700900123";
const UK_SMS: &str = "+447700900999";
const NOT_AUTHORIZED: &str = "You are not authorized to access this project's data.";

struct Project {
    _database: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    app: Router,
    auth: TestAuthFixture,
    twilio: FakeServer,
}

impl Project {
    /// A project with SMS and calls turned on, whose Twilio is `script`.
    async fn start(script: Vec<Answer>) -> Result<Option<Self>, BoxError> {
        Self::start_counting(script, Arc::new(LocalCacheBackend::new(64))).await
    }

    /// One on a server that counts the tests a person sends in `test_send_counts`.
    async fn start_counting(
        script: Vec<Answer>,
        test_send_counts: Arc<dyn AtomicCacheBackend>,
    ) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let auth = TestAuthFixture::build()?;
        let twilio = FakeServer::start(script).await?;
        let state = NotificationRouterState {
            twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
            twilio_api_base_url_override: Some(twilio.base.clone()),
            test_send_counts,
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(auth.resolver.clone())
        .with_pg_stores(pool.clone(), Arc::clone(&service), None);
        let project = Self {
            _database: database,
            pool,
            service,
            app: router(state),
            auth,
            twilio,
        };
        project.add_project(&project.auth.project_id).await?;
        Ok(Some(project))
    }

    async fn add_project(&self, id: &str) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "enableSmsNotifications", "enableCallNotifications", "version")
               VALUES ($1::uuid, 'Acme', $1, TRUE, TRUE, 1)"#,
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A configuration of `project`, with `fields` beside its account and primary number.
    async fn config_of(&self, project: &str, fields: Value) -> Result<String, BoxError> {
        let mut row = json!({
            "projectId": project, "name": "Twilio", "twilioAccountSID": "AC1",
            "twilioAuthToken": "token", "twilioPrimaryPhoneNumber": US,
        });
        for (column, value) in fields.as_object().into_iter().flatten() {
            row[column] = value.clone();
        }
        let row: PgRow = row.as_object().cloned().unwrap_or_default();
        let table = find_pg_table("ProjectCallSMSConfig").ok_or("no table")?;
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let created = self.service.create(table, row, &root, Vec::new()).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(id.ok_or("no id")?.to_owned())
    }

    async fn config(&self, fields: Value) -> Result<String, BoxError> {
        self.config_of(&self.auth.project_id, fields).await
    }

    async fn test_as(
        &self,
        headers: Vec<(&'static str, String)>,
        channel: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), BoxError> {
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let path = format!("/api/notification/{channel}/test");
        let reply = post_json_with_headers(&self.app, &path, &headers, &body).await?;
        Ok((reply.status, reply.json()?))
    }

    /// What the project's owner is told of a test to `to`.
    async fn test(
        &self,
        channel: &str,
        config: &str,
        to: &str,
    ) -> Result<(StatusCode, Value), BoxError> {
        let body = json!({ "callSMSConfigId": config, "toPhone": to });
        self.test_as(self.auth.owner_headers(), channel, body).await
    }

    /// Each SMS in the project's log: where from and to, its status, and what was said of it.
    async fn sms_log(&self) -> Result<Vec<(String, String, String, Option<String>)>, BoxError> {
        Ok(sqlx::query_as(
            r#"SELECT "fromNumber", "toNumber", "status", "statusMessage" FROM "SmsLog"
               WHERE "projectId" = $1::uuid ORDER BY "createdAt""#,
        )
        .bind(&self.auth.project_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn taken() -> Answer {
    Answer::json(201, &json!({ "sid": "SM1", "status": "queued" }))
}

fn bad_request(message: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "error": message }))
}

/// What `Response.sendErrorResponse` answers.
fn lacking(message: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "message": message }))
}

#[tokio::test]
async fn a_test_sms_goes_out_from_the_number_of_the_recipients_country() -> TestResult {
    let project = ou_testkit::or_skip!(Project::start(vec![taken()]).await?);
    let config = project
        .config(json!({ "twilioSmsPhoneNumbers": format!("{US}, {UK_SMS}") }))
        .await?;
    let answer = project.test("sms", &config, "+44 7911 123456").await?;
    assert_eq!(
        answer,
        (StatusCode::OK, json!({ "fromPhoneNumber": UK_SMS }))
    );
    let sent = project.twilio.request(0)?;
    assert_eq!(sent.path, "/2010-04-01/Accounts/AC1/Messages.json");
    assert_eq!(sent.form_field("From"), UK_SMS);
    assert_eq!(sent.form_field("To"), "+447911123456");
    assert_eq!(
        sent.form_field("Body"),
        "This is a test SMS from OneUptime."
    );
    assert!(sent
        .form_field("StatusCallback")
        .starts_with("https://oneuptime.example.com/notification/sms/status-callback/"));
    assert_eq!(
        project.sms_log().await?,
        [(
            UK_SMS.to_owned(),
            "+447911123456".to_owned(),
            "Sending".to_owned(),
            Some("Message ID: SM1".to_owned())
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_test_call_says_so_from_the_number_calls_come_from() -> TestResult {
    let project = ou_testkit::or_skip!(Project::start(vec![taken()]).await?);
    let config = project
        .config(json!({ "twilioSecondaryPhoneNumbers": UK, "twilioSmsPhoneNumbers": UK_SMS }))
        .await?;
    let answer = project.test("call", &config, "+447911123456").await?;
    // Never a number that is listed for SMS.
    assert_eq!(answer, (StatusCode::OK, json!({ "fromPhoneNumber": UK })));
    let placed = project.twilio.request(0)?;
    assert_eq!(placed.path, "/2010-04-01/Accounts/AC1/Calls.json");
    assert_eq!(placed.form_field("From"), UK);
    assert!(placed
        .form_field("Twiml")
        .contains("This is a test call from One Uptime."));
    let log: (String, String) = sqlx::query_as(
        r#"SELECT "fromNumber", "status" FROM "CallLog" WHERE "projectId" = $1::uuid"#,
    )
    .bind(&project.auth.project_id)
    .fetch_one(&project.pool)
    .await?;
    assert_eq!(log, (UK.to_owned(), "Calling".to_owned()));
    Ok(())
}

/// A test starts the workflows that wait for a new log once, when its log says whether Twilio
/// took it (#17122).
#[tokio::test]
async fn a_test_starts_the_workflows_of_its_log_once_it_says_how_it_ended() -> TestResult {
    let refusal =
        json!({ "code": 21408, "message": "Not enabled for this region.", "status": 400 });
    let script = vec![taken(), Answer::json(400, &refusal), taken()];
    let project = ou_testkit::or_skip!(Project::start(script).await?);
    let config = project.config(json!({})).await?;
    let told = ToldWorkflows::install(&project.pool);
    for channel in ["sms", "sms", "call"] {
        project.test(channel, &config, US).await?;
    }
    let statuses = |log| {
        let rows = told.rows_created(log).into_iter();
        rows.map(|row| row["status"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(statuses("SmsLog"), ["Sending", "Error"]);
    assert_eq!(statuses("CallLog"), ["Calling"]);
    Ok(())
}

/// Twilio's refusal is told in its words, and an outage is not told as the configuration's.
#[tokio::test]
async fn a_test_twilio_does_not_take_is_never_said_to_be_sent() -> TestResult {
    let refusal = json!({ "code": 21408, "message": "Permission to send an SMS has not been enabled for this region.", "status": 400 });
    let script = vec![Answer::json(400, &refusal), Answer::new(503, "down")];
    let project = ou_testkit::or_skip!(Project::start(script).await?);
    let config = project.config(json!({})).await?;
    assert_eq!(
        project.test("sms", &config, US).await?,
        bad_request("Twilio could not send this SMS: Permission to send an SMS has not been enabled for this region (Twilio error 21408).")
    );
    assert_eq!(
        project.test("sms", &config, US).await?,
        bad_request("Failed to send test SMS. Please check the Twilio logs for more details.")
    );
    let log = project.sms_log().await?;
    let statuses: Vec<&str> = log
        .iter()
        .map(|(_, _, status, _)| status.as_str())
        .collect();
    assert_eq!(statuses, ["Error", "Error"]);
    assert_eq!(
        log.first().and_then(|(_, _, _, why)| why.as_deref()),
        Some("Permission to send an SMS has not been enabled for this region.")
    );
    Ok(())
}

/// A configuration that cannot send one, and a project that has them turned off, say why.
#[tokio::test]
async fn a_test_that_cannot_go_out_says_why() -> TestResult {
    let project = ou_testkit::or_skip!(Project::start(vec![taken()]).await?);
    let calls_only = project.config(json!({ "usedFor": "Calls only" })).await?;
    let sms_only = project
        .config(json!({ "usedFor": "SMS only", "twilioPrimaryPhoneNumber": null, "twilioSmsPhoneNumbers": UK_SMS }))
        .await?;
    let no_account = project.config(json!({ "twilioAccountSID": null })).await?;
    for (channel, config, message) in [
        (
            "sms",
            &calls_only,
            "This Twilio config is used for calls only, so it sends no SMS.",
        ),
        (
            "call",
            &sms_only,
            "This Twilio config is used for SMS only, so it makes no calls.",
        ),
        ("sms", &no_account, "twilioAccountSID is required"),
    ] {
        let answer = project.test(channel, config, US).await?;
        assert_eq!(answer, lacking(message), "{channel}");
    }
    assert_eq!(
        project.test("sms", &sms_only, "call me").await?,
        bad_request("Phone is not in valid format: call me")
    );
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = FALSE"#)
        .execute(&project.pool)
        .await?;
    assert_eq!(
        project.test("sms", &sms_only, UK).await?,
        bad_request("SMS not sent: SMS is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.")
    );
    assert_eq!(project.twilio.hits(), 0);
    assert_eq!(project.sms_log().await?, Vec::new());
    Ok(())
}

/// A test is sent by someone who could add the configuration, and through one of their project's.
#[tokio::test]
async fn a_test_is_sent_by_who_could_add_the_configuration() -> TestResult {
    let project = ou_testkit::or_skip!(Project::start(vec![taken()]).await?);
    let config = project.config(json!({})).await?;
    let elsewhere = Uuid::new_v4().to_string();
    project.add_project(&elsewhere).await?;
    let theirs = project.config_of(&elsewhere, json!({})).await?;
    let refused = |message: &str| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": message }),
        )
    };
    for id in [theirs, Uuid::new_v4().to_string(), "not an id".to_owned()] {
        assert_eq!(
            project.test("sms", &id, US).await?,
            refused(NOT_AUTHORIZED),
            "{id}"
        );
    }
    let body = || json!({ "callSMSConfigId": config, "toPhone": US });
    let viewer = vec![
        (
            "authorization",
            format!("Bearer {}", project.auth.viewer_token),
        ),
        ("tenantid", project.auth.project_id.clone()),
    ];
    assert_eq!(
        project.test_as(viewer, "call", body()).await?,
        refused("You do not have permission to send test notifications in this project.")
    );
    let nobody = project.test_as(Vec::new(), "sms", body()).await?;
    assert_eq!(nobody.0, StatusCode::UNAUTHORIZED);
    assert_eq!(project.twilio.hits(), 0);
    Ok(())
}

/// One person may send only so many tests in an hour, SMS and calls together (#14381). One that
/// goes nowhere is none of them. The next one is refused before the project's log or Twilio hears
/// of it, while somebody else's still goes out.
#[tokio::test]
async fn one_person_sends_only_so_many_tests_in_an_hour() -> TestResult {
    let counts = Arc::new(LocalCacheBackend::new(64));
    let started = Project::start_counting(vec![taken()], counts.clone()).await?;
    let project = ou_testkit::or_skip!(started);
    let config = project.config(json!({})).await?;
    let owner = &project.auth.owner_user_id;
    count_tests_sent_before(counts.as_ref(), owner, MOST_TESTS_AN_HOUR - 1).await?;

    for (sms_is_on, status) in [(false, StatusCode::BAD_REQUEST), (true, StatusCode::OK)] {
        sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = $1"#)
            .bind(sms_is_on)
            .execute(&project.pool)
            .await?;
        let answer = project.test("sms", &config, US).await?;
        assert_eq!(answer.0, status, "{}", answer.1);
    }
    for channel in ["sms", "call"] {
        let (status, refused) = project.test(channel, &config, US).await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
        let why = refused["error"].as_str().unwrap_or_default();
        assert!(why.starts_with("One person may send up to 20 tests an hour: test pages, fire drills, test SMS messages and test calls. Try again in "), "{why}");
    }
    assert_eq!(
        (project.twilio.hits(), project.sms_log().await?.len()),
        (1, 1)
    );

    let body = json!({ "callSMSConfigId": config, "toPhone": US });
    let admin = project.auth.master_admin_headers();
    assert_eq!(project.test_as(admin, "sms", body).await?.0, StatusCode::OK);
    Ok(())
}

/// A test that nobody can count does not go out: it is no alert, and may ring any phone.
#[tokio::test]
async fn a_test_that_cannot_be_counted_does_not_go_out() -> TestResult {
    let started = Project::start_counting(vec![taken()], Arc::new(ValkeyAway)).await?;
    let project = ou_testkit::or_skip!(started);
    let config = project.config(json!({})).await?;
    assert_eq!(
        project.test("sms", &config, US).await?,
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "error": TESTS_CANNOT_BE_COUNTED })
        )
    );
    assert_eq!(
        (project.twilio.hits(), project.sms_log().await?.len()),
        (0, 0)
    );
    Ok(())
}

/// A project's test SMS is counted for OneUptime Health > Delivery as Node's `SmsService`
/// counted it (#14868): on the project's own account, sent, failed with Twilio's code, or not
/// sent while the project has SMS off. Twilio is told to report how it ended at an address
/// that says it went out on the project's own account (`withProviderConfig`).
#[tokio::test]
async fn a_test_is_counted_on_the_project_s_own_account() -> TestResult {
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let refusal = json!({ "code": 21408, "message": "Permission to send an SMS has not been enabled for this region.", "status": 400 });
    let script = vec![taken(), Answer::json(400, &refusal)];
    let project = ou_testkit::or_skip!(Project::start(script).await?);
    let config = project.config(json!({})).await?;
    assert_eq!(project.test("sms", &config, US).await?.0, StatusCode::OK);
    let refused = project.test("sms", &config, US).await?;
    assert_eq!(refused.0, StatusCode::BAD_REQUEST);
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = FALSE"#)
        .execute(&project.pool)
        .await?;
    let off = project.test("sms", &config, US).await?;
    assert_eq!(off.0, StatusCode::BAD_REQUEST);
    // Before Twilio's retry settings, which stay last.
    let callback = project.twilio.request(0)?.form_field("StatusCallback");
    let (address, retries) = callback.split_once('#').ok_or("no retry settings")?;
    assert!(address.ends_with("?providerConfig=project"), "{callback}");
    assert_eq!(retries, "rc=3&rp=ct,5xx");
    assert_eq!(project.twilio.hits(), 2);

    let read = ledger.counted(3).await?;
    assert_eq!(
        counted_fields(&read),
        vec![
            ("sms|project|0|failed|twilio:21408".to_string(), 1),
            ("sms|project|0|not_sent|".to_string(), 1),
            ("sms|project|0|sent|".to_string(), 1),
        ]
    );
    let failed = failed_projects(&read, DeliveryChannel::Sms, DeliveryConfig::Project);
    assert_eq!(failed, 1);
    Ok(())
}

/// Authorized project admins and master admins can retrieve the finished AWS / Azure SMS delivery
/// report callback URL with its secret, viewers/outsiders are refused, and callbacks POSTed to the
/// returned path succeed with 200 OK instead of 403 (#21683).
#[tokio::test]
async fn delivery_callback_url_routes_enforce_auth_and_match_aws_and_azure_callbacks() -> TestResult
{
    let project = ou_testkit::or_skip!(Project::start(Vec::new()).await?);
    let aws_id = project
        .config(json!({
            "name": "AWS SMS",
            "providerType": "AWS End User Messaging",
            "usedFor": "SMS only",
            "providerConfig": { "region": "us-east-1", "originationIdentity": US },
            "providerSecrets": r#"{"secretAccessKey":"aws-sec","webhookVerifyToken":"aws-verify-tok-1"}"#,
        }))
        .await?;
    let sns_id = project
        .config(json!({
            "name": "SNS SMS",
            "providerType": "Amazon SNS",
            "usedFor": "SMS only",
            "providerConfig": { "region": "us-east-1" },
            "providerSecrets": r#"{"secretAccessKey":"sns-sec","webhookVerifyToken":"sns-verify-tok-2"}"#,
        }))
        .await?;
    let azure_id = project
        .config(json!({
            "name": "Azure SMS",
            "providerType": "Azure Communication Services",
            "usedFor": "SMS only",
            "providerConfig": { "endpoint": "https://acme.communication.azure.com", "fromNumber": US },
            "providerSecrets": r#"{"accessKey":"az-key","webhookSecret":"az-webhook-sec-3"}"#,
        }))
        .await?;

    let owner_headers = [
        (
            "authorization",
            format!("Bearer {}", project.auth.owner_token),
        ),
        ("tenantid", project.auth.project_id.clone()),
    ];
    let owner_refs: Vec<(&str, &str)> = owner_headers
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();
    let viewer_headers = [
        (
            "authorization",
            format!("Bearer {}", project.auth.viewer_token),
        ),
        ("tenantid", project.auth.project_id.clone()),
    ];
    let viewer_refs: Vec<(&str, &str)> = viewer_headers
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();

    // Viewer cannot read a project's delivery report callback secret.
    let denied = post_json_with_headers(
        &project.app,
        "/api/notification/call-sms-config/delivery-callback-url",
        &viewer_refs,
        &json!({ "callSMSConfigId": azure_id }),
    )
    .await?;
    assert_eq!(denied.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Project owner retrieves the finished AWS, SNS, and Azure callback URLs.
    for (config_id, expected_path, expected_secret) in [
        (
            &aws_id,
            "/sms/aws-status-callback/aws-verify-tok-1",
            "aws-verify-tok-1",
        ),
        (
            &sns_id,
            "/sms/aws-status-callback/sns-verify-tok-2",
            "sns-verify-tok-2",
        ),
        (
            &azure_id,
            "/sms/azure-acs-events/az-webhook-sec-3",
            "az-webhook-sec-3",
        ),
    ] {
        let reply = post_json_with_headers(
            &project.app,
            "/api/notification/call-sms-config/delivery-callback-url",
            &owner_refs,
            &json!({ "callSMSConfigId": config_id }),
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let data = reply.json()?;
        assert_eq!(data["hasSecret"], true);
        assert_eq!(data["secret"], expected_secret);
        assert_eq!(data["callbackPath"], expected_path);
        assert_eq!(
            data["callbackUrl"],
            format!("https://oneuptime.example.com/notification{expected_path}")
        );
    }

    // Callbacks posted to the exact returned paths succeed (200 OK instead of 403).
    let aws_cb = post_json(
        &project.app,
        "/api/notification/sms/aws-status-callback/aws-verify-tok-1",
        &json!({ "eventType": "TEXT_DELIVERED", "originationMessageId": "mid-aws-1" }),
    )
    .await?;
    assert_eq!(aws_cb.status, StatusCode::OK, "{}", aws_cb.text());

    let sns_cb = post_json(
        &project.app,
        "/api/notification/sms/aws-status-callback/sns-verify-tok-2",
        &json!({ "status": "SUCCESS", "messageId": "mid-sns-2" }),
    )
    .await?;
    assert_eq!(sns_cb.status, StatusCode::OK, "{}", sns_cb.text());

    let az_cb = post_json(
        &project.app,
        "/api/notification/sms/azure-acs-events/az-webhook-sec-3",
        &json!([{
            "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
            "data": { "validationCode": "val-code-123" }
        }]),
    )
    .await?;
    assert_eq!(az_cb.status, StatusCode::OK, "{}", az_cb.text());
    assert_eq!(az_cb.json()?["validationResponse"], "val-code-123");

    // The old wrongly documented /sms/azure-acs-events/<id>/<token> path stays 404.
    let az_bad = post_json(
        &project.app,
        "/api/notification/sms/azure-acs-events/extra-id/az-webhook-sec-3",
        &json!([]),
    )
    .await?;
    assert_eq!(az_bad.status, StatusCode::NOT_FOUND);

    // Master-admin route for server-level provider callback URL rejects non-master-admins
    // and returns the saved server secret to a master admin.
    let zero_id = Uuid::nil();
    let table = find_pg_table("GlobalConfig").ok_or("no GlobalConfig")?;
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let mut row: PgRow = json!({
        "_id": zero_id,
        "smsProvider": "Azure Communication Services",
        "smsProviderConfig": { "Azure Communication Services": {
            "endpoint": "https://global.communication.azure.com",
            "fromNumber": US,
        } },
        "smsProviderSecrets": serde_json::to_string(&json!({
            "Azure Communication Services": {
                "accessKey": "global-az-key",
                "webhookSecret": "global-az-sec-99",
            }
        }))?,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let _ = project
        .service
        .update_one_by_id(table, zero_id, row.clone(), None, &root)
        .await;
    let exists: bool =
        sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "GlobalConfig" WHERE "_id" = $1)"#)
            .bind(zero_id)
            .fetch_one(&project.pool)
            .await?;
    if !exists {
        row.insert("version".to_owned(), json!(1));
        project
            .service
            .create(table, row, &root, Vec::new())
            .await?;
    }

    let non_master = get_with_headers(
        &project.app,
        "/api/notification/server-provider/delivery-callback-url?provider=Azure%20Communication%20Services",
        &[("authorization", &format!("Bearer {}", project.auth.owner_token))],
    )
    .await?;
    assert_eq!(non_master.status, StatusCode::UNPROCESSABLE_ENTITY);

    let master = get_with_headers(
        &project.app,
        "/api/notification/server-provider/delivery-callback-url?provider=Azure%20Communication%20Services",
        &[(
            "authorization",
            &format!("Bearer {}", project.auth.master_admin_token),
        )],
    )
    .await?;
    assert_eq!(master.status, StatusCode::OK, "{}", master.text());
    let master_data = master.json()?;
    assert_eq!(master_data["hasSecret"], true);
    assert_eq!(master_data["secret"], "global-az-sec-99");
    assert_eq!(
        master_data["callbackPath"],
        "/sms/azure-acs-events/global-az-sec-99"
    );
    Ok(())
}

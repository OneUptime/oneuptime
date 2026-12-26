//! `/phone-number/*` against PostgreSQL: a project's numbers are looked up, bought, assigned and
//! released with the account of its own configuration, and refused in Node's order with Node's
//! sentences (`Notification/API/PhoneNumber.ts`).

use std::error::Error;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use ou_base_api::McpDelegationClaims;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, AuditEvent, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    RecordingAuditEmitter, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::ModelHookDeps;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::TwilioClient;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::router_support::{
    assert_unexplained, delete_with_headers, post_json, post_json_with_headers, router, Captured,
    FakeProvider, Reply, TestAuthFixture, TestResult,
};

const PUBLIC_BASE: &str = "https://oneuptime.example.com";
const VOICE_URL: &str = "https://oneuptime.example.com/notification/incoming-call/voice";
const ENDED_URL: &str = "https://oneuptime.example.com/notification/incoming-call/ended";
/// Twilio's paths of the project's own account.
const OWN_NUMBERS: &str = "/2010-04-01/Accounts/ACproject/IncomingPhoneNumbers";
const NOT_OF_PROJECT: &str = "Project Call/SMS Config not found for this project";
const ALREADY_ATTACHED: &str = "This phone number is already attached to an incoming call policy. Release it before attaching it again.";

/// Twilio, as far as numbers go: a number `+1415555xxxx` has the id `PNxxxx`.
fn twilio(request: &Captured) -> (StatusCode, String) {
    let answer = |status: StatusCode, body: &Value| (status, body.to_string());
    let named = |sid: &str, phone_number: &str| json!({ "sid": sid, "phone_number": phone_number });
    if request
        .path
        .ends_with("/AvailablePhoneNumbers/US/Local.json")
    {
        let numbers = json!([
            {
                "phone_number": "+14155550101",
                "friendly_name": "(415) 555-0101",
                "locality": "San Francisco",
                "region": "CA",
            },
            { "phone_number": "+14155550102", "friendly_name": "(415) 555-0102" },
        ]);
        return answer(
            StatusCode::OK,
            &json!({ "available_phone_numbers": numbers }),
        );
    }
    match (request.method.as_str(), request.form_value("PhoneNumber")) {
        ("GET", _) => {
            let numbers = json!([
                {
                    "sid": "PN0101",
                    "phone_number": "+14155550101",
                    "friendly_name": "Support",
                    "voice_url": "https://elsewhere.example/voice",
                },
                { "sid": "PN0102", "phone_number": "+14155550102", "friendly_name": "Sales" },
            ]);
            answer(
                StatusCode::OK,
                &json!({ "incoming_phone_numbers": numbers }),
            )
        }
        ("DELETE", _) => (StatusCode::NO_CONTENT, String::new()),
        (_, Some(bought)) => {
            let digits = bought.trim_start_matches("+1415555");
            answer(StatusCode::CREATED, &named(&format!("PN{digits}"), &bought))
        }
        _ => {
            let sid = request.path.rsplit('/').next().unwrap_or_default();
            let sid = sid.trim_end_matches(".json");
            let digits = sid.trim_start_matches("PN");
            answer(StatusCode::OK, &named(sid, &format!("+1415555{digits}")))
        }
    }
}

/// A server with one project, its people, its Twilio account and its policies, and with a Twilio
/// account of its own that no project's number is in.
struct Server {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    audit: Arc<RecordingAuditEmitter>,
    auth: TestAuthFixture,
    project: Uuid,
    /// The project's own Twilio account, and the configuration that names it.
    account: Uuid,
    twilio: FakeProvider,
    servers_twilio: FakeProvider,
}

impl Server {
    /// `None` where the tests have no database.
    async fn new() -> Result<Option<Self>, Box<dyn Error>> {
        Self::with_twilio(FakeProvider::answering(twilio).await?).await
    }

    async fn with_twilio(twilio: FakeProvider) -> Result<Option<Self>, Box<dyn Error>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        // The hooks a server runs: those of the numbers keep a policy's own columns in step.
        let mut hooks = PgHookRegistry::new();
        ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
        ou_notifications::model_hooks::register_model_hooks(&mut hooks)?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                audit_emitter: Some(Arc::clone(&audit) as _),
                ..PgServiceConfig::default()
            },
        ));
        let auth = TestAuthFixture::build()?;
        let project = Uuid::try_parse(&auth.project_id)?;
        let mut server = Self {
            _db: db,
            pool,
            service,
            audit,
            auth,
            project,
            account: Uuid::nil(),
            twilio,
            servers_twilio: FakeProvider::start(StatusCode::OK, "{}").await?,
        };
        let other_project = server.other_project()?;
        for (id, name) in [(project, "calls"), (other_project, "others")] {
            sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $2, 1)"#)
                .bind(id)
                .bind(name)
                .execute(&server.pool)
                .await?;
        }
        for id in [&server.auth.owner_user_id, &server.auth.viewer_user_id] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "slug", "version") VALUES ($1, $2, $2, 1)"#,
            )
            .bind(Uuid::try_parse(id)?)
            .bind(format!("{id}@example.com"))
            .execute(&server.pool)
            .await?;
        }
        server.account = server.twilio_account(project, "ACproject").await?;
        Ok(Some(server))
    }

    fn other_project(&self) -> Result<Uuid, uuid::Error> {
        Uuid::try_parse(&self.auth.other_project_id)
    }

    fn state(&self) -> NotificationRouterState {
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_api_base_url_override: Some(self.twilio.base_url.clone()),
            twilio_client: Some(Arc::new(TwilioClient::new(
                "ACserver",
                "servers-token",
                "+15550001111",
                Some(self.servers_twilio.base_url.clone()),
            ))),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&self.auth.resolver) as _)
        .with_pg_stores(self.pool.clone(), Arc::clone(&self.service), None)
    }

    fn app(&self) -> Router {
        router(self.state())
    }

    async fn post(&self, route: &str, body: &Value) -> Result<Reply, Box<dyn Error>> {
        self.post_as(&self.auth.owner_token, route, body).await
    }

    async fn post_as(
        &self,
        token: &str,
        route: &str,
        body: &Value,
    ) -> Result<Reply, Box<dyn Error>> {
        let bearer = format!("Bearer {token}");
        let headers = [
            ("authorization", bearer.as_str()),
            ("tenantid", self.auth.project_id.as_str()),
        ];
        let route = format!("/phone-number/{route}");
        post_json_with_headers(&self.app(), &route, &headers, body).await
    }

    async fn release(&self, of: &str) -> Result<Reply, Box<dyn Error>> {
        let headers = self.auth.owner_headers();
        let headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        delete_with_headers(
            &self.app(),
            &format!("/phone-number/release/{of}"),
            &headers,
        )
        .await
    }

    async fn create(&self, table: &str, row: Value) -> Result<Uuid, Box<dyn Error>> {
        let created = self
            .service
            .create(
                find_table(table).ok_or("no such table")?,
                row.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::try_parse(id.ok_or("no id")?)?)
    }

    async fn twilio_account(&self, project: Uuid, sid: &str) -> Result<Uuid, Box<dyn Error>> {
        let row = json!({
            "projectId": project,
            "name": sid,
            "twilioAccountSID": sid,
            "twilioAuthToken": "projects-token",
            "twilioPrimaryPhoneNumber": "+14155550100",
        });
        self.create("ProjectCallSMSConfig", row).await
    }

    async fn policy(&self, name: &str) -> Result<Uuid, Box<dyn Error>> {
        let row = json!({
            "projectId": self.project,
            "name": name,
            "projectCallSMSConfigId": self.account,
        });
        self.create("IncomingCallPolicy", row).await
    }

    /// Attaches `+1415555<digits>` to a policy of the project.
    async fn number(&self, policy: Uuid, digits: &str) -> Result<Uuid, Box<dyn Error>> {
        let row = json!({
            "projectId": self.project,
            "incomingCallPolicyId": policy,
            "projectCallSMSConfigId": self.account,
            "phoneNumber": format!("+1415555{digits}"),
            "callProviderPhoneNumberId": format!("PN{digits}"),
        });
        self.create("IncomingCallPolicyPhoneNumber", row).await
    }

    /// A number in the policy's own columns alone, as an older release kept it.
    async fn older_number(&self, policy: Uuid, digits: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "IncomingCallPolicy" SET "routingPhoneNumber" = $2,
               "callProviderPhoneNumberId" = $3, "phoneNumberCountryCode" = 'US',
               "phoneNumberAreaCode" = '415', "phoneNumberPurchasedAt" = '2024-05-06T07:08:09Z'
               WHERE "_id" = $1"#,
        )
        .bind(policy)
        .bind(format!("+1415555{digits}"))
        .bind(format!("PN{digits}"))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Writes `change` to a policy.
    async fn change(&self, policy: Uuid, change: &Value) -> Result<(), DbError> {
        let policies = find_table("IncomingCallPolicy")
            .ok_or_else(|| DbError::NotFound("no such table".to_owned()))?;
        let change = change.as_object().cloned().unwrap_or_default();
        let root = InteractionProps::root();
        self.service
            .update_one_by_id(policies, policy, change, None, &root)
            .await?;
        Ok(())
    }

    /// The account a policy has.
    async fn account_of(&self, policy: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "projectCallSMSConfigId" FROM "IncomingCallPolicy" WHERE "_id" = $1"#,
        )
        .bind(policy)
        .fetch_one(&self.pool)
        .await
    }

    /// The numbers of a policy, the oldest first, and the one its own columns hold.
    async fn numbers(&self, policy: Uuid) -> Result<(Vec<String>, Option<String>), sqlx::Error> {
        let attached = sqlx::query_scalar(
            r#"SELECT "phoneNumber" FROM "IncomingCallPolicyPhoneNumber"
               WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
        )
        .bind(policy)
        .fetch_all(&self.pool)
        .await?;
        let first = sqlx::query_scalar(
            r#"SELECT "routingPhoneNumber" FROM "IncomingCallPolicy" WHERE "_id" = $1"#,
        )
        .bind(policy)
        .fetch_one(&self.pool)
        .await?;
        Ok((attached, first))
    }

    /// The changes Twilio was asked for, as `METHOD path`.
    fn changes(&self) -> Vec<String> {
        self.twilio
            .requests()
            .iter()
            .filter(|request| request.method != "GET")
            .map(|request| format!("{} {}", request.method, request.path))
            .collect()
    }

    /// Every request went to the project's own account, with its own credentials.
    fn assert_only_the_projects_account_was_used(&self) {
        for request in self.twilio.requests() {
            assert!(
                request.path.starts_with("/2010-04-01/Accounts/ACproject/"),
                "{}",
                request.path
            );
            // `ACproject:projects-token`, as HTTP Basic credentials.
            assert_eq!(
                request.header("authorization"),
                Some("Basic QUNwcm9qZWN0OnByb2plY3RzLXRva2Vu")
            );
        }
        assert!(
            self.servers_twilio.requests().is_empty(),
            "the server's own Twilio account was asked"
        );
    }
}

fn numbers_of(digits: &[&str]) -> Vec<String> {
    digits
        .iter()
        .map(|digits| format!("+1415555{digits}"))
        .collect()
}

fn assert_refused(reply: &Reply, sentence: &str) -> TestResult {
    assert_eq!(reply.error()?, sentence);
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{sentence}");
    Ok(())
}

#[tokio::test]
async fn numbers_are_looked_up_with_the_projects_own_account() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    // Someone who may read the project may look numbers up.
    let viewer = &server.auth.viewer_token;
    let search = json!({
        "projectCallSMSConfigId": server.account,
        "countryCode": "US",
        "areaCode": "415",
        "contains": "555",
    });
    let found = server.post_as(viewer, "search", &search).await?;
    assert_eq!(found.status, StatusCode::OK, "{}", found.text());
    assert_eq!(
        found.json()?,
        json!({ "availableNumbers": [
            {
                "phoneNumber": "+14155550101",
                "friendlyName": "(415) 555-0101",
                "country": "US",
                "locality": "San Francisco",
                "region": "CA",
            },
            {
                "phoneNumber": "+14155550102",
                "friendlyName": "(415) 555-0102",
                "country": "US",
            },
        ] })
    );
    assert_eq!(
        server.twilio.single_request()?.query.as_deref(),
        Some("VoiceEnabled=true&AreaCode=415&Contains=555&PageSize=10")
    );

    let named = json!({ "projectCallSMSConfigId": server.account });
    let owned = server.post_as(viewer, "list-owned", &named).await?;
    assert_eq!(owned.status, StatusCode::OK, "{}", owned.text());
    assert_eq!(
        owned.json()?,
        json!({ "ownedNumbers": [
            {
                "phoneNumberId": "PN0101",
                "phoneNumber": "+14155550101",
                "friendlyName": "Support",
                "voiceUrl": "https://elsewhere.example/voice",
            },
            {
                "phoneNumberId": "PN0102",
                "phoneNumber": "+14155550102",
                "friendlyName": "Sales",
            },
        ] })
    );
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

#[tokio::test]
async fn a_look_up_is_refused_in_nodes_order() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let of_others = server
        .twilio_account(server.other_project()?, "ACothers")
        .await?;
    let row = json!({
        "projectId": server.project,
        "name": "No account",
        "twilioPrimaryPhoneNumber": "+14155550199",
    });
    let without_credentials = server.create("ProjectCallSMSConfig", row).await?;
    let row = json!({
        "projectId": server.project,
        "name": "Text messages",
        "providerType": "AmazonSns",
    });
    let without_calls = server.create("ProjectCallSMSConfig", row).await?;

    let none_named = "projectCallSMSConfigId is required. Please configure a project-level Twilio configuration.";
    for route in ["search", "list-owned"] {
        // Without the country, whose turn comes after the configuration's.
        assert_refused(&server.post(route, &json!({})).await?, none_named)?;
        for not_of_project in [json!(of_others), json!(Uuid::new_v4()), json!("none")] {
            let named = json!({ "projectCallSMSConfigId": not_of_project });
            assert_refused(&server.post(route, &named).await?, NOT_OF_PROJECT)?;
        }
        let named = |id: Uuid| json!({ "projectCallSMSConfigId": id, "countryCode": "US" });
        assert_refused(
            &server.post(route, &named(without_credentials)).await?,
            "Project Call and SMS Config twilio account SID is not set",
        )?;
        assert_refused(
            &server.post(route, &named(without_calls)).await?,
            "Project Call/SMS Config not found",
        )?;
    }
    let named = json!({ "projectCallSMSConfigId": server.account });
    assert_refused(
        &server.post("search", &named).await?,
        "countryCode is required",
    )?;
    assert!(server.twilio.requests().is_empty());

    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(server.project)
        .execute(&server.pool)
        .await?;
    let refused = server.post("list-owned", &named).await?;
    assert_refused(&refused, "Project not found")?;
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

#[tokio::test]
async fn a_bought_number_is_attached_for_whoever_bought_it() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let policy = server.policy("Support").await?;
    let bought = server
        .post(
            "purchase",
            &json!({
                "incomingCallPolicyId": policy,
                "phoneNumber": "+14155550123",
                // None of these is the caller's to say.
                "voiceUrl": "https://attacker.example/voice",
                "countryCode": "GB",
                "areaCode": "20",
                "projectCallSMSConfigId": Uuid::new_v4(),
            }),
        )
        .await?;
    assert_eq!(bought.status, StatusCode::OK, "{}", bought.text());
    let row = sqlx::query(
        r#"SELECT "_id", "projectCallSMSConfigId", "phoneNumber", "callProviderPhoneNumberId",
                  "countryCode", "areaCode", "createdByActorType", "createdByActorId",
                  "phoneNumberPurchasedAt" > NOW() - INTERVAL '5 minutes' AS "isRecent"
           FROM "IncomingCallPolicyPhoneNumber" WHERE "incomingCallPolicyId" = $1"#,
    )
    .bind(policy)
    .fetch_one(&server.pool)
    .await?;
    let id: Uuid = row.try_get("_id")?;
    assert_eq!(
        bought.json()?,
        json!({
            "success": true,
            "phoneNumberId": "PN0123",
            "phoneNumber": "+14155550123",
            "incomingCallPolicyPhoneNumberId": id,
        })
    );
    let kept = |column: &str| row.try_get::<String, _>(column);
    assert_eq!(kept("phoneNumber")?, "+14155550123");
    assert_eq!(kept("callProviderPhoneNumberId")?, "PN0123");
    assert_eq!(kept("countryCode")?, "US");
    assert_eq!(kept("areaCode")?, "415");
    assert!(row.try_get::<bool, _>("isRecent")?);
    let account: Uuid = row.try_get("projectCallSMSConfigId")?;
    assert_eq!(account, server.account);
    // OneUptime writes the row, and says that a person had it made. Who, the audit log says: only
    // a key, a workflow or an assistant's connection has an ID here.
    let owner = server.auth.owner_user_id.clone();
    assert_eq!(kept("createdByActorType")?, "User");
    assert_eq!(row.try_get::<Option<Uuid>, _>("createdByActorId")?, None);
    let written: Vec<AuditEvent> = server
        .audit
        .events()
        .into_iter()
        .filter(|event| event.table_name == "IncomingCallPolicyPhoneNumber")
        .collect();
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].user_id, Some(owner));
    assert_eq!(
        server.numbers(policy).await?,
        (numbers_of(&["0123"]), Some("+14155550123".to_owned()))
    );

    let request = server.twilio.single_request()?;
    assert_eq!(request.path, format!("{OWN_NUMBERS}.json"));
    assert_eq!(request.form_value("VoiceUrl").as_deref(), Some(VOICE_URL));
    assert_eq!(
        request.form_value("StatusCallback").as_deref(),
        Some(ENDED_URL)
    );
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

#[tokio::test]
async fn an_assigned_number_is_told_where_its_calls_go() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let policy = server.policy("Support").await?;
    let body = json!({
        "incomingCallPolicyId": policy,
        "phoneNumberId": "PN0123",
        // Twilio says which number the id is of.
        "phoneNumber": "+14155550199",
    });
    let assigned = server.post("assign-existing", &body).await?;
    assert_eq!(assigned.status, StatusCode::OK, "{}", assigned.text());
    let answer = assigned.json()?;
    assert_eq!(answer["phoneNumberId"], "PN0123");
    assert_eq!(answer["phoneNumber"], "+14155550123");
    let request = server.twilio.single_request()?;
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, format!("{OWN_NUMBERS}/PN0123.json"));
    assert_eq!(request.form_value("VoiceUrl").as_deref(), Some(VOICE_URL));
    assert_eq!(
        request.form_value("StatusCallback").as_deref(),
        Some(ENDED_URL)
    );
    assert_eq!(request.form_value("VoiceMethod").as_deref(), Some("POST"));
    assert_eq!(
        server.numbers(policy).await?,
        (numbers_of(&["0123"]), Some("+14155550123".to_owned()))
    );
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

#[tokio::test]
async fn a_change_is_refused_in_nodes_order() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let policy = server.policy("Support").await?;
    let row = json!({ "projectId": server.project, "name": "Without an account" });
    let without_account = server.create("IncomingCallPolicy", row).await?;
    let row = json!({ "projectId": server.other_project()?, "name": "Of others" });
    let of_others = server.create("IncomingCallPolicy", row).await?;
    let no_account =
        "This policy does not have a project Twilio configuration. Please configure one first.";
    let refusals = [
        (
            json!({ "incomingCallPolicyId": "none" }),
            "incomingCallPolicyId is not valid",
        ),
        (
            json!({ "phoneNumberId": "PN0123" }),
            "phoneNumber is required",
        ),
        (
            json!({ "phoneNumberId": "PN0123", "phoneNumber": "+14155550123" }),
            "incomingCallPolicyId is required",
        ),
        (
            json!({ "phoneNumberId": "PN0123", "phoneNumber": "+14155550123", "incomingCallPolicyId": Uuid::new_v4() }),
            "Incoming Call Policy not found",
        ),
        (
            json!({ "phoneNumberId": "PN0123", "phoneNumber": "+14155550123", "incomingCallPolicyId": of_others }),
            "Incoming Call Policy does not belong to this project",
        ),
        (
            json!({ "phoneNumberId": "PN0123", "phoneNumber": "+14155550123", "incomingCallPolicyId": without_account }),
            no_account,
        ),
    ];
    for route in ["purchase", "assign-existing"] {
        for (body, sentence) in &refusals {
            assert_refused(&server.post(route, body).await?, sentence)?;
        }
        let words = json!({ "phoneNumberId": "PN0123", "phoneNumber": "a number", "incomingCallPolicyId": policy });
        assert_refused(
            &server.post(route, &words).await?,
            "Phone is not in valid format: a number",
        )?;
    }
    assert_refused(
        &server.post("assign-existing", &json!({})).await?,
        "phoneNumberId is required",
    )?;

    let releases = [
        ("none".to_owned(), "incomingCallPolicyId is not valid"),
        (
            format!("{policy}/none"),
            "incomingCallPolicyPhoneNumberId is not valid",
        ),
        (Uuid::new_v4().to_string(), "Incoming Call Policy not found"),
        (
            of_others.to_string(),
            "Incoming Call Policy does not belong to this project",
        ),
        (
            format!("{policy}/{}", Uuid::new_v4()),
            "Incoming Call Policy phone number not found for this policy",
        ),
        (
            policy.to_string(),
            "This policy does not have a phone number",
        ),
    ];
    for (of, sentence) in releases {
        assert_refused(&server.release(&of).await?, sentence)?;
    }
    assert!(server.twilio.requests().is_empty());
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

#[tokio::test]
async fn an_account_of_another_project_is_never_used() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let of_others = server
        .twilio_account(server.other_project()?, "ACothers")
        .await?;
    let policy = server.policy("Support").await?;
    let number = server.number(policy, "0123").await?;
    // However it came to be named there.
    for write in [
        r#"UPDATE "IncomingCallPolicy" SET "projectCallSMSConfigId" = $1"#,
        r#"UPDATE "IncomingCallPolicyPhoneNumber" SET "projectCallSMSConfigId" = $1"#,
    ] {
        sqlx::query(write)
            .bind(of_others)
            .execute(&server.pool)
            .await?;
    }
    let body = json!({
        "incomingCallPolicyId": policy,
        "phoneNumberId": "PN0124",
        "phoneNumber": "+14155550124",
    });
    for route in ["purchase", "assign-existing"] {
        assert_refused(&server.post(route, &body).await?, NOT_OF_PROJECT)?;
    }
    for of in [policy.to_string(), format!("{policy}/{number}")] {
        assert_refused(&server.release(&of).await?, NOT_OF_PROJECT)?;
    }
    assert!(server.twilio.requests().is_empty());
    assert_eq!(server.numbers(policy).await?.0, numbers_of(&["0123"]));
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

#[tokio::test]
async fn a_policys_older_number_is_kept_when_it_gets_another() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let policy = server.policy("Support").await?;
    server.older_number(policy, "0111").await?;
    let body = json!({ "incomingCallPolicyId": policy, "phoneNumber": "+14155550122" });
    let bought = server.post("purchase", &body).await?;
    assert_eq!(bought.status, StatusCode::OK, "{}", bought.text());
    assert_eq!(
        server.numbers(policy).await?,
        (
            numbers_of(&["0111", "0122"]),
            Some("+14155550111".to_owned())
        )
    );
    let purchased_at: String = sqlx::query_scalar(
        r#"SELECT to_char("phoneNumberPurchasedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS')
           FROM "IncomingCallPolicyPhoneNumber" WHERE "callProviderPhoneNumberId" = 'PN0111'"#,
    )
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(purchased_at, "2024-05-06 07:08:09");

    // One that cannot be written as a row would be lost: nothing is bought.
    let broken = server.policy("Sales").await?;
    server.older_number(broken, "0112").await?;
    sqlx::query(
        r#"UPDATE "IncomingCallPolicy" SET "callProviderPhoneNumberId" = NULL WHERE "_id" = $1"#,
    )
    .bind(broken)
    .execute(&server.pool)
    .await?;
    let body = json!({ "incomingCallPolicyId": broken, "phoneNumber": "+14155550133" });
    assert_refused(
        &server.post("purchase", &body).await?,
        "The existing phone number on this policy could not be migrated. Please repair or remove it before adding another number.",
    )?;
    assert_eq!(server.changes(), [format!("POST {OWN_NUMBERS}.json")]);
    Ok(())
}

#[tokio::test]
async fn a_number_is_in_one_policy_only() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let (policy, other) = (
        server.policy("Support").await?,
        server.policy("Sales").await?,
    );
    server.number(other, "0111").await?;
    // One in the columns of a policy alone, and one of another project.
    server.older_number(policy, "0112").await?;
    let others = server.other_project()?;
    let account = server.twilio_account(others, "ACothers").await?;
    let row = json!({ "projectId": others, "name": "Of others" });
    let of_others = server.create("IncomingCallPolicy", row).await?;
    let row = json!({
        "projectId": others,
        "incomingCallPolicyId": of_others,
        "projectCallSMSConfigId": account,
        "phoneNumber": "+14155550113",
        "callProviderPhoneNumberId": "PN0113",
    });
    server.create("IncomingCallPolicyPhoneNumber", row).await?;
    let third = server.policy("Billing").await?;

    for digits in ["0111", "0112", "0113"] {
        let body = json!({
            "incomingCallPolicyId": third,
            "phoneNumber": format!("+1415555{digits}"),
            "phoneNumberId": "PN0199",
        });
        for route in ["purchase", "assign-existing"] {
            assert_refused(&server.post(route, &body).await?, ALREADY_ATTACHED)?;
        }
    }
    // The same number by its id at Twilio, under another name.
    let body = json!({
        "incomingCallPolicyId": third,
        "phoneNumber": "+14155550198",
        "phoneNumberId": "PN0111",
    });
    assert_refused(
        &server.post("assign-existing", &body).await?,
        ALREADY_ATTACHED,
    )?;
    assert!(
        server.twilio.requests().is_empty(),
        "a number a policy has was bought again, or its calls were sent elsewhere"
    );
    Ok(())
}

#[tokio::test]
async fn a_bought_number_that_cannot_be_attached_is_released_again() -> TestResult {
    // Twilio names the number it sold otherwise, as one a policy has already.
    let twilio = FakeProvider::answering(|request| match request.method.as_str() {
        "DELETE" => (StatusCode::NO_CONTENT, String::new()),
        _ => (
            StatusCode::CREATED,
            json!({ "sid": "PN0150", "phone_number": "+14155550111" }).to_string(),
        ),
    })
    .await?;
    let Some(server) = Server::with_twilio(twilio).await? else {
        return Ok(());
    };
    let (policy, other) = (
        server.policy("Support").await?,
        server.policy("Sales").await?,
    );
    server.number(other, "0111").await?;
    let body = json!({ "incomingCallPolicyId": policy, "phoneNumber": "+14155550150" });
    let given_back = [
        format!("POST {OWN_NUMBERS}.json"),
        format!("DELETE {OWN_NUMBERS}/PN0150.json"),
    ];
    assert_refused(&server.post("purchase", &body).await?, ALREADY_ATTACHED)?;
    assert_eq!(server.changes(), given_back);

    // The database refuses the row.
    sqlx::query(r#"DELETE FROM "IncomingCallPolicyPhoneNumber""#)
        .execute(&server.pool)
        .await?;
    sqlx::query(r#"UPDATE "IncomingCallPolicy" SET "routingPhoneNumber" = NULL"#)
        .execute(&server.pool)
        .await?;
    sqlx::query(
        r#"CREATE FUNCTION refuse_the_row() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN RAISE EXCEPTION 'the disk is full'; END $$"#,
    )
    .execute(&server.pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER refuse_the_row BEFORE INSERT ON "IncomingCallPolicyPhoneNumber"
           FOR EACH ROW EXECUTE FUNCTION refuse_the_row()"#,
    )
    .execute(&server.pool)
    .await?;
    let failed = server.post("purchase", &body).await?;
    assert_unexplained(&failed)?;
    assert!(!failed.text().contains("disk"), "{}", failed.text());
    assert_eq!(server.changes(), [given_back.clone(), given_back].concat());
    assert_eq!(server.numbers(policy).await?, (Vec::new(), None));
    Ok(())
}

#[tokio::test]
async fn one_number_is_released_at_a_time() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let (policy, other) = (
        server.policy("Support").await?,
        server.policy("Sales").await?,
    );
    let mut ids = Vec::new();
    for digits in ["0101", "0102", "0103"] {
        ids.push(server.number(policy, digits).await?);
    }
    let of_other = server.number(other, "0104").await?;
    let released = |digits: &str| format!("DELETE {OWN_NUMBERS}/PN{digits}.json");

    // The one it names, and never one of another policy.
    let refused = server.release(&format!("{policy}/{of_other}")).await?;
    assert_refused(
        &refused,
        "Incoming Call Policy phone number not found for this policy",
    )?;
    let named = server.release(&format!("{policy}/{}", ids[1])).await?;
    assert_eq!(named.status, StatusCode::OK, "{}", named.text());
    assert_eq!(
        named.json()?,
        json!({ "success": true, "incomingCallPolicyPhoneNumberId": ids[1] })
    );
    assert_eq!(
        server.numbers(policy).await?,
        (
            numbers_of(&["0101", "0103"]),
            Some("+14155550101".to_owned())
        )
    );

    // Named none: the policy's first one, and not all of them.
    let first = server.release(&policy.to_string()).await?;
    assert_eq!(
        first.json()?,
        json!({ "success": true, "incomingCallPolicyPhoneNumberId": ids[0] })
    );
    assert_eq!(
        server.numbers(policy).await?,
        (numbers_of(&["0103"]), Some("+14155550103".to_owned()))
    );
    assert_eq!(server.changes(), [released("0102"), released("0101")]);
    let owner = &server.auth.owner_user_id;
    let deletes: Vec<AuditEvent> = server
        .audit
        .events()
        .into_iter()
        .filter(|event| event.operation == "delete")
        .collect();
    assert_eq!(deletes.len(), 2);
    assert!(deletes
        .iter()
        .all(|event| event.user_id.as_ref() == Some(owner)));

    // The last one: the account stays, the next number is bought with it.
    assert_eq!(
        server.release(&policy.to_string()).await?.status,
        StatusCode::OK
    );
    assert_eq!(server.numbers(policy).await?, (Vec::new(), None));
    assert_eq!(server.account_of(policy).await?, Some(server.account));
    assert_eq!(server.numbers(other).await?.0, numbers_of(&["0104"]));
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

#[tokio::test]
async fn a_policys_older_number_is_released_by_its_own_columns() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let policy = server.policy("Support").await?;
    server.number(policy, "0101").await?;
    // Its columns hold a number that is none of its rows: that one goes, and no other.
    server.older_number(policy, "0111").await?;
    let released = server.release(&policy.to_string()).await?;
    assert_eq!(released.json()?, json!({ "success": true }));
    assert_eq!(
        server.changes(),
        [format!("DELETE {OWN_NUMBERS}/PN0111.json")]
    );
    assert_eq!(
        server.numbers(policy).await?,
        (numbers_of(&["0101"]), Some("+14155550101".to_owned()))
    );
    Ok(())
}

/// With another account, the one that the number is of would look unused, and the number go with
/// it when somebody deletes it.
#[tokio::test]
async fn a_policy_that_has_a_number_keeps_its_account() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let another = server.twilio_account(server.project, "ACanother").await?;
    let numbered = server.policy("Support").await?;
    server.number(numbered, "0101").await?;
    let older = server.policy("Sales").await?;
    server.older_number(older, "0111").await?;
    for policy in [numbered, older] {
        for change in [
            json!({ "projectCallSMSConfigId": another }),
            json!({ "projectCallSMSConfig": { "_id": another } }),
            json!({ "projectCallSMSConfigId": null, "name": "Nobody" }),
        ] {
            let refused = server.change(policy, &change).await.err();
            assert_eq!(
                refused,
                Some(DbError::BadData(
                    "Release all phone numbers before changing the Twilio configuration."
                        .to_owned()
                )),
                "{change}"
            );
        }
        let same = json!({ "projectCallSMSConfigId": server.account, "description": "Calls" });
        server.change(policy, &same).await?;
        server
            .change(policy, &json!({ "description": "Phone" }))
            .await?;
        assert_eq!(server.account_of(policy).await?, Some(server.account));

        let released = server.release(&policy.to_string()).await?;
        assert_eq!(released.status, StatusCode::OK, "{}", released.text());
        let change = json!({ "projectCallSMSConfigId": another });
        server.change(policy, &change).await?;
        assert_eq!(server.account_of(policy).await?, Some(another));
    }
    Ok(())
}

/// The account was changed when nothing kept it, and the number still is of the old one.
#[tokio::test]
async fn a_policy_gets_the_account_back_that_its_number_is_of() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let another = server.twilio_account(server.project, "ACanother").await?;
    let policy = server.policy("Support").await?;
    server.number(policy, "0101").await?;
    sqlx::query(
        r#"UPDATE "IncomingCallPolicy" SET "projectCallSMSConfigId" = $2 WHERE "_id" = $1"#,
    )
    .bind(policy)
    .bind(another)
    .execute(&server.pool)
    .await?;
    let back = json!({ "projectCallSMSConfigId": server.account });
    server.change(policy, &back).await?;
    assert_eq!(server.account_of(policy).await?, Some(server.account));
    Ok(())
}

#[tokio::test]
async fn a_number_twilio_does_not_release_stays() -> TestResult {
    let down = json!({ "code": 20001, "message": "internal-host-7 is down" }).to_string();
    let failing = FakeProvider::start(StatusCode::SERVICE_UNAVAILABLE, &down).await?;
    let Some(server) = Server::with_twilio(failing).await? else {
        return Ok(());
    };
    let policy = server.policy("Support").await?;
    let number = server.number(policy, "0101").await?;
    for of in [policy.to_string(), format!("{policy}/{number}")] {
        assert_unexplained(&server.release(&of).await?)?;
    }
    let account = json!({ "projectCallSMSConfigId": server.account, "countryCode": "US" });
    for route in ["search", "list-owned"] {
        assert_unexplained(&server.post(route, &account).await?)?;
    }
    assert_eq!(server.numbers(policy).await?.0, numbers_of(&["0101"]));
    Ok(())
}

#[tokio::test]
async fn numbers_are_changed_only_by_who_may_edit_the_policy() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let policy = server.policy("Support").await?;
    let number = server.number(policy, "0101").await?;
    let body = json!({
        "incomingCallPolicyId": policy,
        "phoneNumberId": "PN0102",
        "phoneNumber": "+14155550102",
    });
    let account = json!({ "projectCallSMSConfigId": server.account, "countryCode": "US" });

    // An assistant that may only read, for someone who may do anything here.
    server.auth.resolver.add_mcp_token(
        "read-only",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "assistant".to_owned(),
            client_name: "Assistant".to_owned(),
            user_id: server.auth.owner_user_id.clone(),
            project_id: server.auth.project_id.clone(),
            can_write: false,
        },
    );
    // A key of the project, with the permissions of its owner.
    let key = Uuid::new_v4();
    let key_id = Uuid::new_v4();
    server.auth.resolver.add_project_api_key(
        key,
        &server.auth.project_id,
        key_id.to_string(),
        "Provisioning",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        false,
    );
    let key = key.to_string();
    let app = server.app();
    let read_only = [("x-oneuptime-mcp-delegation", "read-only")];
    let with_key = [("apikey", key.as_str())];

    let looked_up = post_json_with_headers(&app, "/phone-number/search", &read_only, &account);
    assert_eq!(looked_up.await?.status, StatusCode::OK);
    for route in ["purchase", "assign-existing"] {
        let route = format!("/phone-number/{route}");
        let refused = post_json_with_headers(&app, &route, &read_only, &body).await?;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{route}");
    }
    let release = format!("/phone-number/release/{policy}/{number}");
    let refused = delete_with_headers(&app, &release, &read_only).await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(server.changes().is_empty());
    assert_eq!(server.numbers(policy).await?.0, numbers_of(&["0101"]));

    let bought = post_json_with_headers(&app, "/phone-number/purchase", &with_key, &body).await?;
    assert_eq!(bought.status, StatusCode::OK, "{}", bought.text());
    let by: (String, Uuid) = sqlx::query_as(
        r#"SELECT "createdByActorType", "createdByActorId" FROM "IncomingCallPolicyPhoneNumber"
           WHERE "callProviderPhoneNumberId" = 'PN0102'"#,
    )
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(by, ("ApiKey".to_owned(), key_id));
    Ok(())
}

#[tokio::test]
async fn a_server_without_on_call_changes_no_number() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let products = ServerProducts::new(Arc::clone(&server.service), "monitors,incidents", false);
    let app = router(server.state().with_server_products(products));
    // Told before what the caller may do is looked at, and to nobody who is signed out.
    let viewer = format!("Bearer {}", server.auth.viewer_token);
    let viewer = [
        ("authorization", viewer.as_str()),
        ("tenantid", server.auth.project_id.as_str()),
    ];
    for route in ["purchase", "assign-existing"] {
        let route = format!("/phone-number/{route}");
        let refused = post_json_with_headers(&app, &route, &viewer, &json!({})).await?;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{route}");
        assert!(refused.error()?.contains("On-Call"), "{}", refused.text());
        let signed_out = post_json_with_headers(&app, &route, &viewer[1..], &json!({})).await?;
        assert_eq!(signed_out.status, StatusCode::UNAUTHORIZED, "{route}");
    }
    let account = json!({ "projectCallSMSConfigId": server.account, "countryCode": "US" });
    let found = post_json_with_headers(&app, "/phone-number/search", &viewer, &account).await?;
    assert_eq!(found.status, StatusCode::OK);
    assert!(server.changes().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_number_is_released_for_oneuptime_with_the_account_it_names() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let app = server.app();
    let release = "/phone-number/internal/release";
    let done = json!({ "success": true });
    for lacking in [
        json!({}),
        json!({ "projectCallSMSConfigId": server.account }),
        json!({ "callProviderPhoneNumberId": "PN0101" }),
        // The name another route gives it.
        json!({ "projectCallSMSConfigId": server.account, "phoneNumberId": "PN0101" }),
    ] {
        assert_refused(
            &post_json(&app, release, &lacking).await?,
            "projectCallSMSConfigId and callProviderPhoneNumberId are required",
        )?;
    }
    // With the account gone, there is nothing to release it with, and no other is asked.
    let gone =
        json!({ "projectCallSMSConfigId": Uuid::new_v4(), "callProviderPhoneNumberId": "PN0101" });
    let nothing_to_do = post_json(&app, release, &gone).await?;
    assert_eq!(nothing_to_do.status, StatusCode::OK);
    assert_eq!(nothing_to_do.json()?, done);
    assert!(server.twilio.requests().is_empty());

    let named =
        json!({ "projectCallSMSConfigId": server.account, "callProviderPhoneNumberId": "PN0101" });
    let released = post_json(&app, release, &named).await?;
    assert_eq!(released.status, StatusCode::OK, "{}", released.text());
    assert_eq!(released.json()?, done);
    assert_eq!(
        server.changes(),
        [format!("DELETE {OWN_NUMBERS}/PN0101.json")]
    );
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

#[tokio::test]
async fn numbers_of_another_provider_are_its_own() -> TestResult {
    let telnyx = FakeProvider::answering(|request| match request.method.as_str() {
        "GET" => (StatusCode::OK, json!({ "data": [] }).to_string()),
        "PUT" => (StatusCode::OK, "{}".to_owned()),
        "POST" => (
            StatusCode::OK,
            json!({ "data": { "phone_numbers": [{ "id": "telnyx-1" }] } }).to_string(),
        ),
        _ => (
            StatusCode::FORBIDDEN,
            json!({
                "errors": [{ "title": "Number is locked" }],
                "trace": "internal-host-7",
            })
            .to_string(),
        ),
    })
    .await?;
    let Some(server) = Server::with_twilio(telnyx).await? else {
        return Ok(());
    };
    let row = json!({
        "projectId": server.project,
        "name": "Telnyx",
        "providerType": "Telnyx",
        "providerConfig": { "fromNumber": "+14155550100", "texmlApplicationId": "app-1" },
        "providerSecrets": json!({ "apiKey": "KEY0123456789" }).to_string(),
    });
    let account = server.create("ProjectCallSMSConfig", row).await?;
    let row = json!({
        "projectId": server.project,
        "name": "Support",
        "projectCallSMSConfigId": account,
    });
    let policy = server.create("IncomingCallPolicy", row).await?;

    let named = json!({ "projectCallSMSConfigId": account, "countryCode": "US" });
    let found = server.post("search", &named).await?;
    assert_eq!(found.json()?, json!({ "availableNumbers": [] }));
    let body = json!({ "incomingCallPolicyId": policy, "phoneNumber": "+14155550123" });
    let bought = server.post("purchase", &body).await?;
    assert_eq!(bought.status, StatusCode::OK, "{}", bought.text());
    assert_eq!(bought.json()?["phoneNumberId"], "telnyx-1");
    // What the provider says of it, and nothing else of its answer.
    let locked = "Telnyx returned HTTP 403: Number is locked.";
    assert_refused(&server.release(&policy.to_string()).await?, locked)?;
    let internal =
        json!({ "projectCallSMSConfigId": account, "callProviderPhoneNumberId": "telnyx-1" });
    let refused = post_json(&server.app(), "/phone-number/internal/release", &internal).await?;
    assert_refused(&refused, locked)?;
    assert_eq!(server.numbers(policy).await?.0, numbers_of(&["0123"]));

    let webhook = server
        .twilio
        .requests()
        .into_iter()
        .find(|request| request.method == "PUT")
        .ok_or("its calls were sent nowhere")?;
    assert_eq!(webhook.path, "/v2/texml_applications/app-1");
    assert_eq!(webhook.json()?["voice_url"], VOICE_URL);
    assert!(server
        .twilio
        .requests()
        .iter()
        .all(|request| request.header("authorization") == Some("Bearer KEY0123456789")));
    assert!(server.servers_twilio.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_policy_whose_number_cannot_be_released_is_not_deleted() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let row = json!({
        "projectId": server.project,
        "name": "No account",
        "twilioPrimaryPhoneNumber": "+14155550199",
    });
    let without_credentials = server.create("ProjectCallSMSConfig", row).await?;
    let policy = server.policy("Support").await?;
    let row = json!({
        "projectId": server.project,
        "incomingCallPolicyId": policy,
        "projectCallSMSConfigId": without_credentials,
        "phoneNumber": "+14155550123",
        "callProviderPhoneNumberId": "PN0123",
    });
    server.create("IncomingCallPolicyPhoneNumber", row).await?;
    let table = find_table("IncomingCallPolicy").ok_or("no such table")?;
    let root = InteractionProps::root();
    let refused = server
        .service
        .delete_one_by_id(table, policy, false, &root)
        .await;
    assert_eq!(
        refused.err().map(|error| error.to_string()).as_deref(),
        Some("Notification service could not release the incoming-call phone number (HTTP 400).")
    );
    assert_eq!(server.numbers(policy).await?.0, numbers_of(&["0123"]));
    let is_there: bool = sqlx::query_scalar(
        r#"SELECT "deletedAt" IS NULL FROM "IncomingCallPolicy" WHERE "_id" = $1"#,
    )
    .bind(policy)
    .fetch_one(&server.pool)
    .await?;
    assert!(is_there);
    Ok(())
}

#[tokio::test]
async fn a_number_is_released_by_its_policy_and_by_no_id_of_its_own() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let named = json!({ "phoneNumberId": "PN0101", "projectCallSMSConfigId": server.account });
    let reply = server.post("release", &named).await?;
    assert!(
        matches!(
            reply.status,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ),
        "{}",
        reply.status
    );
    assert!(server.twilio.requests().is_empty());
    server.assert_only_the_projects_account_was_used();
    Ok(())
}

//! Cloud cost reports on a test PostgreSQL and ClickHouse (#14468 findings 3 and 4).
//!
//! `Cloud:SendCloudCostReports` sends each report that fell due with its figures and a
//! CSV of them: to the people and the members of the teams it names, through their own
//! notification settings and as each may read the costs; to its addresses outside the
//! project and its Slack channels, read as the Cloud admin who set them. It moves the
//! report to its next send in the report's time zone, and marks it sent only when it
//! reached someone: a report whose costs cannot be read goes to no one, with no zeros.
//! The Reports page's preview and the copy a person sends themselves read the same
//! figures as the person asking. Each test checks what was sent, posted and written.

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use http_body_util::BodyExt;
use ou_analytics_api::cloud_cost::days::CostWindow;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, InteractionProps, PermissionScope, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_cost_reports::channels::TEAMS_CHANNEL_NOT_SERVED;
use ou_domain_core::cloud_cost_reports::content::StoredReport;
use ou_domain_core::cloud_cost_reports::job::send_due;
use ou_domain_core::cloud_cost_reports::routes::{
    routes, ReportRoutesState, MAY_NOT_READ_REPORT, REPORT_NOT_FOUND,
};
use ou_domain_core::cloud_cost_reports::sender::{ReportReader, ReportSender};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::slack::SlackClient;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-cost-reports-test-secret";
const SIGNING: &str = "cloud-cost-reports-test-signing";
const SLACK_TOKEN: &str = "xoxb-cloud-cost-reports";
const REPORT_NAME: &str = "Weekly spend";
const EC2: &str = "Amazon Elastic Compute Cloud";
const S3: &str = "Amazon Simple Storage Service";

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_default()
}

/// When the report of the job's tests falls due: Monday 14 December 2026, 08:00 in Berlin.
fn due() -> DateTime<Utc> {
    at("2026-12-14T07:00:00Z")
}

/// The week a report sent at `sent_at` covers, and the week before, as the report reads them.
fn weeks_of(sent_at: DateTime<Utc>) -> (CostWindow, CostWindow) {
    StoredReport {
        period: Some("LastWeek".to_string()),
        timezone: Some("Europe/Berlin".to_string()),
        ..StoredReport::default()
    }
    .windows(sent_at)
}

fn service_of(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

// ---------------------------------------------------------------------------------------
// Mail that is kept, not sent
// ---------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Outbox(Mutex<Vec<EmailMessage>>);

impl Outbox {
    fn to(&self, address: &str) -> Vec<EmailMessage> {
        self.0
            .lock()
            .iter()
            .filter(|message| message.to == address)
            .cloned()
            .collect()
    }

    fn count(&self) -> usize {
        self.0.lock().len()
    }
}

#[derive(Debug)]
struct Keeping(Arc<Outbox>);

#[async_trait]
impl MailTransport for Keeping {
    fn provider_name(&self) -> &'static str {
        "Keeping"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Keeping {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Keeping(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Keeping(Arc::clone(&self.0)))
    }
}

/// The CSV an email carries, as its reader opens it.
fn attached_csv(message: &EmailMessage) -> Result<(String, String), AnyError> {
    let [attachment] = message.attachments.as_slice() else {
        return Err(format!("one attachment, not {}", message.attachments.len()).into());
    };
    assert_eq!(attachment.mime_type, "text/csv");
    let bytes = base64::engine::general_purpose::STANDARD.decode(&attachment.base64)?;
    Ok((attachment.file_name.clone(), String::from_utf8(bytes)?))
}

// ---------------------------------------------------------------------------------------
// A Slack that keeps what it was asked
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Asked {
    path: String,
    authorization: String,
    body: String,
}

#[derive(Debug, Default)]
struct FakeSlack {
    asked: Mutex<Vec<Asked>>,
}

impl FakeSlack {
    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().clone()
    }
}

async fn slack(
    State(fake): State<Arc<FakeSlack>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    fake.asked.lock().push(Asked {
        path: path.clone(),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string(),
        body: String::from_utf8_lossy(&body).to_string(),
    });
    if method != Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let answer = match path.as_str() {
        "/conversations.list" => json!({
            "ok": true,
            "channels": [
                {"id": "C100", "name": "general", "is_private": false},
                {"id": "C777", "name": "cloud-costs", "is_private": false}
            ],
            "response_metadata": {"next_cursor": ""}
        }),
        "/conversations.join" => json!({"ok": true, "channel": {"id": "C777"}}),
        "/chat.postMessage" => {
            json!({"ok": true, "channel": "C777", "ts": "1765695600.000100"})
        }
        _ => json!({"ok": false, "error": "unknown_method"}),
    };
    axum::Json(answer).into_response()
}

async fn start_slack() -> Result<(Arc<FakeSlack>, String), AnyError> {
    let fake = Arc::new(FakeSlack::default());
    let app = Router::new().fallback(slack).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, format!("http://{address}")))
}

// ---------------------------------------------------------------------------------------
// The project
// ---------------------------------------------------------------------------------------

/// A project with its people, their teams and roles, a cloud account and its costs, the
/// project's Slack connection, and a weekly report due at [`due`].
struct World {
    pool: PgPool,
    service: Arc<PgService>,
    outbox: Arc<Outbox>,
    mail: Arc<MailService>,
    project: Uuid,
    /// A Cloud Viewer, named by the report and on the team it names.
    vera: Uuid,
    /// A Cloud Viewer on the team the report names.
    will: Uuid,
    /// Named by the report, with no role that reads costs.
    sam: Uuid,
    /// The project admin who set the report's addresses and channels.
    ada: Uuid,
    report: Uuid,
}

async fn person(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    name: &str,
    email: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("usr-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(id)
    .execute(pool)
    .await?;
    // The address a member's notifications go to, as joining a project adds it.
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'verified', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(id)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn team(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    permission: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("team-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(id)
    .bind(permission)
    .execute(pool)
    .await?;
    Ok(id)
}

/// One day's cost of a service, as the cost reader writes it.
fn cost_row(project: Uuid, account: Uuid, day: NaiveDate, service: &str, cost: f64) -> Value {
    json!({
        "projectId": project.to_string(),
        "cloudAccountId": account.to_string(),
        "provider": "aws",
        "accountId": "111111111111",
        "day": format!("{} 00:00:00", day.format("%Y-%m-%d")),
        "service": service,
        "region": "eu-central-1",
        "resourceId": "",
        "cost": cost,
        "amortizedCost": cost,
        "netCost": cost,
        "currency": "USD",
        "costInUsd": cost,
        "amortizedCostInUsd": cost,
        "netCostInUsd": cost,
        "readAt": "2026-12-01 06:00:00",
        "tags": {},
        "_id": Uuid::new_v4().to_string(),
        "createdAt": "2026-12-01 06:00:00",
    })
}

/// The week a report covers costs $30 of EC2 and $10 of S3; the week before $20 and $10.
async fn seed_costs(
    clickhouse: &ClickHouseClient,
    project: Uuid,
    account: Uuid,
    (week, before): (CostWindow, CostWindow),
) -> TestResult {
    let rows = [
        cost_row(project, account, week.start + Duration::days(1), EC2, 30.0),
        cost_row(project, account, week.start + Duration::days(2), S3, 10.0),
        cost_row(
            project,
            account,
            before.start + Duration::days(1),
            EC2,
            20.0,
        ),
        cost_row(project, account, before.start + Duration::days(2), S3, 10.0),
        // Another project's cost, which no reader of this one reads.
        cost_row(
            Uuid::new_v4(),
            account,
            week.start + Duration::days(1),
            EC2,
            999.0,
        ),
    ];
    let ndjson = rows
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    clickhouse
        .insert_json_each_row_bytes("CloudCostV1", ndjson.as_bytes())
        .await?;
    Ok(())
}

/// The world, with the report's week of costs read as sent at `sent_at`.
async fn world(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    sent_at: DateTime<Utc>,
) -> Result<World, AnyError> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'reports@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;

    let finops = team(pool, project, "FinOps", "CloudViewer").await?;
    let support = team(pool, project, "Support", "ReadIncident").await?;
    let admins = team(pool, project, "Admins", "ProjectAdmin").await?;
    let vera = person(pool, project, finops, "Vera Viewer", "vera@example.com").await?;
    let will = person(pool, project, finops, "Will Viewer", "will@example.com").await?;
    let sam = person(pool, project, support, "Sam Support", "sam@example.com").await?;
    let ada = person(pool, project, admins, "Ada Admin", "ada@example.com").await?;

    let account = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "accountId", "provider", "costSummary", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Prod', '111111111111', 'aws', $3, NOW(), NOW())"#,
    )
    .bind(account)
    .bind(project)
    .bind(json!({"currency": "USD", "monthToDate": 40}))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudCostSetting" ("_id", "version", "projectId", "costBasis", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'billed', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;

    // Weekly from Monday 7 December 08:00 in Berlin; due on the 14th.
    let report = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudCostReport" ("_id", "version", "projectId", "name", "isEnabled", "scope", "period",
               "recurringInterval", "sendFirstReportAt", "nextSendAt", "timezone", "emailAddresses",
               "slackChannelNames", "microsoftTeamsChannelNames", "microsoftTeamsTeamName",
               "outsideRecipientsSetByUserId", "isSentToGroupTeams", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, TRUE, 'AllAccounts', 'LastWeek', $4, $5, $6, 'Europe/Berlin', $7,
               $8, $9, 'Finance', $10, FALSE, NOW(), NOW())"#,
    )
    .bind(report)
    .bind(project)
    .bind(REPORT_NAME)
    .bind(json!({
        "_type": "Recurring",
        "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}
    }))
    .bind(at("2026-12-07T07:00:00Z"))
    .bind(due())
    .bind(json!(["finance@example.com"]))
    .bind(json!(["#cloud-costs"]))
    .bind(json!(["Costs"]))
    .bind(ada)
    .execute(pool)
    .await?;
    for user in [vera, sam] {
        sqlx::query(
            r#"INSERT INTO "CloudCostReportUser" ("cloudCostReportId", "userId") VALUES ($1, $2)"#,
        )
        .bind(report)
        .bind(user)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "CloudCostReportTeam" ("cloudCostReportId", "teamId") VALUES ($1, $2)"#,
    )
    .bind(report)
    .bind(finops)
    .execute(pool)
    .await?;

    // The project's Slack connection, its bot token encrypted as the server keeps it.
    let service = service_of(pool);
    let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
    let mut row: PgRow = Map::new();
    row.insert("projectId".to_string(), json!(project.to_string()));
    row.insert("workspaceType".to_string(), json!("Slack"));
    row.insert("workspaceProjectId".to_string(), json!("T0001"));
    row.insert("authToken".to_string(), json!(SLACK_TOKEN));
    row.insert(
        "miscData".to_string(),
        json!({"botUserId": "UBOT", "teamName": "Acme"}),
    );
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;

    seed_costs(clickhouse, project, account, weeks_of(sent_at)).await?;

    let outbox = Arc::new(Outbox::default());
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(Keeping(Arc::clone(&outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    ));
    Ok(World {
        pool: pool.clone(),
        service,
        outbox,
        mail,
        project,
        vera,
        will,
        sam,
        ada,
        report,
    })
}

impl World {
    fn deps(&self, clickhouse: &ClickHouseClient) -> ExecutorDeps {
        ExecutorDeps::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            Arc::new(LocalCacheBackend::new(64)),
        )
        .with_env(EnvSource::from_pairs([
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
        ]))
        .with_mail_service(Arc::clone(&self.mail))
        .with_clickhouse(clickhouse.clone())
    }

    fn sender(
        &self,
        clickhouse: &ClickHouseClient,
        slack_url: &str,
    ) -> Result<ReportSender, AnyError> {
        Ok(ReportSender::from_executor_deps(
            &self.deps(clickhouse),
            SlackClient::new(slack_url, false),
        )?)
    }

    /// The report's `nextSendAt`, `lastSentAt` and `lastSendResult`.
    async fn sends(
        &self,
    ) -> Result<(Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<Value>), AnyError> {
        Ok(sqlx::query_as(
            r#"SELECT "nextSendAt", "lastSentAt", "lastSendResult" FROM "CloudCostReport" WHERE "_id" = $1"#,
        )
        .bind(self.report)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn set(&self, column_sql: &'static str) -> TestResult {
        sqlx::query(column_sql)
            .bind(self.report)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// The CSV line of a service the week of `sent_at`.
fn csv_line(
    sent_at: DateTime<Utc>,
    service: &str,
    amount: &str,
    previous: &str,
    change: &str,
) -> String {
    let (week, before) = weeks_of(sent_at);
    let (start, last_day) = week.day_texts();
    let (previous_start, previous_last_day) = before.day_texts();
    format!(
        "\"{service}\",\"{service}\",\"{start}\",\"{last_day}\",\"{previous_start}\",\"{previous_last_day}\",\"USD\",\"billed\",\"{amount}\",\"{previous}\",\"{change}\""
    )
}

// ---------------------------------------------------------------------------------------
// The job
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_due_report_goes_to_each_reader_with_its_figures_and_moves_to_its_next_send() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let w = world(&pool, &clickhouse, due()).await?;
    // Will reads OneUptime in German: his report's money and days are German's too.
    sqlx::query(r#"UPDATE "User" SET "language" = 'de' WHERE "_id" = $1"#)
        .bind(w.will)
        .execute(&pool)
        .await?;
    let (fake, slack_url) = start_slack().await?;
    let sender = w.sender(&clickhouse, &slack_url)?;

    // A minute after it fell due, the job sends it once.
    let now = due() + Duration::seconds(45);
    assert_eq!(send_due(&sender, now, None).await?, 1);
    assert_eq!(
        send_due(&sender, now, None).await?,
        0,
        "a sent report is not due again"
    );

    // Vera, named and on the team, gets it once; Will gets it through the team; the
    // address outside the project gets the admin's read of it. Sam reads no costs.
    assert_eq!(w.outbox.count(), 3, "{:?}", w.outbox.0.lock());
    assert!(w.outbox.to("sam@example.com").is_empty());
    assert!(w.outbox.to("ada@example.com").is_empty());
    for address in [
        "vera@example.com",
        "will@example.com",
        "finance@example.com",
    ] {
        let [email] = w
            .outbox
            .to(address)
            .try_into()
            .map_err(|_| format!("one email to {address}"))?;
        assert!(
            email.subject.starts_with("Weekly spend: "),
            "{}",
            email.subject
        );
        let (total, before, days) = if address == "will@example.com" {
            ("40,00\u{a0}$", "30,00\u{a0}$", "7.–13. Dez. 2026")
        } else {
            ("$40.00", "$30.00", "Dec 7\u{2009}–\u{2009}13, 2026")
        };
        assert!(email.html.contains(total), "{address}: the total");
        assert!(
            email.html.contains(before),
            "{address}: the previous week's total"
        );
        assert!(email.subject.ends_with(days), "{}", email.subject);
        assert!(email.html.contains(EC2), "{address}: the service that rose");
        let (file_name, csv) = attached_csv(&email)?;
        assert!(file_name.ends_with(".csv"), "{file_name}");
        assert!(
            csv.starts_with("\"service\",\"key\",\"period_start\",\"period_end\""),
            "{csv}"
        );
        assert!(
            csv.contains(&csv_line(due(), EC2, "30", "20", "50")),
            "{csv}"
        );
        assert!(csv.contains(&csv_line(due(), S3, "10", "10", "0")), "{csv}");
        assert!(!csv.contains("999"), "another project's cost: {csv}");
    }
    // The week it covers is the one before the Monday it fell due on, in Berlin.
    assert!(csv_line(due(), EC2, "30", "20", "50")
        .contains("\"2026-12-07\",\"2026-12-13\",\"2026-11-30\",\"2026-12-06\""));

    // Slack: the channel found by its name, joined, and posted in as the project's bot.
    let asked = fake.asked();
    let paths: Vec<&str> = asked.iter().map(|asked| asked.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/conversations.list",
            "/conversations.join",
            "/chat.postMessage"
        ]
    );
    assert!(asked
        .iter()
        .all(|asked| asked.authorization == format!("Bearer {SLACK_TOKEN}")));
    let posted: Value = serde_json::from_str(&asked[2].body)?;
    assert_eq!(posted["channel"], "C777");
    let blocks = posted["blocks"].to_string();
    assert!(
        blocks.contains(REPORT_NAME) && blocks.contains("$40.00"),
        "{blocks}"
    );
    assert!(
        blocks.contains(&format!("{}/cloud/costs", w.project)),
        "the button opens Costs: {blocks}"
    );

    // The report moves to the Monday after, 08:00 in Berlin, and says what the send did.
    let (next, last_sent, result) = w.sends().await?;
    assert_eq!(next, Some(at("2026-12-21T07:00:00Z")));
    assert_eq!(last_sent, Some(now));
    let result = result.ok_or("lastSendResult")?;
    assert_eq!(result["sentAt"], "2026-12-14T07:00:00.000Z");
    assert_eq!(result["start"], "2026-12-07");
    assert_eq!(result["lastDay"], "2026-12-13");
    assert_eq!(result["people"], 2);
    assert_eq!(result["groupSections"], 0);
    assert_eq!(result["addresses"], 1);
    assert_eq!(result["channels"], 1);
    assert_eq!(result["errors"], json!([]));
    assert_eq!(
        result["skipped"],
        json!([
            {"who": "Sam Support", "reason": "may-not-read"},
            {"who": "Costs", "reason": "not-posted", "detail": TEAMS_CHANNEL_NOT_SERVED}
        ])
    );
    let _ = (w.vera, w.will, w.sam, w.ada);
    Ok(())
}

#[tokio::test]
async fn a_report_whose_costs_cannot_be_read_goes_to_no_one_and_is_not_marked_sent() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let w = world(&pool, &clickhouse, due()).await?;
    let (fake, slack_url) = start_slack().await?;
    // A ClickHouse nobody answers at: no reader's costs can be read.
    let unreachable = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
    let sender = w.sender(&unreachable, &slack_url)?;

    let now = due() + Duration::seconds(45);
    assert_eq!(send_due(&sender, now, None).await?, 1);

    assert_eq!(w.outbox.count(), 0, "no one is sent zeros");
    assert!(fake.asked().is_empty(), "nothing is posted");
    let (next, last_sent, result) = w.sends().await?;
    assert_eq!(
        next,
        Some(at("2026-12-21T07:00:00Z")),
        "the send is not repeated every minute"
    );
    assert_eq!(last_sent, None);
    let result = result.ok_or("lastSendResult")?;
    assert_eq!(result["people"], 0);
    assert_eq!(result["addresses"], 0);
    assert_eq!(result["channels"], 0);
    let errors: Vec<String> = serde_json::from_value(result["errors"].clone())?;
    assert_eq!(errors.len(), 3, "{errors:?}");
    // Sam reads no costs and is skipped before anything is read for him.
    assert!(errors[0].starts_with("Vera Viewer: "), "{errors:?}");
    assert!(errors[1].starts_with("Will Viewer: "), "{errors:?}");
    assert!(
        errors[2].starts_with("The report for its addresses and channels could not be read: "),
        "{errors:?}"
    );
    assert_eq!(
        result["skipped"],
        json!([{"who": "Sam Support", "reason": "may-not-read"}])
    );
    Ok(())
}

/// A cost view whose one group, Compute, takes EC2 and is the Compute team's; what nobody
/// takes is S3. The view's ID and the group's.
async fn seed_view(pool: &PgPool, project: Uuid, compute: Uuid) -> Result<(Uuid, Uuid), AnyError> {
    let (view, group) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "CloudCostView" ("_id", "version", "projectId", "name", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'By team', NOW(), NOW())"#,
    )
    .bind(view)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudCostGroup" ("_id", "version", "projectId", "cloudCostViewId", "name",
               "order", "rules", "teamId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Compute', 1, $4, $5, NOW(), NOW())"#,
    )
    .bind(group)
    .bind(project)
    .bind(view)
    .bind(json!([{"conditions": [{"field": "service", "operator": "is", "values": [EC2]}]}]))
    .bind(compute)
    .execute(pool)
    .await?;
    Ok((view, group))
}

/// A report of a cost view says what each group is charged and what none takes, with the
/// groups' figures as its CSV; each group's team gets its own group's section alone. A report
/// of one cost group says what that group is charged.
#[tokio::test]
async fn a_report_of_a_cost_view_goes_out_and_each_groups_team_gets_its_section() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let w = world(&pool, &clickhouse, due()).await?;
    let compute = team(&pool, w.project, "Compute", "CloudViewer").await?;
    person(
        &pool,
        w.project,
        compute,
        "Cleo Compute",
        "cleo@example.com",
    )
    .await?;
    let (view, group) = seed_view(&pool, w.project, compute).await?;
    sqlx::query(
        r#"UPDATE "CloudCostReport" SET "scope" = 'CostView', "cloudCostViewId" = $2,
               "isSentToGroupTeams" = TRUE, "microsoftTeamsChannelNames" = NULL WHERE "_id" = $1"#,
    )
    .bind(w.report)
    .bind(view)
    .execute(&pool)
    .await?;
    let (fake, slack_url) = start_slack().await?;
    let sender = w.sender(&clickhouse, &slack_url)?;
    assert_eq!(
        send_due(&sender, due() + Duration::seconds(45), None).await?,
        1
    );

    let (_, last_sent, result) = w.sends().await?;
    let result = result.ok_or("lastSendResult")?;
    assert_eq!(result["errors"], json!([]), "{result}");
    assert!(last_sent.is_some());
    assert_eq!(result["people"], 2);
    assert_eq!(result["groupSections"], 1);
    assert_eq!(result["addresses"], 1);
    assert_eq!(result["channels"], 1);
    let only = |address: &str| -> Result<EmailMessage, AnyError> {
        let [email] = w
            .outbox
            .to(address)
            .try_into()
            .map_err(|_| format!("one email to {address}"))?;
        Ok(email)
    };
    for address in ["vera@example.com", "finance@example.com"] {
        let email = only(address)?;
        for said in [
            "By cost group",
            "Compute",
            "Unallocated",
            "$40.00",
            "$30.00",
            "$10.00",
        ] {
            assert!(email.html.contains(said), "{address}: {said}");
        }
        let (file_name, csv) = attached_csv(&email)?;
        assert!(
            file_name.starts_with("cloud-costs-by-cost-group-by-team-billed-"),
            "{file_name}"
        );
        assert_eq!(
            csv,
            format!(
                concat!(
                    "\"group\",\"group_id\",\"period_start\",\"currency\",\"cost_basis\",\"total\",\"cloud\",\"line_items\",\"shared_in\",\"shared_out\"\n",
                    "\"Compute\",\"{group}\",\"2026-12-07\",\"USD\",\"billed\",\"30\",\"30\",\"0\",\"0\",\"0\"\n",
                    "\"Unallocated\",\"\",\"2026-12-07\",\"USD\",\"billed\",\"10\",\"10\",\"0\",\"0\",\"0\"\n",
                ),
                group = group
            )
        );
    }
    // The group's team: what the group is charged against the week before, and no more.
    let section = only("cleo@example.com")?;
    assert!(section.html.contains("$30.00") && section.html.contains("$20.00"));
    assert!(!section.html.contains("$40.00"), "the whole's total");
    let (_, csv) = attached_csv(&section)?;
    assert!(
        csv.contains(&csv_line(due(), EC2, "30", "20", "50")),
        "{csv}"
    );
    assert!(!csv.contains(S3), "{csv}");
    // The button opens Costs by the view's groups.
    let posted = fake
        .asked()
        .into_iter()
        .find(|asked| asked.path == "/chat.postMessage")
        .ok_or("a post")?;
    assert!(
        posted.body.contains(&format!("by=group&view={view}")),
        "{}",
        posted.body
    );

    // A report of the group itself.
    sqlx::query(
        r#"UPDATE "CloudCostReport" SET "scope" = 'CostGroup', "cloudCostGroupId" = $2 WHERE "_id" = $1"#,
    )
    .bind(w.report)
    .bind(group)
    .execute(&pool)
    .await?;
    let content = ReportReader::new(pool, clickhouse, "https://oneuptime.example.com/dashboard")
        .read_for(
            &w.report.to_string(),
            &InteractionProps::root(),
            &w.project.to_string(),
            due(),
        )
        .await?;
    assert_eq!(content.section.kind, "group");
    assert_eq!(content.section.name, "Compute");
    assert_eq!(
        (content.section.total, content.section.previous_total),
        (30.0, 20.0)
    );
    assert_eq!(content.section.rises.len(), 1);
    assert_eq!(content.section.rises[0].name, EC2);
    Ok(())
}

/// The server's registry runs the report job with this crate's executor, which sends.
#[tokio::test]
async fn the_server_runs_the_report_job_with_this_executor() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let w = world(&pool, &clickhouse, due()).await?;
    // Its channels are left out: the server's Slack is Slack's own.
    w.set(r#"UPDATE "CloudCostReport" SET "slackChannelNames" = NULL, "microsoftTeamsChannelNames" = NULL WHERE "_id" = $1"#)
        .await?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &w.deps(&clickhouse));
    let job = "Cloud:SendCloudCostReports";
    let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
    assert!(registry.runs(spec), "the job is scheduled");
    let ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    let ran = registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await
        .map_err(|e| format!("{job}: {e:?}"))?;
    assert_eq!(ran.records_processed, 1);
    assert_eq!(w.outbox.count(), 3);
    let (next, last_sent, _) = w.sends().await?;
    assert!(next.is_some_and(|next| next > Utc::now()), "{next:?}");
    assert!(last_sent.is_some());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The routes
// ---------------------------------------------------------------------------------------

fn grant(permission: &str) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: Vec::new(),
        is_block_permission: false,
        scope: None::<PermissionScope>,
        team_id: None,
        team_name: None,
    }
}

fn bearer(
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    user: Uuid,
    permission: &str,
) -> Result<String, AnyError> {
    resolver.set_user_global_permissions(
        user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        user.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![grant(permission)],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

async fn post(
    router: &Router,
    uri: &str,
    authorization: &str,
    project: Uuid,
) -> Result<(StatusCode, Value), AnyError> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("authorization", authorization)
        .header("tenantid", project.to_string())
        .header("content-type", "application/json")
        .body(Body::from("{}"))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

#[tokio::test]
async fn the_preview_and_a_copy_are_read_as_the_person_asking() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    // The routes read the report as it stands now.
    let now = Utc::now();
    let w = world(&pool, &clickhouse, now).await?;
    let resolver = Arc::new(InMemoryAuthResolver::new(SIGNING));
    resolver.add_project(ProjectAuthState {
        project_id: w.project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let state = |products: ServerProducts| {
        Arc::new(ReportRoutesState {
            auth: resolver.clone(),
            reader: ReportReader::new(
                pool.clone(),
                clickhouse.clone(),
                "https://oneuptime.example.com/dashboard",
            ),
            mail: Arc::clone(&w.mail),
            products: Arc::new(products),
        })
    };
    let router = routes(state(ServerProducts::new(
        Arc::clone(&w.service),
        "",
        false,
    )));
    let vera = bearer(&resolver, w.project, w.vera, "CloudViewer")?;
    let sam = bearer(&resolver, w.project, w.sam, "ReadIncident")?;
    let preview = format!("/cloud-cost-report/{}/preview", w.report);
    let copy = format!("/cloud-cost-report/{}/send-copy", w.report);

    let (status, content) = post(&router, &preview, &vera, w.project).await?;
    assert_eq!(status, StatusCode::OK, "{content}");
    let (week, _) = weeks_of(now);
    assert_eq!(content["reportName"], REPORT_NAME);
    assert_eq!(content["projectName"], "Acme");
    assert_eq!(content["start"], week.day_texts().0);
    assert_eq!(content["currency"], "USD");
    assert_eq!(content["basis"], "billed");
    assert_eq!(content["section"]["total"], 40.0);
    assert_eq!(content["section"]["previousTotal"], 30.0);
    assert_eq!(content["section"]["rises"][0]["name"], EC2);
    let csv = content["csv"].as_str().unwrap_or_default();
    assert!(csv.contains(&csv_line(now, EC2, "30", "20", "50")), "{csv}");
    assert!(w.outbox.count() == 0, "a preview sends nothing");

    // A role that reads no costs is refused, as OneUptime refuses a want of permission.
    let (status, refused) = post(&router, &preview, &sam, w.project).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["message"], MAY_NOT_READ_REPORT);
    let elsewhere = format!("/cloud-cost-report/{}/preview", Uuid::new_v4());
    let (status, missing) = post(&router, &elsewhere, &vera, w.project).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["message"], REPORT_NOT_FOUND);

    let (status, sent) = post(&router, &copy, &vera, w.project).await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent, json!({"sentTo": "vera@example.com"}));
    let [email] = w
        .outbox
        .to("vera@example.com")
        .try_into()
        .map_err(|_| "one copy")?;
    assert!(email.html.contains("$40.00"));
    let (_, attached) = attached_csv(&email)?;
    assert!(
        attached.contains(&csv_line(now, EC2, "30", "20", "50")),
        "{attached}"
    );

    // With Cloud switched off, no copy is sent.
    let off = routes(state(ServerProducts::new(
        Arc::clone(&w.service),
        "incidents",
        false,
    )));
    let (status, refused) = post(&off, &copy, &vera, w.project).await?;
    assert!(status.is_client_error(), "{status} {refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap_or_default()
            .contains("switched off"),
        "{refused}"
    );
    assert_eq!(w.outbox.count(), 1);
    Ok(())
}

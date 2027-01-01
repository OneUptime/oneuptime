//! Cloud cost reports on a test PostgreSQL and ClickHouse (#14468 findings 3 and 4).
//!
//! `Cloud:SendCloudCostReports` sends each report that fell due with its figures and a
//! CSV of them: to the people and the members of the teams it names, through their own
//! notification settings and as each may read the costs; to its addresses outside the
//! project and its Slack and Microsoft Teams channels, read as the Cloud admin who set
//! them. It moves the report to its next send in the report's time zone, and marks it sent
//! only when it reached someone: a report whose costs cannot be read goes to no one, with
//! no zeros, and to everyone a minute later when they can. A run that ends halfway is gone on
//! with, and nobody gets a report twice. One job sends the reports of every project: what ends
//! one of them on a panic holds up none of the others.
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
use ou_db_pg::testing::UnreadableRows;
use ou_db_pg::{
    find_table, InteractionProps, PermissionScope, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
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
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_runtime::job_failures::heard;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::{DeadlineReason, JobDeadline};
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
/// An email to this address ends on an error in OneUptime's own code.
const PANICS: &str = "panics@example.com";
/// The Microsoft Teams team Finance, and its channel Costs.
const TEAM: &str = "11111111-1111-1111-1111-111111111111";
const TEAMS_CHANNEL: &str = "19:costs@thread.tacv2";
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
        assert_ne!(message.to, PANICS, "no such sum");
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

/// Mail whose service refuses the address outside the project, just as the run's time is over.
#[derive(Debug, Clone)]
struct RefusedLast {
    outbox: Arc<Outbox>,
    refused: Arc<Outbox>,
    time: JobDeadline,
}

#[async_trait]
impl MailTransport for RefusedLast {
    fn provider_name(&self) -> &'static str {
        "RefusedLast"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if message.to != "finance@example.com" {
            self.outbox.0.lock().push(message.clone());
            return Ok(None);
        }
        self.refused.0.lock().push(message.clone());
        let reason = "the job's time is over".to_string();
        self.time.end(DeadlineReason::Timeout(reason));
        Err(EmailError::Validation("No such mailbox.".to_string()))
    }
}

#[async_trait]
impl MailTransports for RefusedLast {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// The server's mail, sent through `transports`.
fn mail_through(service: &Arc<PgService>, transports: Arc<dyn MailTransports>) -> Arc<MailService> {
    Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(service))),
        transports,
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    ))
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
// A Slack and a Microsoft Teams that keep what they were asked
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
        // The bot is in the private channel, as whoever invited it made it, and in no other.
        "/conversations.members" if asks_about(&body, "GPRIV") => json!({
            "ok": true, "members": ["UANA", "UBOT"], "response_metadata": {"next_cursor": ""}
        }),
        "/conversations.members" => json!({
            "ok": true, "members": ["UANA"], "response_metadata": {"next_cursor": ""}
        }),
        "/conversations.join" if asks_about(&body, "GPRIV") => {
            json!({"ok": false, "error": "method_not_supported_for_channel_type"})
        }
        "/conversations.join" => json!({"ok": true, "channel": {"id": "C777"}}),
        "/chat.postMessage" => {
            json!({"ok": true, "channel": "C777", "ts": "1765695600.000100"})
        }
        _ => json!({"ok": false, "error": "unknown_method"}),
    };
    axum::Json(answer).into_response()
}

/// Whether a request names a channel, however Slack is sent its fields.
fn asks_about(body: &Bytes, channel: &str) -> bool {
    String::from_utf8_lossy(body).contains(channel)
}

async fn serve(app: Router) -> Result<String, AnyError> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{address}"))
}

async fn start_slack() -> Result<(Arc<FakeSlack>, String), AnyError> {
    let fake = Arc::new(FakeSlack::default());
    let url = serve(Router::new().fallback(slack).with_state(Arc::clone(&fake))).await?;
    Ok((fake, url))
}

/// A Microsoft Teams whose one team, Finance, has a channel Costs OneUptime's app may post in:
/// its sign-in, its Graph and its Bot Framework, which keeps the cards.
async fn teams(
    State(fake): State<Arc<FakeSlack>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let authorization = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    fake.asked.lock().push(Asked {
        path: path.clone(),
        authorization,
        body: String::from_utf8_lossy(&body).to_string(),
    });
    let team = format!("/v1.0/teams/{TEAM}");
    let answer = match path.as_str() {
        path if path.ends_with("/oauth2/v2.0/token") => {
            json!({"access_token": "teams.token", "expires_in": 3600})
        }
        "/v1.0/teams" => json!({"value": [{"id": TEAM, "displayName": "Finance"}]}),
        path if path == format!("{team}/channels") => json!({"value": [
            {"id": TEAMS_CHANNEL, "displayName": "Costs", "membershipType": "standard"}
        ]}),
        path if path == format!("{team}/installedApps") => {
            json!({"value": [{"id": "1", "teamsApp": {"externalId": "app-1"}}]})
        }
        path if path.starts_with("/v3/conversations/") => json!({"id": "activity-1"}),
        _ => {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"error": {"code": "NotFound", "message": "Not here."}})),
            )
                .into_response()
        }
    };
    axum::Json(answer).into_response()
}

async fn start_teams() -> Result<(Arc<FakeSlack>, String), AnyError> {
    let fake = Arc::new(FakeSlack::default());
    let url = serve(Router::new().fallback(teams).with_state(Arc::clone(&fake))).await?;
    Ok((fake, url))
}

// ---------------------------------------------------------------------------------------
// The project
// ---------------------------------------------------------------------------------------

/// The project's connection to a workspace, its token encrypted as the server keeps it.
async fn connect(
    service: &PgService,
    project: Uuid,
    (workspace, workspace_id, token): (&str, &str, &str),
    misc_data: Value,
) -> TestResult {
    let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
    let mut row: PgRow = Map::new();
    row.insert("projectId".to_string(), json!(project.to_string()));
    row.insert("workspaceType".to_string(), json!(workspace));
    row.insert("workspaceProjectId".to_string(), json!(workspace_id));
    row.insert("authToken".to_string(), json!(token));
    row.insert("miscData".to_string(), misc_data);
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(())
}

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

    let service = service_of(pool);
    connect(
        &service,
        project,
        ("Slack", "T0001", SLACK_TOKEN),
        json!({"botUserId": "UBOT", "teamName": "Acme"}),
    )
    .await?;

    seed_costs(clickhouse, project, account, weeks_of(sent_at)).await?;

    let outbox = Arc::new(Outbox::default());
    let mail = mail_through(&service, Arc::new(Keeping(Arc::clone(&outbox))));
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
        // No Microsoft Teams answers here.
        self.sender_with(clickhouse, slack_url, "http://127.0.0.1:9")
    }

    /// The sender, posting in the fake Slack at `slack_url` and the fake Microsoft Teams at
    /// `teams_url`.
    fn sender_with(
        &self,
        clickhouse: &ClickHouseClient,
        slack_url: &str,
        teams_url: &str,
    ) -> Result<ReportSender, AnyError> {
        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(teams_url.to_string());
        teams.graph_origin_override = Some(teams_url.to_string());
        let posts = WorkspaceBotPosts::new(self.pool.clone(), Arc::clone(&self.service))
            .with_slack_client(SlackClient::new(slack_url, false))
            .with_teams_client(teams)
            .with_teams_app(TeamsAppCredentials {
                client_id: Some("app-1".to_string()),
                client_secret: Some("secret".to_string()),
                tenant_id: Some("bot-tenant".to_string()),
            });
        let deps = self.deps(clickhouse).with_workspace_bot_posts(posts);
        Ok(ReportSender::from_executor_deps(&deps)?)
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
    let _ = UnreadableRows::that_nobody_reads(&pool).await?;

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
            "/conversations.members",
            "/conversations.join",
            "/chat.postMessage"
        ]
    );
    assert!(asked
        .iter()
        .all(|asked| asked.authorization == format!("Bearer {SLACK_TOKEN}")));
    let posted: Value = serde_json::from_str(&asked[3].body)?;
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
            {"who": "Costs", "reason": "not-posted", "detail": "This project is not connected to Microsoft Teams. Please ask a Project Admin to connect Microsoft Teams in Project Settings > Workspace > Microsoft Teams."}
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
        "it has moved to its next send"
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
        errors[2].starts_with("The report for its addresses and channels could not be read. "),
        "{errors:?}"
    );
    assert_eq!(
        result["skipped"],
        json!([{"who": "Sam Support", "reason": "may-not-read"}])
    );
    Ok(())
}

/// A report whose costs cannot be read is tried again every minute, until the next one is due.
/// That one says of the report before it that it was given up.
#[tokio::test]
async fn a_report_that_could_not_be_read_goes_out_later_or_is_said_to_be_given_up() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let w = world(&pool, &clickhouse, due()).await?;
    let (fake, slack_url) = start_slack().await?;
    let unreachable = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
    let (away, sender) = (
        w.sender(&unreachable, &slack_url)?,
        w.sender(&clickhouse, &slack_url)?,
    );

    // ClickHouse is away as the report falls due, and is back two minutes later.
    let now = due() + Duration::seconds(45);
    assert_eq!(send_due(&away, now, None).await?, 1);
    let (_, _, said) = w.sends().await?;
    assert_eq!(send_due(&away, now + Duration::minutes(1), None).await?, 1);
    let (_, last_sent, said_again) = w.sends().await?;
    assert_eq!((said, last_sent), (said_again, None));
    assert_eq!(w.outbox.count(), 0);
    let back = now + Duration::minutes(2);
    assert_eq!(send_due(&sender, back, None).await?, 1);

    // Everyone has the report of the week before it fell due, once.
    assert_eq!(w.outbox.count(), 3, "{:?}", w.outbox.0.lock());
    let [email] = w
        .outbox
        .to("vera@example.com")
        .try_into()
        .map_err(|_| "one email to Vera")?;
    let (_, csv) = attached_csv(&email)?;
    assert!(
        csv.contains(&csv_line(due(), EC2, "30", "20", "50")),
        "{csv}"
    );
    let posts = |fake: &FakeSlack| {
        let asked = fake.asked().into_iter();
        asked.filter(|one| one.path == "/chat.postMessage").count()
    };
    assert_eq!(posts(&fake), 1);
    let (next, last_sent, result) = w.sends().await?;
    assert_eq!(next, Some(at("2026-12-21T07:00:00Z")));
    assert_eq!(last_sent, Some(back));
    let result = result.ok_or("lastSendResult")?;
    assert_eq!(result["errors"], json!([]));
    assert_eq!(
        (&result["people"], &result["addresses"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(result["channels"], 1);
    assert_eq!(
        send_due(&sender, back + Duration::minutes(1), None).await?,
        0,
        "a report that is with everyone is not sent again"
    );

    // The next one could not be read for its whole week: the one after it says so.
    let next = at("2026-12-21T07:00:45Z");
    assert_eq!(send_due(&away, next, None).await?, 1);
    assert_eq!(w.outbox.count(), 3);
    let after = at("2026-12-28T07:00:45Z");
    assert_eq!(send_due(&sender, after, None).await?, 1);
    assert_eq!(w.outbox.count(), 6);
    let (_, last_sent, result) = w.sends().await?;
    assert_eq!(last_sent, Some(after));
    let result = result.ok_or("lastSendResult")?;
    assert_eq!(result["start"], "2026-12-21");
    assert_eq!(
        result["errors"],
        json!(["The report that was due on 2026-12-21 07:00 UTC did not reach everyone before this one was due."])
    );
    Ok(())
}

/// A run whose time is over leaves the rest to the next run, which sends it to nobody twice and
/// says what the first one could not do. A report that is switched off meanwhile is left alone.
#[tokio::test]
async fn a_report_whose_run_ended_halfway_is_gone_on_with() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let mut w = world(&pool, &clickhouse, due()).await?;
    let (fake, slack_url) = start_slack().await?;
    let (refused, time) = (Arc::new(Outbox::default()), JobDeadline::none());
    let transports = RefusedLast {
        outbox: Arc::clone(&w.outbox),
        refused: Arc::clone(&refused),
        time: time.clone(),
    };
    w.mail = mail_through(&w.service, Arc::new(transports));
    let sender = w.sender(&clickhouse, &slack_url)?;

    // The time is over with the address outside the project, before the channels.
    let now = due() + Duration::seconds(45);
    assert_eq!(send_due(&sender, now, Some(&time)).await?, 1);
    let sent_to = |outbox: &Outbox| -> Vec<String> {
        let kept = outbox.0.lock();
        kept.iter().map(|email| email.to.clone()).collect()
    };
    let everyone = ["vera@example.com", "will@example.com"];
    assert_eq!(sent_to(&w.outbox), everyone);
    assert_eq!(sent_to(&refused), ["finance@example.com"]);
    assert!(fake.asked().is_empty(), "nothing is posted yet");
    let (_, last_sent, first) = w.sends().await?;
    assert_eq!(last_sent, Some(now));
    let first = first.ok_or("lastSendResult")?;
    assert_eq!(
        (&first["people"], &first["channels"]),
        (&json!(2), &json!(0))
    );
    let errors: Vec<String> = serde_json::from_value(first["errors"].clone())?;
    let [error] = errors.as_slice() else {
        return Err(format!("one error, not {errors:?}").into());
    };
    assert!(error.starts_with("finance@example.com: "), "{error}");
    assert!(error.contains("No such mailbox."), "{error}");

    // The next run posts it, and sends it to nobody again.
    let later = now + Duration::minutes(1);
    assert_eq!(send_due(&sender, later, None).await?, 1);
    assert_eq!(sent_to(&w.outbox), everyone);
    assert_eq!(sent_to(&refused), ["finance@example.com"]);
    let asked = fake.asked();
    let posts = asked.iter().filter(|one| one.path == "/chat.postMessage");
    assert_eq!(posts.count(), 1);
    let (_, last_sent, whole) = w.sends().await?;
    assert_eq!(last_sent, Some(now), "it was first sent by the run before");
    let whole = whole.ok_or("lastSendResult")?;
    assert_eq!(
        (&whole["people"], &whole["channels"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(
        (&whole["addresses"], &whole["errors"]),
        (&json!(0), &json!([error]))
    );
    assert_eq!(send_due(&sender, later, None).await?, 0);

    // The next one ends halfway too, and is switched off before the run that would go on.
    let next = at("2026-12-21T07:00:45Z");
    let ended = JobDeadline::none();
    let transports = RefusedLast {
        outbox: Arc::clone(&w.outbox),
        refused: Arc::clone(&refused),
        time: ended.clone(),
    };
    w.mail = mail_through(&w.service, Arc::new(transports));
    let sender = w.sender(&clickhouse, &slack_url)?;
    assert_eq!(send_due(&sender, next, Some(&ended)).await?, 1);
    w.set(r#"UPDATE "CloudCostReport" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .await?;
    for minutes in [1, 2] {
        let later = next + Duration::minutes(minutes);
        assert_eq!(send_due(&sender, later, None).await?, 0);
    }
    assert_eq!(w.outbox.count(), 4);
    let asked = fake.asked();
    let posts = asked.iter().filter(|one| one.path == "/chat.postMessage");
    assert_eq!(posts.count(), 1);
    Ok(())
}

/// A report of another project that is due an hour before the one of [`world`], at 23:00 in New
/// York, and next on the last day a date can hold, once the email to its one reader is sent.
async fn report_that_ends_on_a_panic(pool: &PgPool) -> Result<Uuid, AnyError> {
    let (project, report) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Other', $2, 1)"#,
    )
    .bind(project)
    .bind(format!("other-{}", project.simple()))
    .execute(pool)
    .await?;
    let admins = team(pool, project, "Admins", "ProjectAdmin").await?;
    let bea = person(pool, project, admins, "Bea Admin", "bea@example.com").await?;
    let day = NaiveDate::from_ymd_opt(2026, 12, 13).ok_or("no such day")?;
    let first = at("2026-12-14T04:00:00Z");
    sqlx::query(
        r#"INSERT INTO "CloudCostReport" ("_id", "version", "projectId", "name", "isEnabled",
               "scope", "period", "recurringInterval", "sendFirstReportAt", "nextSendAt",
               "timezone", "emailAddresses", "outsideRecipientsSetByUserId", "isSentToGroupTeams")
           VALUES ($1, 1, $2, 'Once', TRUE, 'AllAccounts', 'LastWeek', $3, $4, $4,
               'America/New_York', $5, $6, FALSE)"#,
    )
    .bind(report)
    .bind(project)
    .bind(json!({
        "_type": "Recurring",
        "value": {"intervalType": "Day", "intervalCount": (NaiveDate::MAX - day).num_days()}
    }))
    .bind(first)
    .bind(json!([PANICS]))
    .bind(bea)
    .execute(pool)
    .await?;
    Ok(report)
}

#[tokio::test]
async fn a_report_that_ends_on_a_panic_holds_up_no_other_project() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let w = world(&pool, &clickhouse, due()).await?;
    let (_fake, slack_url) = start_slack().await?;
    let sender = w.sender(&clickhouse, &slack_url)?;
    let other = report_that_ends_on_a_panic(&pool).await?;

    let now = due() + Duration::seconds(45);
    let (sent, failed) = heard(send_due(&sender, now, None)).await;
    assert_eq!(sent?, 1);
    assert_eq!(w.outbox.count(), 3, "{:?}", w.outbox.0.lock());
    let (next, last_sent, _) = w.sends().await?;
    assert_eq!(next, Some(at("2026-12-21T07:00:00Z")));
    assert_eq!(last_sent, Some(now));

    // The other one's run says so, and it is due no more before the calendar ends.
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].count, 1);
    assert!(failed[0].first_error.contains("no such sum"), "{failed:?}");
    let next = r#"SELECT "nextSendAt" FROM "CloudCostReport" WHERE "_id" = $1"#;
    let next: DateTime<Utc> = sqlx::query_scalar(next)
        .bind(other)
        .fetch_one(&pool)
        .await?;
    assert_eq!(next, ou_tz::latest());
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

/// A report's Microsoft Teams channels get a card with its figures and a button that opens
/// Costs, as the project's bot, in the team the report names - looked up again when the
/// connection does not hold it. A team nobody has skips its channels, and says so; a private
/// Slack channel the bot is in is posted in, though the bot could not join it.
#[tokio::test]
async fn a_report_is_posted_in_its_teams_channels_and_in_a_private_slack_channel() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let w = world(&pool, &clickhouse, due()).await?;
    let (slack, slack_url) = start_slack().await?;
    let (teams, teams_url) = start_teams().await?;
    // Its teams were read before Finance was made.
    connect(
        &w.service,
        w.project,
        ("MicrosoftTeams", "tenant-1", "teams-token"),
        json!({
            "botId": "app-1",
            "availableTeams": {"sales": {"id": "22222222-2222-2222-2222-222222222222", "name": "Sales"}},
            "installedTeams": {"19:finance": {
                "graphTeamId": TEAM, "teamsThreadId": "19:finance", "name": "Finance", "serviceUrl": teams_url
            }}
        }),
    )
    .await?;
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken" SET "miscData" = "miscData" || $2
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(w.project)
    .bind(json!({"channelCache": {"finance-private": {"id": "GPRIV", "name": "finance-private"}}}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "CloudCostReport" SET "slackChannelNames" = $2, "microsoftTeamsChannelNames" = $3
           WHERE "_id" = $1"#,
    )
    .bind(w.report)
    .bind(json!(["#finance-private"]))
    .bind(json!(["Costs", "Nowhere"]))
    .execute(&pool)
    .await?;

    let sender = w.sender_with(&clickhouse, &slack_url, &teams_url)?;
    let now = due() + Duration::seconds(45);
    assert_eq!(send_due(&sender, now, None).await?, 1);

    let asked = slack.asked();
    let paths: Vec<&str> = asked.iter().map(|asked| asked.path.as_str()).collect();
    assert_eq!(paths, ["/conversations.members", "/chat.postMessage"]);
    assert!(asked[1].body.contains("GPRIV"), "{}", asked[1].body);

    let cards: Vec<Asked> = teams
        .asked()
        .into_iter()
        .filter(|asked| asked.path.starts_with("/v3/conversations/"))
        .collect();
    let [card] = cards.as_slice() else {
        return Err(format!("one card, not {cards:?}").into());
    };
    assert_eq!(
        card.path,
        "/v3/conversations/19%3Acosts%40thread.tacv2/activities"
    );
    assert_eq!(card.authorization, "Bearer teams.token");
    let activity: Value = serde_json::from_str(&card.body)?;
    let card = &activity["attachments"][0]["content"];
    assert_eq!(card["body"][0]["text"], json!(REPORT_NAME));
    let lines = card["body"][1]["text"].as_str().unwrap_or_default();
    assert!(lines.contains("$40.00"), "{card}");
    let button = &card["actions"][0];
    assert_eq!(button["type"], "Action.OpenUrl");
    let url = button["url"].as_str().unwrap_or_default();
    assert!(
        url.contains(&format!("{}/cloud/costs", w.project)),
        "{card}"
    );
    let (_, _, result) = w.sends().await?;
    let result = result.ok_or("lastSendResult")?;
    assert_eq!(result["channels"], 2);
    assert_eq!(result["errors"], json!([]));
    assert_eq!(
        result["skipped"][1],
        json!({"who": "Nowhere", "reason": "not-posted", "detail": "Channel \"Nowhere\" was not found in this Microsoft Teams team. It may have been renamed or deleted."})
    );

    // A team nobody has: each of its channels is skipped, and nothing is posted.
    w.set(r#"UPDATE "CloudCostReport" SET "microsoftTeamsTeamName" = 'Treasury', "nextSendAt" = '2026-12-21T07:00:00Z' WHERE "_id" = $1"#)
        .await?;
    let next = at("2026-12-21T07:00:45Z");
    assert_eq!(send_due(&sender, next, None).await?, 1);
    let posted = teams.asked();
    let posted = posted.iter().filter(|asked| asked.path.starts_with("/v3/"));
    assert_eq!(posted.count(), 1);
    let (_, _, result) = w.sends().await?;
    let result = result.ok_or("lastSendResult")?;
    let detail = "The Microsoft Teams team \"Treasury\" was not found. Edit the report and pick its team from the list.";
    let skipped = result["skipped"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        skipped.get(1..).unwrap_or_default(),
        [
            json!({"who": "Costs", "reason": "teams-team-unknown", "detail": detail}),
            json!({"who": "Nowhere", "reason": "teams-team-unknown", "detail": detail}),
        ],
        "{result}"
    );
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

/// #14600: A role limited to labels previews a cost report with only the costs of the accounts
/// carrying those labels.
#[tokio::test]
async fn a_label_limited_role_previews_the_costs_of_accounts_carrying_its_labels() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let now = Utc::now();
    let w = world(&pool, &clickhouse, now).await?;

    // Label the existing Prod account ($40 this week, $30 before), and add a second account
    // without the label ($100 this week) that must stay hidden from the prod-labelled role.
    let prod_label = Uuid::new_v4();
    let staging_account = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'prod', 'prod', '#111111', NOW(), NOW())"#,
    )
    .bind(prod_label)
    .bind(w.project)
    .execute(&pool)
    .await?;
    let prod_account: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "CloudAccount" WHERE "projectId" = $1 AND "name" = 'Prod'"#,
    )
    .bind(w.project)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "CloudAccountLabel" ("cloudAccountId", "labelId") VALUES ($1, $2)"#)
        .bind(prod_account)
        .bind(prod_label)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "accountId", "provider", "costSummary", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Staging', '222222222222', 'aws', $3, NOW(), NOW())"#,
    )
    .bind(staging_account)
    .bind(w.project)
    .bind(json!({"currency": "USD", "monthToDate": 100}))
    .execute(&pool)
    .await?;
    let (week, _) = weeks_of(now);
    let extra = format!(
        "{}\n",
        cost_row(
            w.project,
            staging_account,
            week.start + Duration::days(1),
            S3,
            100.0
        )
    );
    clickhouse
        .insert_json_each_row_bytes("CloudCostV1", extra.as_bytes())
        .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(SIGNING));
    resolver.add_project(ProjectAuthState {
        project_id: w.project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let scoped_user = Uuid::new_v4();
    resolver.set_user_global_permissions(
        scoped_user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![w.project.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        scoped_user.to_string(),
        w.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "CloudViewer".to_string(),
                label_ids: vec![prod_label.to_string()],
                is_block_permission: false,
                scope: Some(PermissionScope::Labels),
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: scoped_user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let auth = format!("Bearer {token}");

    let router = routes(Arc::new(ReportRoutesState {
        auth: resolver,
        reader: ReportReader::new(
            pool.clone(),
            clickhouse.clone(),
            "https://oneuptime.example.com/dashboard",
        ),
        mail: Arc::clone(&w.mail),
        products: Arc::new(ServerProducts::new(Arc::clone(&w.service), "", false)),
    }));
    let preview = format!("/cloud-cost-report/{}/preview", w.report);
    let (status, content) = post(&router, &preview, &auth, w.project).await?;
    assert_eq!(status, StatusCode::OK, "{content}");
    assert_eq!(content["section"]["total"], 40.0, "{content}");
    assert_eq!(content["section"]["previousTotal"], 30.0, "{content}");
    Ok(())
}

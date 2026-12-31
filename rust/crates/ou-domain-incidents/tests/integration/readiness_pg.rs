//! `OnCallDutyPolicy:WeeklyReadinessDigest` as the server runs it, over Node's tables: the
//! owners of a project are emailed who is on call and cannot be paged as its policies assume,
//! and why, in the words the Readiness page says it in; and nothing once nobody is. A custom
//! channel reaches somebody only while the license includes custom channels. And the reminder an
//! administrator sends people to finish their own setup, and what one reads before removing
//! somebody's method, which is what the Readiness page says once it is gone.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{
    DbError, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{CoreDomainConfig, CoreDomainState};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::readiness::digest::{
    run_weekly_readiness_digest, WEEKLY_READINESS_DIGEST,
};
use ou_domain_incidents::readiness::{
    assess, of_member, summary, DomainPagingMethods, PersonReadiness, ReachedVia, ReadinessFacts,
    Status,
};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ProjectReadinessSettings, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock, UserReadinessProfile,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::paging_methods::{MethodsLeft, PagingMethods};
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The emails the job sent, as the mail server would have received them.
#[derive(Debug, Clone, Default)]
struct Mailbox(Arc<Mutex<Vec<EmailMessage>>>);

#[async_trait]
impl MailTransport for Mailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Mailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// Somebody with no way to be paged at all, and the address of their account.
pub(crate) fn without_a_method(user: Uuid, email: &str) -> PersonReadiness {
    let facts = ReadinessFacts {
        profile: UserReadinessProfile {
            user_id: user.to_string(),
            user_email: email.to_string(),
            ..UserReadinessProfile::default()
        },
        ..ReadinessFacts::default()
    };
    let settings = ProjectReadinessSettings::default();
    assess(&facts, &settings, Vec::new(), Vec::new())
}

fn service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

fn mail_service(service: &Arc<PgService>, mailbox: &Mailbox) -> Arc<MailService> {
    Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(service))),
        Arc::new(mailbox.clone()),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ))
}

fn deps(pool: &PgPool, mailbox: &Mailbox) -> ExecutorDeps {
    let service = service(pool);
    let mail = mail_service(&service, mailbox);
    ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(Arc::new(EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "app.example.com"),
    ])))
    .with_mail_service(mail)
}

/// An Enterprise server whose license includes custom channels.
#[derive(Debug)]
pub(crate) struct CustomChannelsLicensed;

impl EnterpriseFeatures for CustomChannelsLicensed {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == "custom-notification-channels"
    }
}

/// The server's email server, which the digest goes out through.
async fn email_server(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local',
               "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

/// The jobs of on-call policies, as a server with `deps` runs them.
fn jobs(deps: &ExecutorDeps) -> DomainExecutorRegistry {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_incidents::register_executors(&mut registry, deps);
    registry
}

/// Runs the digest job as the worker does, with `deps`, and what it leaves to be told once. What
/// each that failed says.
async fn run_digest(deps: &ExecutorDeps) -> TestResult<Vec<String>> {
    let registry = jobs(deps);
    let spec = find_job_spec(WEEKLY_READINESS_DIGEST, false).ok_or("the job's spec")?;
    let context = WorkerJobContext::new(
        WEEKLY_READINESS_DIGEST,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    registry.resolve(spec).execute(spec, &context).await?;
    Ok(run_owed_notices(&registry, &deps.pool).await?)
}

/// A project, with one severity and one policy of one level.
pub(crate) struct Project {
    pub(crate) pool: PgPool,
    pub(crate) id: Uuid,
    pub(crate) policy: Uuid,
    rule: Uuid,
    pub(crate) severity: Uuid,
    team: Uuid,
}

impl Project {
    /// A row of `table`, of the project.
    pub(crate) async fn row(&self, table: &str, data: Value) -> TestResult<Uuid> {
        let mut data = data;
        data["projectId"] = json!(self.id);
        written(&self.pool, table, data).await
    }

    /// A member, or somebody only invited.
    pub(crate) async fn person(&self, name: &str, has_joined: bool) -> TestResult<Uuid> {
        let user = self.account(name).await?;
        let membership = json!({
            "teamId": self.team, "userId": user, "hasAcceptedInvitation": has_joined,
        });
        self.row("TeamMember", membership).await?;
        Ok(user)
    }

    /// Makes these people the project's owners.
    async fn owned_by(&self, names: &[&str]) -> TestResult {
        let team = json!({ "name": "Owners", "slug": "owners" });
        let owners = self.row("Team", team).await?;
        let owns = json!({ "teamId": owners, "permission": "ProjectOwner", "scope": "All" });
        self.row("TeamPermission", owns).await?;
        for name in names {
            let owner = self.account(name).await?;
            let member =
                json!({ "teamId": owners, "userId": owner, "hasAcceptedInvitation": true });
            self.row("TeamMember", member).await?;
        }
        Ok(())
    }

    async fn account(&self, name: &str) -> TestResult<Uuid> {
        let email = format!("{}@acme.test", name.to_lowercase());
        let user = json!({ "name": name, "email": email, "slug": name.to_lowercase() });
        written(&self.pool, "User", user).await
    }

    /// Names `user` on the policy's level.
    pub(crate) async fn on_call(&self, user: Uuid) -> TestResult {
        let named = json!({
            "onCallDutyPolicyId": self.policy,
            "onCallDutyPolicyEscalationRuleId": self.rule,
            "userId": user,
        });
        self.row("OnCallDutyPolicyEscalationRuleUser", named)
            .await?;
        Ok(())
    }

    /// Rules of `user` by an address of theirs for every kind of page the severity brings.
    async fn covered(&self, user: Uuid, email: Uuid) -> TestResult {
        self.covered_by(user, "userEmailId", email).await
    }

    /// Rules of `user` for every kind of page the severity brings, by the method that `column`
    /// names.
    async fn covered_by(&self, user: Uuid, column: &str, method: Uuid) -> TestResult {
        for rule_type in [
            "When incident on-call policy is executed",
            "When incident episode on-call policy is executed",
        ] {
            let rule = json!({
                "userId": user, "ruleType": rule_type, "incidentSeverityId": self.severity,
                column: method, "notifyAfterMinutes": 0,
            });
            self.row("UserNotificationRule", rule).await?;
        }
        Ok(())
    }

    pub(crate) async fn email(&self, user: Uuid, address: &str) -> TestResult<Uuid> {
        let method = json!({
            "userId": user, "email": address, "isVerified": true, "verificationCode": "0",
        });
        self.row("UserEmail", method).await
    }

    /// A phone number of `user`, in the table of its channel.
    pub(crate) async fn number(&self, user: Uuid, table: &str) -> TestResult<Uuid> {
        let method = json!({
            "userId": user, "phone": "+14155554821", "isVerified": true, "verificationCode": "0",
        });
        self.row(table, method).await
    }

    /// Three pages to the method of `user` that `column` names, and what its provider reported
    /// of each.
    pub(crate) async fn not_delivered(
        &self,
        user: Uuid,
        column: &str,
        method: Uuid,
        report: &str,
    ) -> TestResult<Vec<Uuid>> {
        let run = json!({
            "onCallDutyPolicyId": self.policy, "status": "Completed",
            "statusMessage": "Done", "userNotificationEventType": "Incident Created",
        });
        let run = self.row("OnCallDutyPolicyExecutionLog", run).await?;
        // The step of the run that paged them, as the run writes one for each.
        let step = json!({
            "onCallDutyPolicyExecutionLogId": run, "status": "Executing",
            "statusMessage": "Paging", "userNotificationEventType": "Incident Created",
        });
        let step = self
            .row("OnCallDutyPolicyExecutionLogTimeline", step)
            .await?;
        let page = json!({
            "userId": user, "onCallDutyPolicyExecutionLogId": run,
            "onCallDutyPolicyExecutionLogTimelineId": step, "status": "Completed",
            "statusMessage": "Done", "userNotificationEventType": "Incident Created",
        });
        let page = self.row("UserOnCallLog", page).await?;
        let mut sent = Vec::new();
        for _ in 0..3 {
            let notification = json!({
                "userId": user, "userNotificationLogId": page, column: method,
                "onCallDutyPolicyExecutionLogId": run,
                "onCallDutyPolicyExecutionLogTimelineId": step, "status": "Error",
                "statusMessage": report, "userNotificationEventType": "Incident Created",
            });
            sent.push(self.row("UserOnCallLogTimeline", notification).await?);
        }
        Ok(sent)
    }
}

/// What the recipient's mail server answers for a mailbox that is gone.
pub(crate) const BOUNCED: &str =
    "Delivery status: Bounced. Provider error code: 5.1.1. Provider error: 550 5.1.1 No such user.";

/// What Twilio reports of an SMS to a phone that is off.
const OUT_OF_REACH: &str =
    "Delivery status: Undelivered. Message ID: SM1. Provider error code: 30003.";

/// A row of `table` written as it is, with the defaults of the columns it leaves out.
pub(crate) async fn written(pool: &PgPool, table: &str, mut data: Value) -> TestResult<Uuid> {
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

pub(crate) async fn project(pool: &PgPool) -> TestResult<Project> {
    let acme = json!({
        "name": "Acme", "slug": "acme", "enableSmsNotifications": false,
        "enableCallNotifications": true,
    });
    let id = written(pool, "Project", acme).await?;
    let mut project = Project {
        pool: pool.clone(),
        id,
        policy: Uuid::nil(),
        rule: Uuid::nil(),
        severity: Uuid::nil(),
        team: Uuid::nil(),
    };
    project.team = project
        .row(
            "Team",
            json!({ "name": "Responders", "slug": "responders" }),
        )
        .await?;
    project.severity = project
        .row(
            "IncidentSeverity",
            json!({ "name": "Critical", "slug": "critical", "color": "#ef4444", "order": 1 }),
        )
        .await?;
    project.policy = project
        .row(
            "OnCallDutyPolicy",
            json!({ "name": "Payments", "slug": "payments" }),
        )
        .await?;
    project.rule = project
        .row(
            "OnCallDutyPolicyEscalationRule",
            json!({ "onCallDutyPolicyId": project.policy, "name": "Level 1", "order": 1 }),
        )
        .await?;
    Ok(project)
}

#[tokio::test]
async fn owners_are_told_who_on_call_cannot_be_paged_and_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let owners = project
        .row("Team", json!({ "name": "Owners", "slug": "owners" }))
        .await?;
    project
        .row(
            "TeamPermission",
            json!({ "teamId": owners, "permission": "ProjectOwner", "scope": "All" }),
        )
        .await?;
    let olga = project.account("Olga").await?;
    project
        .row(
            "TeamMember",
            json!({ "teamId": owners, "userId": olga, "hasAcceptedInvitation": true }),
        )
        .await?;

    // Ada is paged as she asked to be. Bo has no rule, Cy's one method is on a channel the
    // project has off, Di left, Ed has not joined, and Fi's address bounces though her phone
    // is called.
    let ada = project.person("Ada", true).await?;
    project
        .covered(ada, project.email(ada, "ada@pager.test").await?)
        .await?;
    let bo = project.person("Bo", true).await?;
    project.email(bo, "bo@pager.test").await?;
    let cy = project.person("Cy", true).await?;
    project.number(cy, "UserSMS").await?;
    let di = project.account("Di").await?;
    project.email(di, "di@pager.test").await?;
    let ed = project.person("Ed", false).await?;
    let fi = project.person("Fi", true).await?;
    project.number(fi, "UserCall").await?;
    let address = project.email(fi, "fi@gone.test").await?;
    project.covered(fi, address).await?;
    for user in [ada, bo, cy, di, ed, fi] {
        project.on_call(user).await?;
    }
    let bounced = project
        .not_delivered(fi, "userEmailId", address, BOUNCED)
        .await?;
    // Somebody on no policy is nobody's business here, whatever they set up.
    let gus = project.person("Gus", true).await?;

    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let project_id = project.id.to_string();
    let policy = project.policy.to_string();
    let now = Utc::now();
    let readiness = summary(&store, &project_id, Some(&policy), now).await?;
    let said: Vec<(&str, Status, Vec<&str>)> = readiness
        .people
        .iter()
        .map(|person| {
            let reasons = person.reasons.iter().map(String::as_str).collect();
            (person.user_name.as_str(), person.status, reasons)
        })
        .collect();
    assert_eq!(
        said,
        [
            (
                "Cy",
                Status::NotReachable,
                vec![
                    "No usable notification method - cannot be paged",
                    "Every method they have verified is on SMS, and this project has that channel switched off - a Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels",
                ],
            ),
            (
                "Di",
                Status::NotReachable,
                vec![
                    "No longer a member of this project - cannot be paged",
                    "Remove them from this policy's escalation rules, schedules and overrides, or invite them back to the project",
                ],
            ),
            (
                "ed@acme.test",
                Status::NotReachable,
                vec![
                    "Has not accepted the invitation to this project - cannot be paged",
                    "Ask them to accept their invitation, or remove them from this policy's escalation rules, schedules and overrides",
                ],
            ),
            (
                "Bo",
                Status::PartiallyReady,
                vec![
                    "No rules for Critical incidents - pages fall back to Email",
                    "No rules for Critical incident episodes - pages fall back to Email",
                ],
            ),
            (
                "Fi",
                Status::PartiallyReady,
                vec!["The last 3 emails to f•••@gone.test were not delivered (SMTP error 550 5.1.1: The mailbox does not exist)"],
            ),
            ("Ada", Status::Ready, Vec::new()),
        ]
    );
    let of = |user: Uuid| {
        let user = user.to_string();
        let (store, project_id) = (&store, &project_id);
        async move { of_member(store, project_id, &user, now).await }
    };
    assert!(of(di).await?.is_none());
    assert!(of(gus)
        .await?
        .is_some_and(|gus| gus.status == Status::NotReachable && gus.reached_via.is_empty()));

    email_server(&pool).await?;
    let mailbox = Mailbox::default();
    let deps = deps(&pool, &mailbox);
    let registry = jobs(&deps);
    let spec = find_job_spec(WEEKLY_READINESS_DIGEST, false).ok_or("the job's spec")?;
    assert!(registry.runs(spec));
    let context = WorkerJobContext::new(
        WEEKLY_READINESS_DIGEST,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    registry.resolve(spec).execute(spec, &context).await?;
    assert!(run_owed_notices(&registry, &pool).await?.is_empty());
    let sent = std::mem::take(&mut *mailbox.0.lock());
    let sent: Vec<(&str, &str, &str)> = sent
        .iter()
        .map(|email| {
            (
                email.to.as_str(),
                email.subject.as_str(),
                email.html.as_str(),
            )
        })
        .collect();
    let [(to, subject, html)] = sent.as_slice() else {
        return Err(format!("one email, to the owner: {sent:?}").into());
    };
    assert_eq!(*to, "olga@acme.test");
    assert_eq!(
        *subject,
        "[Action Required] 3 on-call responders in Acme cannot be paged"
    );
    let link = format!("https://app.example.com/dashboard/{project_id}/on-call-duty/readiness");
    for part in [
        "<b>Cannot be paged at all (3)</b>",
        "<b>Cy</b> (cy@acme.test) &mdash; No usable notification method - cannot be paged;",
        "<b>Reachable, but with gaps (1)</b>",
        "<b>Reachable, but their last pages were not delivered (1)</b>",
        &link,
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }
    assert!(!html.contains("Ada") && !html.contains("Gus"), "{html}");

    // Everybody can be paged: no email.
    sqlx::query(r#"DELETE FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "userId" <> ALL($1)"#)
        .bind([ada, fi])
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "UserOnCallLogTimeline" SET "status" = 'Sent' WHERE "_id" = $1"#)
        .bind(bounced[2])
        .execute(&pool)
        .await?;
    registry.resolve(spec).execute(spec, &context).await?;
    assert!(run_owed_notices(&registry, &pool).await?.is_empty());
    assert!(mailbox.0.lock().is_empty());
    Ok(())
}

/// Whoever covers for somebody is checked for each policy whose pages come to them: one who covers
/// on a schedule for every policy that pages it, whichever they are, one who covers on a policy for
/// that one, and one who covers everywhere for all. Not once the cover is over (#16273).
#[tokio::test]
async fn whoever_covers_is_checked_for_the_policies_whose_pages_they_take() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let named = |name: &str| json!({ "name": name, "slug": name.to_lowercase() });
    let schedule = "OnCallDutyPolicySchedule";
    let nights = project.row(schedule, named("Nights")).await?;
    let weekends = project.row(schedule, named("Weekends")).await?;
    let search = project.row("OnCallDutyPolicy", named("Search")).await?;
    let pages = async |policy: Uuid, rule: Uuid, schedule: Uuid| -> TestResult {
        let attached = json!({
            "onCallDutyPolicyId": policy,
            "onCallDutyPolicyEscalationRuleId": rule,
            "onCallDutyPolicyScheduleId": schedule,
        });
        let table = "OnCallDutyPolicyEscalationRuleSchedule";
        project.row(table, attached).await?;
        Ok(())
    };
    pages(project.policy, project.rule, nights).await?;
    let level = json!({ "onCallDutyPolicyId": search, "name": "Level 1", "order": 1 });
    let of_search = project.row("OnCallDutyPolicyEscalationRule", level).await?;

    let away = project.person("Away", true).await?;
    let now = Utc::now();
    for (name, scope, until) in [
        ("Everywhere", None, 1),
        ("Nights", Some(("onCallDutyPolicyScheduleId", nights)), 1),
        ("Over", Some(("onCallDutyPolicyScheduleId", nights)), -1),
        ("Search", Some(("onCallDutyPolicyId", search)), 1),
        (
            "Weekends",
            Some(("onCallDutyPolicyScheduleId", weekends)),
            1,
        ),
    ] {
        let cover = project.person(name, true).await?;
        let mut data = json!({
            "overrideUserId": away,
            "routeAlertsToUserId": cover,
            "startsAt": now - ChronoDuration::days(2),
            "endsAt": now + ChronoDuration::days(until),
        });
        if let Some((column, id)) = scope {
            data[column] = json!(id);
        }
        project.row("OnCallDutyPolicyUserOverride", data).await?;
    }

    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let project_id = project.id.to_string();
    let checked = async |policy: Option<Uuid>| -> TestResult<Vec<String>> {
        let policy = policy.map(|policy| policy.to_string());
        let checked = summary(&store, &project_id, policy.as_deref(), now).await?;
        let people = checked.people.into_iter().map(|person| {
            assert_eq!(person.reached_via, [ReachedVia::Override]);
            person.user_name
        });
        Ok(people.collect())
    };
    assert_eq!(
        checked(Some(project.policy)).await?,
        ["Everywhere", "Nights"]
    );
    assert_eq!(checked(Some(search)).await?, ["Everywhere", "Search"]);
    // Nights is on Search too from now on, and the cover on it with it.
    pages(search, of_search, nights).await?;
    assert_eq!(
        checked(Some(search)).await?,
        ["Everywhere", "Nights", "Search"]
    );
    // No policy pages Weekends: nobody is paged for covering there.
    assert_eq!(checked(None).await?, ["Everywhere", "Nights", "Search"]);
    Ok(())
}

/// An owner whom the weekly email could not reach has it from the next run, and nobody has it
/// twice in a week, also when the weekly job runs again. Once everybody can be paged, whoever it
/// did not reach is not told late.
#[tokio::test]
async fn an_owner_whom_the_weekly_email_did_not_reach_is_emailed_by_a_later_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    project.owned_by(&["Olga", "Omar"]).await?;
    let cy = project.person("Cy", true).await?;
    project.on_call(cy).await?;
    let mail = TestMail::default();
    let deps = deps(&pool, &Mailbox::default()).with_mail_service(mail.service(service(&pool)));
    let said = "[Action Required] 1 on-call responder in Acme cannot be paged";
    let emailed = |names: &[&str]| -> Vec<(String, String)> {
        let of = |name: &&str| (format!("{name}@acme.test"), said.to_string());
        names.iter().map(of).collect()
    };

    mail.refuse_address("omar@acme.test");
    assert_eq!(run_digest(&deps).await?.len(), 1);
    assert_eq!(mail.taken(), emailed(&["olga"]));
    mail.take_every_address();
    assert!(run_digest(&deps).await?.is_empty());
    assert_eq!(mail.taken(), emailed(&["olga", "omar"]));
    assert!(run_digest(&deps).await?.is_empty());
    assert_eq!(mail.taken().len(), 2);

    // The next week, neither can be emailed before Cy is on no policy any more.
    let next_week = Utc::now() + ChronoDuration::days(7);
    let owed = run_weekly_readiness_digest(&deps, &JobDeadline::none(), next_week).await?;
    assert_eq!(owed, 1);
    let jobs = jobs(&deps);
    mail.refuse_address("olga@acme.test");
    mail.refuse_address("omar@acme.test");
    assert_eq!(run_owed_notices(&jobs, &pool).await?.len(), 1);
    sqlx::query(r#"DELETE FROM "OnCallDutyPolicyEscalationRuleUser""#)
        .execute(&pool)
        .await?;
    mail.take_every_address();
    assert!(run_owed_notices(&jobs, &pool).await?.is_empty());
    assert_eq!(mail.taken().len(), 2);
    Ok(())
}

/// A rule covers a severity only while its method can be used: one by a channel that the project
/// has off, or to a phone that receives no more, does not. What says so names the channel and who
/// can turn it on. Beside a rule that works it changes nothing.
#[tokio::test]
async fn a_rule_covers_a_severity_only_while_its_method_can_be_used() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let owners = project
        .row("Team", json!({ "name": "Owners", "slug": "owners" }))
        .await?;
    let owns = json!({ "teamId": owners, "permission": "ProjectOwner", "scope": "All" });
    project.row("TeamPermission", owns).await?;
    let olga = project.account("Olga").await?;
    let owner = json!({ "teamId": owners, "userId": olga, "hasAcceptedInvitation": true });
    project.row("TeamMember", owner).await?;

    // Ada's rules go to a number, while the project has SMS off, and Bo's to a phone that
    // receives no more. Cy has both and an address. Each verified an address.
    let ada = project.person("Ada", true).await?;
    let bo = project.person("Bo", true).await?;
    let cy = project.person("Cy", true).await?;
    for user in [ada, bo, cy] {
        let address = project.email(user, &format!("{user}@pager.test")).await?;
        if user != bo {
            let number = project.number(user, "UserSMS").await?;
            project.covered_by(user, "userSmsId", number).await?;
        }
        if user != ada {
            let phone = json!({
                "userId": user, "deviceToken": format!("phone-{user}"), "deviceType": "iOS",
                "deviceName": "Phone", "isVerified": false,
            });
            let phone = project.row("UserPush", phone).await?;
            project.covered_by(user, "userPushId", phone).await?;
        }
        if user == cy {
            project.covered(user, address).await?;
        }
        project.on_call(user).await?;
    }

    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let project_id = project.id.to_string();
    let readiness = summary(&store, &project_id, None, Utc::now()).await?;
    let who = "a Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels";
    let sms_is_off = format!("This project has SMS switched off - {who}");
    let of_ada = [
        sms_is_off.as_str(),
        "Every rule for Critical incidents goes to SMS, which is switched off - pages fall back to Email",
        "Every rule for Critical incident episodes goes to SMS, which is switched off - pages fall back to Email",
    ];
    let of_bo = [
        "Every rule for Critical incidents goes to a push device that no longer receives notifications - pages fall back to Email",
        "Every rule for Critical incident episodes goes to a push device that no longer receives notifications - pages fall back to Email",
        "A push device no longer receives notifications - register it again from the mobile app or browser it belongs to",
    ];
    let said: Vec<(&str, Status, Vec<&str>)> = readiness
        .people
        .iter()
        .map(|person| {
            let reasons = person.reasons.iter().map(String::as_str).collect();
            (person.user_name.as_str(), person.status, reasons)
        })
        .collect();
    assert_eq!(
        said,
        [
            ("Ada", Status::PartiallyReady, of_ada.to_vec()),
            ("Bo", Status::PartiallyReady, of_bo.to_vec()),
            ("Cy", Status::Ready, Vec::new()),
        ]
    );
    let cells: Vec<Value> = readiness
        .people
        .iter()
        .filter_map(|person| person.coverage.first())
        .map(|cell| json!(cell))
        .collect();
    let cell = |more: Value| {
        let mut cell = json!({
            "ruleType": "When incident on-call policy is executed",
            "severityId": project.severity, "severityName": "Critical",
            "hasRule": false, "isOptOut": false,
        });
        if let (Some(cell), Value::Object(more)) = (cell.as_object_mut(), more) {
            cell.extend(more);
        }
        cell
    };
    assert_eq!(
        cells,
        [
            cell(json!({ "hasUnusableRule": true, "channelsOff": ["SMS"] })),
            cell(json!({ "hasUnusableRule": true })),
            cell(json!({ "hasRule": true })),
        ]
    );

    // The owner's weekly email says the same of them.
    email_server(&pool).await?;
    let mailbox = Mailbox::default();
    assert!(run_digest(&deps(&pool, &mailbox)).await?.is_empty());
    let sent = std::mem::take(&mut *mailbox.0.lock());
    let [email] = sent.as_slice() else {
        return Err(format!("one email, to the owner: {sent:?}").into());
    };
    let html = email.html.replace("&gt;", ">");
    for part in [
        "<b>Reachable, but with gaps (2)</b>",
        "These people have no notification rule that works for some of what could page them.",
        of_ada[0],
        of_ada[1],
        of_bo[0],
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }
    assert!(!html.contains("cy@acme.test"), "{html}");

    // With SMS on, Ada's rules reach her.
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = true"#)
        .execute(&pool)
        .await?;
    let ada = of_member(&store, &project_id, &ada.to_string(), Utc::now()).await?;
    assert_eq!(ada.map(|ada| ada.status), Some(Status::Ready));
    Ok(())
}

/// Somebody on call whose only way to be reached is a custom channel: reachable while the license
/// includes custom channels, and otherwise not - on the Readiness page and in the weekly digest,
/// as no page reaches the channel then (Node's `OnCallReadinessService.loadCustomChannels`,
/// through `getChannelsThatAreOn`, which read none while custom channels were not active).
#[tokio::test]
async fn a_custom_channel_reaches_somebody_only_while_the_license_includes_custom_channels(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let owners = project
        .row("Team", json!({ "name": "Owners", "slug": "owners" }))
        .await?;
    project
        .row(
            "TeamPermission",
            json!({ "teamId": owners, "permission": "ProjectOwner", "scope": "All" }),
        )
        .await?;
    let olga = project.account("Olga").await?;
    project
        .row(
            "TeamMember",
            json!({ "teamId": owners, "userId": olga, "hasAcceptedInvitation": true }),
        )
        .await?;
    email_server(&pool).await?;

    // The server's admin set up a channel that pages everyone; Cy has nothing else, and pages
    // for the severity go to it by her rules.
    let relay = written(
        &pool,
        "CustomNotificationChannel",
        json!({
            "name": "Ops Relay", "secret": "relay-secret", "webhookUrl": "https://relay.acme.test/page",
            "isEnabled": true, "pageEveryoneByDefault": true,
        }),
    )
    .await?;
    let cy = project.person("Cy", true).await?;
    for rule_type in [
        "When incident on-call policy is executed",
        "When incident episode on-call policy is executed",
    ] {
        let rule = json!({
            "userId": cy, "ruleType": rule_type, "incidentSeverityId": project.severity,
            "customNotificationChannelId": relay, "notifyAfterMinutes": 0,
        });
        project.row("UserNotificationRule", rule).await?;
    }
    project.on_call(cy).await?;

    let project_id = project.id.to_string();
    let policy = project.policy.to_string();
    let now = Utc::now();
    let said = |readiness: &ou_domain_incidents::readiness::ReadinessSummary| {
        readiness
            .people
            .iter()
            .map(|person| {
                let methods: Vec<String> = person
                    .methods
                    .iter()
                    .map(|method| format!("{} {}", method.method_type, method.masked_identifier))
                    .collect();
                (
                    person.user_name.clone(),
                    person.status,
                    methods,
                    person.reasons.clone(),
                )
            })
            .collect::<Vec<_>>()
    };

    // Licensed: the channel reaches her.
    let licensed = PgOnCallStore::new(pool.clone(), String::new(), None)
        .with_enterprise_features(Arc::new(CustomChannelsLicensed));
    let readiness = summary(&licensed, &project_id, Some(&policy), now).await?;
    assert_eq!(
        said(&readiness),
        [(
            "Cy".to_string(),
            Status::Ready,
            vec!["Custom Channel Ops Relay".to_string()],
            Vec::<String>::new(),
        )]
    );

    // Without a license that includes custom channels - and on the Community Edition, the
    // store's own answer - nothing reaches her.
    let unlicensed = PgOnCallStore::new(pool.clone(), String::new(), None);
    let readiness = summary(&unlicensed, &project_id, Some(&policy), now).await?;
    assert_eq!(
        said(&readiness),
        [(
            "Cy".to_string(),
            Status::NotReachable,
            Vec::new(),
            vec![
                "No verified notification method - cannot be paged".to_string(),
                "Ask this user to add and verify a notification method in User Settings > Notification Methods".to_string(),
            ],
        )]
    );
    let cy_alone = of_member(&unlicensed, &project_id, &cy.to_string(), now)
        .await?
        .ok_or("Cy's readiness")?;
    assert_eq!(cy_alone.status, Status::NotReachable);
    assert!(cy_alone.methods.is_empty(), "{:?}", cy_alone.methods);

    // The weekly digest, as the worker runs it: nothing to tell the owners while the license
    // includes custom channels; that Cy cannot be paged while it does not.
    let mailbox = Mailbox::default();
    let licensed = deps(&pool, &mailbox).with_enterprise_features(Arc::new(CustomChannelsLicensed));
    assert!(run_digest(&licensed).await?.is_empty());
    assert!(mailbox.0.lock().is_empty(), "{:?}", mailbox.0.lock());
    assert!(run_digest(&deps(&pool, &mailbox)).await?.is_empty());
    let sent = std::mem::take(&mut *mailbox.0.lock());
    let [email] = sent.as_slice() else {
        return Err(format!("one email, to the owner: {sent:?}").into());
    };
    assert_eq!(email.to, "olga@acme.test");
    assert_eq!(
        email.subject,
        "[Action Required] 1 on-call responder in Acme cannot be paged"
    );
    for part in [
        "<b>Cannot be paged at all (1)</b>",
        "<b>Cy</b> (cy@acme.test) &mdash; No verified notification method - cannot be paged;",
    ] {
        assert!(email.html.contains(part), "{part} is not in {}", email.html);
    }
    Ok(())
}

/// Who `user` is to the server's routes, with `permission` in the project, and their session.
pub(crate) fn signed_in(
    project: &Project,
    user: Uuid,
    permission: &str,
) -> TestResult<(Arc<InMemoryAuthResolver>, String)> {
    let project_id = project.id.to_string();
    let auth = Arc::new(InMemoryAuthResolver::new("reminder-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        user.to_string(),
        project_id,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow(permission)],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let session = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + chrono::Duration::hours(1)).timestamp()),
    })?;
    Ok((auth, session))
}

/// An administrator reminds everybody they ticked: each who has something to set up is told what
/// it is and where, and the answer says of each what became of it.
#[tokio::test]
async fn a_setup_reminder_says_what_is_missing_and_goes_only_to_those_who_miss_something(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    email_server(&pool).await?;
    let olga = project.person("Olga", true).await?;
    // Ada is ready. Bo's one address was never verified, and he has no rules. Gus is on no
    // policy and has a method, but no rule for incidents. Hal's account has no address an email
    // can go to. Ed has not joined, and nobody knows the last one.
    let ada = project.person("Ada", true).await?;
    let address = project.email(ada, "ada@pager.test").await?;
    project.covered(ada, address).await?;
    let bo = project.person("Bo", true).await?;
    let unverified = json!({
        "userId": bo, "email": "bo@pager.test", "isVerified": false, "verificationCode": "0",
    });
    project.row("UserEmail", unverified).await?;
    let gus = project.person("Gus", true).await?;
    project.email(gus, "gus@pager.test").await?;
    let hal = project.person("Hal", true).await?;
    sqlx::query(r#"UPDATE "User" SET "email" = 'hal' WHERE "_id" = $1"#)
        .bind(hal)
        .execute(&pool)
        .await?;
    let ed = project.person("Ed", false).await?;
    let nobody = Uuid::new_v4();
    for user in [ada, bo, hal, ed] {
        project.on_call(user).await?;
    }

    let project_id = project.id.to_string();
    let (auth, session) = signed_in(&project, olga, "OnCallAdmin")?;
    let mailbox = Mailbox::default();
    let mail = mail_service(&service(&pool), &mailbox);
    let dispatcher =
        LiveNotificationDispatcher::new(pool.clone(), Some(mail), "reminder-secret", None)
            .with_public_base_url("https://app.example.com");
    let app = ou_domain_incidents::build_router(IncidentsDomainState::new(
        auth,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), String::new(), None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(dispatcher),
        "reminder-secret",
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    ));
    let remind = |people: Vec<Uuid>| {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/on-call-readiness/send-setup-reminder")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {session}"))
            .header(HEADER_PROJECT_ID, &project_id)
            .body(Body::from(json!({ "userIds": people }).to_string()));
        let app = app.clone();
        async move {
            let response = app.oneshot(request?).await?;
            let status = response.status();
            let body = response.into_body().collect().await?.to_bytes();
            assert_eq!(status, StatusCode::OK, "{body:?}");
            Ok::<Value, Box<dyn std::error::Error>>(serde_json::from_slice(&body)?)
        }
    };
    let result = |user: Uuid, outcome: &str, message: &str| json!({ "userId": user, "outcome": outcome, "message": message });

    let answer = remind(vec![bo, ada, bo, gus, hal, ed, nobody]).await?;
    assert_eq!(
        answer,
        json!({
            "projectId": project_id,
            "requestedCount": 6,
            "sentCount": 2,
            "skippedCount": 3,
            "failedCount": 1,
            "results": [
                result(bo, "Sent", "Reminder sent to their account email address."),
                result(ada, "SkippedNothingMissing", "Already ready - nothing is missing, so there was nothing to remind them about."),
                result(gus, "Sent", "Reminder sent to their account email address."),
                result(hal, "Failed", "This responder has no usable account email address, so there is nowhere to send a reminder."),
                result(ed, "SkippedNotAMember", "Has not joined this project yet - no reminder was sent. Their invitation asks them to join, and they are paged once they do."),
                result(nobody, "SkippedNotAMember", "Not a member of this project - no reminder was sent. Refresh the page; this list may be out of date."),
            ],
        })
    );
    let sent = std::mem::take(&mut *mailbox.0.lock());
    let [to_bo, to_gus] = sent.as_slice() else {
        return Err(format!("two emails: {sent:?}").into());
    };
    let settings = format!("https://app.example.com/dashboard/{project_id}/user-settings");
    for (email, address, subject, words) in [
        (
            to_bo,
            "bo@acme.test",
            "Action needed: nothing can page you in Acme",
            [
                "You are on an on-call rotation in Acme, and right now there is no way for us to page you.",
                "<li>No verified notification method - cannot be paged</li><li>Added Email but never verified - unverified methods are never used</li>",
                &format!("<a href=\"{settings}/notification-methods\""),
            ],
        ),
        (
            to_gus,
            "gus@acme.test",
            "Finish your on-call notification setup in Acme",
            [
                "You are a member of Acme and can be added to an on-call rotation at any time. Some pages would have no notification rule of yours that works.",
                "<li>No rules for Critical incidents - pages fall back to Email</li>",
                &format!("<a href=\"{settings}/on-call-rules\""),
            ],
        ),
    ] {
        assert_eq!(email.to, address);
        assert_eq!(email.subject, subject);
        for said in words {
            assert!(email.html.contains(said), "{said} is not in {}", email.html);
        }
    }

    // Whoever got theirs is left alone for a day; whoever did not is not held back.
    let again = remind(vec![bo, hal]).await?;
    assert_eq!(
        again["results"],
        json!([
            result(bo, "SkippedThrottled", "Already reminded in the last 24 hours - skipped so repeated clicks cannot turn into a mail storm."),
            result(hal, "Failed", "This responder has no usable account email address, so there is nowhere to send a reminder."),
        ])
    );
    assert!(mailbox.0.lock().is_empty());
    Ok(())
}

/// Where an administrator removes somebody's method: core's routes, which ask `methods` what
/// that costs its person.
struct Office {
    app: Router,
    project_id: String,
    session: String,
}

impl Office {
    fn of(
        project: &Project,
        admin: Uuid,
        methods: Option<Arc<dyn PagingMethods>>,
    ) -> TestResult<Self> {
        let (auth, session) = signed_in(project, admin, "ProjectOwner")?;
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                billing_enabled: false,
                ..CoreDomainConfig::default()
            },
            auth,
            Arc::new(PgCoreStore::new(project.pool.clone())),
        );
        state.records = Some(service(&project.pool));
        state.paging_methods = methods;
        Ok(Self {
            app: ou_domain_core::build_router(Arc::new(state)),
            project_id: project.id.to_string(),
            session,
        })
    }

    async fn ask(&self, verb: Method, path: &str) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(verb)
            .uri(format!("/api/user-notification-method-admin/user/{path}"))
            .header(HEADER_PROJECT_ID, &self.project_id)
            .header("authorization", format!("Bearer {}", self.session))
            .body(Body::empty())?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&answer)?))
    }

    /// What the dialog is told before a method of `user` is removed: how many they have left,
    /// and whether a page still reaches them.
    async fn left_without(&self, user: Uuid, method: (&str, Uuid)) -> TestResult<Value> {
        let path = format!("{user}/{}/{}/deletion-impact", method.0, method.1);
        let (status, answer) = self.ask(Method::GET, &path).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(json!([
            answer["verifiedMethodCountAfterDeletion"],
            answer["reachability"],
        ]))
    }

    async fn remove(&self, user: Uuid, method: (&str, Uuid)) -> TestResult {
        let path = format!("{user}/{}/{}", method.0, method.1);
        let (status, answer) = self.ask(Method::DELETE, &path).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(())
    }
}

/// What is said before a method is removed is what On-Call Readiness says once it is gone: an
/// address or a number whose last pages were not delivered is left, and reaches nobody.
#[tokio::test]
async fn what_a_removal_costs_is_what_readiness_says_after_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = true"#)
        .execute(&pool)
        .await?;
    let olga = project.person("Olga", true).await?;
    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let methods = DomainPagingMethods::new(Arc::new(store.clone()));
    let office = Office::of(&project, olga, Some(Arc::new(methods.clone())))?;
    let readiness = async |user: Uuid| -> TestResult<Option<Status>> {
        // What Home's checklist and OneUptime AI ask is answered the same.
        let reach = methods.reach_of(project.id, user).await?;
        let user = user.to_string();
        let person = of_member(&store, &office.project_id, &user, Utc::now()).await?;
        let status = person.map(|person| person.status);
        let is_reached = status.map(|status| status != Status::NotReachable);
        assert_eq!(reach.map(|reach| reach.is_reached()), is_reached);
        Ok(status)
    };

    // Calls reach Fi and Hal, and their addresses bounce. Emails reach Gil and Ivy, and SMS to
    // them are not delivered. Nobody has rules, so that is not all that readiness asks of them.
    for (name, is_called, loses_what_works, left) in [
        ("Fi", true, true, json!([1, "NotReachable"])),
        ("Gil", false, true, json!([1, "NotReachable"])),
        ("Hal", true, false, json!([1, "DependsOnProjectSettings"])),
        ("Ivy", false, false, json!([1, "Reachable"])),
    ] {
        let user = project.person(name, true).await?;
        let address = project.email(user, &format!("{name}@pager.test")).await?;
        let address = ("Email", address);
        let (works, fails) = if is_called {
            let number = project.number(user, "UserCall").await?;
            project
                .not_delivered(user, "userEmailId", address.1, BOUNCED)
                .await?;
            (("Call", number), address)
        } else {
            let number = project.number(user, "UserSMS").await?;
            project
                .not_delivered(user, "userSmsId", number, OUT_OF_REACH)
                .await?;
            // Those after them were held, and one SMS told of all three. That it did not arrive
            // either is said on each, and makes no difference.
            let held = format!(
                "SMS held, as this person had reached the project's limit (3 in 5 min). Its summary was not delivered. {OUT_OF_REACH}"
            );
            project
                .not_delivered(user, "userSmsId", number, &held)
                .await?;
            (address, ("SMS", number))
        };
        let (removed, last, after, without_the_last) = if loses_what_works {
            // Nothing reaches them then, so the last one costs them nothing more.
            let already = json!([0, "AlreadyNotReachable"]);
            (works, fails, Status::NotReachable, already)
        } else {
            let not_any_more = json!([0, "NotReachable"]);
            (fails, works, Status::PartiallyReady, not_any_more)
        };
        assert_eq!(
            readiness(user).await?,
            Some(Status::PartiallyReady),
            "{name}"
        );
        assert_eq!(office.left_without(user, removed).await?, left, "{name}");
        office.remove(user, removed).await?;
        assert_eq!(readiness(user).await?, Some(after), "{name}");
        assert_eq!(
            office.left_without(user, last).await?,
            without_the_last,
            "{name}"
        );
    }
    Ok(())
}

/// What is left on a channel that is switched off, in the project or on the server, reaches nobody
/// either, and the dialog is told why (#18734).
#[tokio::test]
async fn what_is_left_on_a_channel_that_is_off_reaches_nobody() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // The project sends calls and no SMS, and the server sends no push.
    let project = project(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "disablePushNotifications")
           VALUES ($1, 1, true)
           ON CONFLICT ("_id") DO UPDATE SET "disablePushNotifications" = true"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let olga = project.person("Olga", true).await?;
    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let methods = DomainPagingMethods::new(Arc::new(store.clone()));
    let office = Office::of(&project, olga, Some(Arc::new(methods)))?;

    // Each verified an address, which is removed, and has these besides.
    let people: [(&str, &[&str], Value, Status); 3] = [
        (
            "Ann",
            &["UserSMS"],
            json!([1, "ChannelsSwitchedOff"]),
            Status::NotReachable,
        ),
        (
            "Ben",
            &["UserSMS", "UserPush"],
            json!([2, "ChannelsSwitchedOff"]),
            Status::NotReachable,
        ),
        (
            "Cy",
            &["UserSMS", "UserPush", "UserCall"],
            json!([3, "DependsOnProjectSettings"]),
            Status::PartiallyReady,
        ),
    ];
    for (name, others, left, after) in people {
        let user = project.person(name, true).await?;
        let address = project.email(user, &format!("{name}@pager.test")).await?;
        for table in others {
            if *table == "UserPush" {
                let phone = json!({
                    "userId": user, "deviceToken": format!("phone-{user}"), "deviceType": "iOS",
                    "deviceName": "Phone", "isVerified": true,
                });
                project.row(table, phone).await?;
            } else {
                project.number(user, table).await?;
            }
        }
        let address = ("Email", address);
        assert_eq!(office.left_without(user, address).await?, left, "{name}");
        office.remove(user, address).await?;
        let user = user.to_string();
        let person = of_member(&store, &office.project_id, &user, Utc::now()).await?;
        assert_eq!(person.map(|person| person.status), Some(after), "{name}");
    }
    Ok(())
}

/// A custom channel of the server is a method that somebody has left while it pages them: one
/// that pages everyone, or one that a rule of theirs names. Without a license for custom
/// channels none does.
#[tokio::test]
async fn a_custom_channel_that_pages_somebody_is_left_to_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let olga = project.person("Olga", true).await?;
    let unlicensed = PgOnCallStore::new(pool.clone(), String::new(), None);
    let licensed = unlicensed
        .clone()
        .with_enterprise_features(Arc::new(CustomChannelsLicensed));
    let office = |store: &PgOnCallStore| {
        let methods = DomainPagingMethods::new(Arc::new(store.clone()));
        Office::of(&project, olga, Some(Arc::new(methods)))
    };
    let (with_license, without) = (office(&licensed)?, office(&unlicensed)?);
    let custom_channel = async |name: &str, pages_everyone: bool| {
        let channel = json!({
            "name": name, "secret": "relay-secret", "webhookUrl": "https://relay.acme.test/page",
            "isEnabled": true, "pageEveryoneByDefault": pages_everyone,
        });
        written(&pool, "CustomNotificationChannel", channel).await
    };

    // A rule of Ann's names a channel, and none of Ben's does.
    let ann = project.person("Ann", true).await?;
    let anns = ("Call", project.number(ann, "UserCall").await?);
    let relay = custom_channel("Ops Relay", false).await?;
    project
        .covered_by(ann, "customNotificationChannelId", relay)
        .await?;
    let ben = project.person("Ben", true).await?;
    let bens = ("Call", project.number(ben, "UserCall").await?);
    for (office, user, number, left) in [
        (&with_license, ann, anns, json!([1, "Reachable"])),
        (&with_license, ben, bens, json!([0, "NotReachable"])),
        (&without, ann, anns, json!([0, "NotReachable"])),
    ] {
        assert_eq!(office.left_without(user, number).await?, left);
    }

    // One that pages everyone is left to both, and readiness says so once their numbers are gone.
    custom_channel("Siren", true).await?;
    for (user, number, left, after) in [
        (ann, anns, json!([2, "Reachable"]), Status::Ready),
        (ben, bens, json!([1, "Reachable"]), Status::PartiallyReady),
    ] {
        assert_eq!(with_license.left_without(user, number).await?, left);
        with_license.remove(user, number).await?;
        let user = user.to_string();
        let person = of_member(&licensed, &with_license.project_id, &user, Utc::now()).await?;
        assert_eq!(person.map(|person| person.status), Some(after));
    }
    Ok(())
}

/// Readiness while the database is away.
#[derive(Debug)]
struct Unreadable;

#[async_trait]
impl PagingMethods for Unreadable {
    async fn left_without(
        &self,
        _project_id: Uuid,
        _user_id: Uuid,
        _method_id: Uuid,
    ) -> Result<Option<MethodsLeft>, DbError> {
        Err(DbError::Database("the connection was closed".to_string()))
    }

    async fn reach_of(
        &self,
        _project_id: Uuid,
        _user_id: Uuid,
    ) -> Result<Option<ou_notifications::paging_methods::Reach>, DbError> {
        Err(DbError::Database("the connection was closed".to_string()))
    }

    async fn reaches_somebody(
        &self,
        _project_id: Uuid,
        _policies: &[Uuid],
    ) -> Result<bool, DbError> {
        Err(DbError::Database("the connection was closed".to_string()))
    }
}

/// That somebody has no method left is said only when readiness says so: without an answer of
/// its the removal costs what nobody knows, and one that cannot be read is an error.
#[tokio::test]
async fn what_nothing_can_say_of_a_removal_is_not_made_up() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool).await?;
    let olga = project.person("Olga", true).await?;
    let ann = project.person("Ann", true).await?;
    let address = project.email(ann, "ann@pager.test").await?;

    let office = Office::of(&project, olga, None)?;
    let left = office.left_without(ann, ("Email", address)).await?;
    assert_eq!(left, json!([null, "Unknown"]));

    let office = Office::of(&project, olga, Some(Arc::new(Unreadable)))?;
    let path = format!("{ann}/Email/{address}/deletion-impact");
    let (status, answer) = office.ask(Method::GET, &path).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");

    // Somebody without an account has no readiness.
    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let methods = DomainPagingMethods::new(Arc::new(store));
    let of_nobody = methods
        .left_without(project.id, Uuid::new_v4(), address)
        .await?;
    assert_eq!(of_nobody, None);
    Ok(())
}

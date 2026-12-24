//! What a project's plan change tells people on OneUptime Cloud (#15428), as core's Change Plan
//! hands it to the Enterprise Edition's billing (`ProjectBillingHooks.after_plan_change`), on a
//! live PostgreSQL with a stand-in for the operator's Slack webhook: Node's `changePlan` and
//! `changeMarketplaceBilledPlan` ended with the pay-as-you-go answer worked out again on every
//! server, replaced subscriptions that could not be cancelled raised to the operator, the owners
//! told what a downgrade stopped (`PlanDowngradeOwnerNotice.notifyIfStopped`), and the operator's
//! Slack channel told of the change. The effects are the cache keys, the emails, the row's
//! `planCutoffNoticeSentAt` and the Slack requests. A project that subscribes again is told of
//! the same way (#17389).

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fake_marketplace::FakeMarketplace;
use ou_billing::{BillingSettings, SubscriptionPlans};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_domain_core::billing_projects::{PlanChanged, ProjectBillingHooks};
use ou_ee::billing::StripeBillingProvider;
use ou_ee::billing_hooks::{
    BillingHookRuntime, BillingHookRuntimeCell, MarketplacePlanChanges, PlanChangeNoticeSettings,
};
use ou_ee::pg_billing::{BillingMailer, NotificationBillingMailer, PgBillingStore};
use ou_ee::plan_change_notices::{
    OperatorSlack, PlanChangeNotices, PlanDowngradeNoticeOutcome, SubscriptionNotices,
};
use ou_notifications::slack::SlackClient;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use stripe::{list, refusal, reply, MockStripe};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// One email the mailer was handed.
#[derive(Debug, Clone, PartialEq)]
struct Sent {
    to: String,
    owner_id: Option<Uuid>,
    subject: String,
    template: String,
    vars: Map<String, Value>,
    project_id: Option<Uuid>,
}

/// The emails a plan change sent, as the mail service was handed them.
#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<Sent>>,
    refuse: Mutex<bool>,
}

#[async_trait]
impl BillingMailer for Mailbox {
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        project_id: Option<Uuid>,
    ) -> Result<(), String> {
        self.sent.lock().push(Sent {
            to: recipient.to_string(),
            owner_id: None,
            subject: subject.to_string(),
            template: template.to_string(),
            vars,
            project_id,
        });
        if *self.refuse.lock() {
            return Err("the mail server refused it".to_string());
        }
        Ok(())
    }
}

fn plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth,price_growth_y,22,220,2,0",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale,price_scale_y,99,990,3,0",
        ),
    ])
}

/// A project on Scale, as core leaves it once it moved to `plan_name`: its owner Ada (and a
/// second owner without an email address, and a member who is no owner), a live API key, an
/// expired one and a deleted one, a SCIM connection and a status page's.
async fn project(pool: &PgPool, plan_name: &str) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderPlanId", "planName",
               "paymentProviderSubscriptionStatus", "createdOwnerName", "createdOwnerEmail")
           VALUES ($1, 1, 'Acme <Prod>', $2, 'price_free', $3, 'active', 'Ada Owner', 'ada@acme.test')"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .bind(plan_name)
    .execute(pool)
    .await?;
    let ada = Uuid::new_v4();
    let silent = Uuid::new_v4();
    let member = Uuid::new_v4();
    for (user, email) in [
        (ada, Some("ada@acme.test")),
        (silent, Some("")),
        (member, Some("member@acme.test")),
    ] {
        sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, $2, $3)"#)
            .bind(user)
            .bind(email)
            .bind(format!("user-{user}"))
            .execute(pool)
            .await?;
    }
    for (team, permission, people) in [
        (Uuid::new_v4(), "ProjectOwner", vec![ada, silent]),
        (Uuid::new_v4(), "ProjectMember", vec![member]),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(team)
        .bind(project)
        .bind(permission)
        .bind(format!("team-{team}"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission")
               VALUES ($1, 1, $2, $3, $4, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(permission)
        .execute(pool)
        .await?;
        for person in people {
            sqlx::query(
                r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES ($1, 1, $2, $3, $4, true)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(team)
            .bind(person)
            .execute(pool)
            .await?;
        }
    }
    let now = Utc::now();
    for (expires, deleted) in [
        (now + ChronoDuration::days(30), None),
        (now - ChronoDuration::days(1), None),
        (now + ChronoDuration::days(30), Some(now)),
    ] {
        let key = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ApiKey" (_id, version, "projectId", name, slug, "apiKey", "expiresAt", "deletedAt")
               VALUES ($1, 1, $2, 'Terraform', $3, $4, $5, $6)"#,
        )
        .bind(key)
        .bind(project)
        .bind(format!("key-{key}"))
        .bind(Uuid::new_v4().to_string())
        .bind(expires)
        .bind(deleted)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" (_id, version, "projectId", name, "bearerToken")
           VALUES ($1, 1, $2, 'Okta', 'token-hash')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    let page = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Status', $3)"#,
    )
    .bind(page)
    .bind(project)
    .bind(format!("status-{page}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSCIM" (_id, version, "projectId", "statusPageId", name, "bearerToken")
           VALUES ($1, 1, $2, $3, 'Okta pages', 'token-hash-2')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(page)
    .execute(pool)
    .await?;
    Ok(project)
}

async fn notice_sent_at(pool: &PgPool, project: Uuid) -> TestResult<Option<DateTime<Utc>>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "planCutoffNoticeSentAt" FROM "Project" WHERE "_id" = $1"#)
            .bind(project)
            .fetch_one(pool)
            .await?,
    )
}

/// The operator's channel, whose messages arrive at `webhook`.
fn channel(webhook: &str) -> SubscriptionNotices {
    SubscriptionNotices {
        operator_slack: Some(OperatorSlack {
            webhook: webhook.to_string(),
            client: SlackClient::new("https://slack.test/api", false),
        }),
        ..SubscriptionNotices::default()
    }
}

fn change(project: Uuid, from: Option<&str>, to: &str, pending: &[&str]) -> PlanChanged {
    PlanChanged {
        project_id: project,
        from_plan_id: from.map(str::to_string),
        to_plan_id: to.to_string(),
        subscription_ids_pending_cancellation: pending.iter().map(|id| id.to_string()).collect(),
    }
}

/// A move from Scale to Free, card-billed with a replaced subscription the payment provider
/// would not cancel: every server works its pay-as-you-go answer out again, the operator hears
/// of the open subscription and of the change, and the owners are told, in Node's words, what
/// stopped - the live API key and both SCIM connections - and the row says they were told.
#[tokio::test]
async fn a_downgrade_tells_the_owners_what_stopped_and_the_operator_of_the_change() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = project(&pool, "Free").await?;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let verdict = format!("billing-admission-{project}");
    let generation = format!("billing-admission-{project}-generation");
    cache
        .set(
            &verdict,
            "authorized|7".to_string(),
            Duration::from_secs(600),
        )
        .await?;
    cache
        .set(&generation, "7".to_string(), Duration::from_secs(600))
        .await?;
    let mailbox = Arc::new(Mailbox::default());
    let slack = FakeMarketplace::default();
    let webhook = format!("{}/services/T000/B000/secret", slack.serve().await?);
    let cell = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        cache: Some(Arc::clone(&cache)),
        plans: plans(),
        notices: SubscriptionNotices {
            cache: Some(Arc::clone(&cache)),
            ..channel(&webhook)
        },
        ..BillingHookRuntime::default()
    }));
    let told = cell.get().notices;
    assert!(told.operator_slack.is_some() && !format!("{told:?}").contains("secret"));
    let settings = PlanChangeNoticeSettings {
        mailer: Some(Arc::clone(&mailbox) as Arc<dyn BillingMailer>),
        dashboard_url: "https://oneuptime.test/dashboard".to_string(),
    };
    assert!(format!("{settings:?}").contains("has_mailer: true"));
    cell.set_plan_change_notices(settings);
    let hooks = MarketplacePlanChanges::new(Arc::clone(&cell));

    hooks
        .after_plan_change(&change(
            project,
            Some("price_scale"),
            "price_free",
            &["sub_old_flat", "sub_old_metered"],
        ))
        .await;

    // The project's pay-as-you-go answer is worked out again, on every server.
    assert_eq!(cache.get(&verdict).await?, None);
    assert_eq!(cache.get(&generation).await?.as_deref(), Some("8"));
    // The owners: Ada, and nobody without an address; not the member.
    let sent = mailbox.sent.lock().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let email = sent.first().ok_or("an email")?;
    assert_eq!(
        (email.to.as_str(), email.template.as_str(), email.project_id),
        ("ada@acme.test", "SimpleMessage.hbs", Some(project))
    );
    assert_eq!(
        email.subject,
        "API keys stopped working and SCIM stopped adding people in Acme <Prod>"
    );
    assert_eq!(email.vars["subject"], json!(email.subject));
    let link = format!("https://oneuptime.test/dashboard/{project}/settings/billing");
    assert_eq!(
        email.vars["message"],
        json!(format!(
            "Acme &lt;Prod&gt; moved from the Scale plan to the Free plan. <br/> <br/> The project&#39;s API key stopped working: API keys need the Growth plan. Every request made with one is refused - from Terraform, the CLI, an MCP client or your own scripts - until the project is back on Growth. <br/> <br/> The project&#39;s 2 SCIM connections stopped adding people: SCIM needs the Scale plan. Your identity provider can still remove people from the project, so anyone who leaves loses their access as before, but it can no longer add people or change them until the project is back on Scale. <br/> <br/> Nothing was deleted. Upgrade the project in Project Settings &gt; Billing and Invoices &gt; Billing and they work fully again as they are: no new keys to make, and nothing to set up again in your identity provider. <br/> <a href=\"{link}\">{link}</a> <br/> <br/> Project Owners get this email when a plan change stops the project&#39;s API keys or SCIM provisioning."
        ))
    );
    assert!(notice_sent_at(&pool, project).await?.is_some());
    // The operator: the change, and the subscriptions to cancel by hand.
    let texts = slack.slack_texts(2).await;
    assert_eq!(
        texts,
        [
            "*Project Plan Changed:*\n*Project Name:* Acme &lt;Prod&gt;\n*Project ID:* PROJECT\n*Project Created By:* Ada Owner (ada@acme.test)\n*Plan:* Free\n*Subscription Status:* active".replace("PROJECT", &project.to_string()),
            "*Subscriptions could not be cancelled after a plan change:*\n*Project ID:* PROJECT\n*Subscriptions still open at the payment provider:* sub\\_old\\_flat, sub\\_old\\_metered\nThese are no longer recorded against the project and have to be cancelled by hand.".replace("PROJECT", &project.to_string()),
        ]
    );
    assert!(slack
        .seen()
        .iter()
        .all(|seen| seen.uri == "/services/T000/B000/secret" && seen.method == "POST"));
    Ok(())
}

/// What stops nothing tells the owners nothing: an upgrade, a move between two plans that both
/// lack what the project has, a project with nothing left to stop, a plan this server does not
/// sell, or a project that never had a plan. The operator hears of each change all the same.
#[tokio::test]
async fn a_change_that_stops_nothing_tells_the_owners_nothing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = project(&pool, "Scale").await?;
    let mailbox = Mailbox::default();
    let nobody = SubscriptionNotices::default();
    let plans = plans();
    let notices = PlanChangeNotices {
        pool: &pool,
        plans: &plans,
        mailer: Some(&mailbox),
        dashboard_url: "",
        subscriptions: &nobody,
    };
    assert!(format!("{notices:?}").starts_with("PlanChangeNotices"));
    let now = Utc::now();
    for (from, to) in [
        (Some("price_free"), "price_scale"),
        (Some("price_growth_y"), "price_growth"),
        (Some("price_scale"), "price_gone"),
        (None, "price_free"),
        (Some("price_gone"), "price_free"),
    ] {
        assert_eq!(
            notices
                .notify_if_stopped(&change(project, from, to, &[]), now)
                .await,
            PlanDowngradeNoticeOutcome::NothingStopped,
            "{from:?} -> {to}"
        );
    }
    // Nothing left to stop: no live keys, no SCIM.
    for statement in [
        r#"DELETE FROM "ApiKey" WHERE "projectId" = $1"#,
        r#"DELETE FROM "ProjectSCIM" WHERE "projectId" = $1"#,
        r#"DELETE FROM "StatusPageSCIM" WHERE "projectId" = $1"#,
    ] {
        sqlx::query(statement).bind(project).execute(&pool).await?;
    }
    assert_eq!(
        notices
            .notify_if_stopped(
                &change(project, Some("price_scale"), "price_free", &[]),
                now
            )
            .await,
        PlanDowngradeNoticeOutcome::NothingStopped
    );
    assert!(mailbox.sent.lock().is_empty());
    assert_eq!(notice_sent_at(&pool, project).await?, None);
    // The whole change, with no Slack webhook and no subscriptions left open: nothing posted.
    notices
        .after_plan_change(&change(project, Some("price_scale"), "price_free", &[]))
        .await;
    Ok(())
}

/// What could not be done is logged and never fails the change: an owner's email the mail
/// server refused (the others still sent, the owners counted as told), owners that cannot be
/// read, a server without the plans the notice is about, no mailer, a webhook Slack refuses,
/// and a project gone before Slack could be told of it.
#[tokio::test]
async fn what_cannot_be_told_is_logged_and_never_fails_the_change() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = project(&pool, "Free").await?;
    let mailbox = Mailbox::default();
    *mailbox.refuse.lock() = true;
    let slack_fake = FakeMarketplace::default();
    // A webhook that was taken away, which Slack's client does not try again.
    slack_fake.answer(404, "no_service");
    let webhook = format!("{}/services/T/B/x", slack_fake.serve().await?);
    let operator = channel(&webhook);
    let plans = plans();
    let refused_mail = PlanChangeNotices {
        pool: &pool,
        plans: &plans,
        mailer: Some(&mailbox),
        dashboard_url: "https://oneuptime.test/dashboard",
        subscriptions: &operator,
    };
    let downgrade = change(project, Some("price_growth"), "price_free", &[]);
    assert_eq!(
        refused_mail.notify_if_stopped(&downgrade, Utc::now()).await,
        PlanDowngradeNoticeOutcome::Told
    );
    assert_eq!(mailbox.sent.lock().len(), 1);
    assert_eq!(
        mailbox.sent.lock().first().map(|sent| sent.subject.clone()),
        Some("API keys stopped working in Acme <Prod>".to_string())
    );
    let without_mailer = PlanChangeNotices {
        mailer: None,
        ..refused_mail
    };
    assert_eq!(
        without_mailer
            .notify_if_stopped(&downgrade, Utc::now())
            .await,
        PlanDowngradeNoticeOutcome::Failed
    );
    let without_scale = SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth,price_growth_y,22,220,2,0",
        ),
    ]);
    let unknown_plans = PlanChangeNotices {
        plans: &without_scale,
        mailer: Some(&mailbox),
        ..without_mailer
    };
    assert_eq!(
        unknown_plans
            .notify_if_stopped(&downgrade, Utc::now())
            .await,
        PlanDowngradeNoticeOutcome::Failed
    );
    // Slack refuses the post: logged, in the background, once its answer is read.
    unknown_plans.after_plan_change(&downgrade).await;
    let _ = slack_fake.slack_texts(1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    // A project gone before Slack is told: nothing posted.
    let gone = change(Uuid::new_v4(), Some("price_growth"), "price_free", &[]);
    unknown_plans.after_plan_change(&gone).await;
    // The database gone: the owners, and the project, cannot be read.
    pool.close().await;
    let closed = PlanChangeNotices {
        plans: &plans,
        ..unknown_plans
    };
    assert_eq!(
        closed.notify_if_stopped(&downgrade, Utc::now()).await,
        PlanDowngradeNoticeOutcome::Failed
    );
    closed.after_plan_change(&downgrade).await;

    // Billing off, or no database: the hook does nothing at all.
    let off = MarketplacePlanChanges::new(Arc::new(BillingHookRuntimeCell::new(
        BillingHookRuntime::default(),
    )));
    off.after_plan_change(&downgrade).await;
    assert_eq!(slack_fake.seen().len(), 1, "Slack is asked once, in all");
    Ok(())
}

/// Where the database refuses part way: a notice whose record cannot be written was still sent
/// (logged), one whose project or owners cannot be read is not; and subscriptions left open
/// with no Slack webhook to tell are logged.
#[tokio::test]
async fn where_the_database_refuses_part_way_the_notice_says_so() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = project(&pool, "Free").await?;
    let mailbox = Mailbox::default();
    let nobody = SubscriptionNotices::default();
    let plans = plans();
    let notices = PlanChangeNotices {
        pool: &pool,
        plans: &plans,
        mailer: Some(&mailbox),
        dashboard_url: "https://oneuptime.test/dashboard",
        subscriptions: &nobody,
    };
    let downgrade = change(
        project,
        Some("price_growth"),
        "price_free",
        &["sub_left_open"],
    );
    let rename = |table: &str, from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{table}" RENAME COLUMN "{from}" TO "{to}""#);
        let pool = pool.clone();
        async move {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&pool)
                .await
                .map(|_| ())
        }
    };
    rename("Project", "planCutoffNoticeSentAt", "noticeSentAtGone").await?;
    assert_eq!(
        notices.notify_if_stopped(&downgrade, Utc::now()).await,
        PlanDowngradeNoticeOutcome::Told
    );
    assert_eq!(mailbox.sent.lock().len(), 1);
    rename("Project", "noticeSentAtGone", "planCutoffNoticeSentAt").await?;
    assert_eq!(notice_sent_at(&pool, project).await?, None);
    for (table, column) in [("TeamPermission", "permission"), ("Project", "name")] {
        rename(table, column, "gone").await?;
        assert_eq!(
            notices.notify_if_stopped(&downgrade, Utc::now()).await,
            PlanDowngradeNoticeOutcome::Failed,
            "{table}.{column}"
        );
        rename(table, "gone", column).await?;
    }
    assert_eq!(mailbox.sent.lock().len(), 1, "nobody else was told");
    notices.after_plan_change(&downgrade).await;
    assert_eq!(mailbox.sent.lock().len(), 2);
    Ok(())
}

/// A customer subscribes again (`ProjectService.reactiveSubscription`): every server works out
/// anew what the project may use, and the operator reads of it, with the subscriptions Stripe
/// would not cancel. Those stay open beside the new ones until somebody cancels them (#17389).
#[tokio::test]
async fn a_reactivation_is_told_with_the_subscriptions_to_cancel_by_hand() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool, "Growth").await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderCustomerId" = 'cus_back', "paymentProviderPlanId" = 'price_growth',
               "paymentProviderSubscriptionSeats" = 2,
               "paymentProviderSubscriptionId" = 'sub_first',
               "paymentProviderMeteredSubscriptionId" = 'sub_usage'
           WHERE _id = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let stripe = MockStripe::default();
    let is = |id: &str, status: &str| {
        reply(
            200,
            json!({ "id": id, "customer": "cus_back", "status": status }),
        )
    };
    let card = json!([{ "id": "pm_1", "card": { "last4": "4242" } }]);
    // The first payment for its plan never went through, twice: it is subscribed anew each time.
    // Stripe cancels the first of these subscriptions, and not the second.
    for (replaced, by) in [("sub_first", "sub_second"), ("sub_second", "sub_third")] {
        let incomplete = vec![is(replaced, "incomplete"); 2];
        stripe.on(&format!("GET /subscriptions/{replaced}"), incomplete);
        stripe.on(
            "GET /subscriptions/sub_usage",
            vec![is("sub_usage", "active"); 3],
        );
        stripe.on("GET /invoices", vec![list(json!([]), false)]);
        stripe.on("GET /payment_methods", vec![list(card.clone(), false)]);
        stripe.on("POST /subscriptions", vec![reply(200, json!({ "id": by }))]);
        stripe.on(
            &format!("GET /subscriptions/{by}"),
            vec![is(by, "trialing")],
        );
    }
    let refused = refusal(400, "invalid_request_error", None, "Not now.");
    stripe.on("DELETE /subscriptions/sub_second", vec![refused]);
    let provider = StripeBillingProvider::new("sk_test_back", Some(stripe.serve().await?))?;
    let slack = FakeMarketplace::default();
    let webhook = format!("{}/services/T000/B000/secret", slack.serve().await?);
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let store = PgBillingStore::new(pool.clone()).telling(SubscriptionNotices {
        cache: Some(Arc::clone(&cache)),
        ..channel(&webhook)
    });
    for named in ["sub_second", "sub_third"] {
        store
            .refresh_subscription_status_with_plans(
                project,
                &provider,
                &plans(),
                &BillingSettings::default(),
                &Semaphore::in_process(),
                Utc::now(),
            )
            .await?;
        let subscription: String = sqlx::query_scalar(
            r#"SELECT "paymentProviderSubscriptionId" FROM "Project" WHERE _id = $1"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        assert_eq!(subscription, named);
    }

    let changed = format!(
        "*Project Plan Changed:*\n*Project Name:* Acme &lt;Prod&gt;\n*Project ID:* {project}\n*Project Created By:* Ada Owner (ada@acme.test)\n*Plan:* Growth\n*Subscription Status:* trialing"
    );
    let still_open = format!(
        "*Subscriptions could not be cancelled after a plan change:*\n*Project ID:* {project}\n*Subscriptions still open at the payment provider:* sub\\_second\nThese are no longer recorded against the project and have to be cancelled by hand."
    );
    assert_eq!(
        slack.slack_texts(3).await,
        [changed.clone(), changed, still_open]
    );
    let generation = format!("billing-admission-{project}-generation");
    assert_eq!(cache.get(&generation).await?.as_deref(), Some("2"));
    Ok(())
}

/// The production mailer sends the owners' email as it is written: handed to the mail
/// service, which here has nowhere to send it.
#[tokio::test]
async fn the_production_mailer_sends_an_owner_email_with_its_subject_as_written() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mailer = NotificationBillingMailer::from_env(
        pool,
        &ou_config::EnvSource::new(),
        None,
        "https://oneuptime.test",
    );
    assert!(mailer
        .send_owner_email(
            "ada@acme.test",
            Uuid::new_v4(),
            "{{ not a template }}",
            "<p>Hello</p>",
            Uuid::new_v4()
        )
        .await
        .is_err());
    assert!(mailer
        .send_owner_email("not an address", Uuid::new_v4(), "s", "m", Uuid::new_v4())
        .await
        .is_err());
    Ok(())
}

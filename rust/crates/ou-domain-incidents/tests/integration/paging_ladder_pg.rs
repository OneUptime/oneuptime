//! Paging ladders saved over their routes, on Node's tables:
//! - #17131: a save writes only what differs, so an open page does not page its person again for
//!   a step it sent before.
//! - #17240: what an administrator changes of somebody else's ladder goes to the audit log rule
//!   by rule; what people change of their own does not.
//! - #17466: the default ladder is applied to each person on their own, so one it cannot be
//!   applied to stops nobody else.
//! - #20730: a custom channel that is turned off keeps its steps in a ladder that is saved.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, RecordingAuditEmitter, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher,
    RecordingNotificationDispatcher, SystemClock, UnconfiguredAiDraftProvider,
    UnconfiguredTranscriptProvider,
};
use ou_domain_incidents::{build_router, LiveNotificationDispatcher};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email_service::MailService;
use ou_testkit::{CapturedLog, TestPgDatabase};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "paging-ladder-secret";
const PROJ: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
/// The administrator.
const ADA: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2221);
const BOB: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
const CY: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2223);
/// Bob is reached by webhook, email and text message, and Cy by email and on a phone.
const BOB_HOOK: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3331);
const BOB_EMAIL: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3332);
const BOB_SMS: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);
const CY_EMAIL: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3334);
const CY_PHONE: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3335);
const ADA_EMAIL: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3336);
/// A custom channel of the server's.
const PAGER: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3337);
/// Incident severities, the last one archived, and an alert severity.
const CRITICAL: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4441);
const MINOR: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4442);
const RETIRED: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4443);
const HIGH: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4444);
/// The cards of a ladder: the severities that are in use, for the record and for its episode.
const CARDS: usize = 6;

const ON_INCIDENTS: &str = "When incident on-call policy is executed";

struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    auth: Arc<InMemoryAuthResolver>,
    told: Arc<RecordingNotificationDispatcher>,
    audit: Arc<RecordingAuditEmitter>,
}

/// A rule: its id, card, method, wait, how a push of it sounds and how often it repeats.
type Rule = (Uuid, String, Uuid, Uuid, i32, String, i32);

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::raw_sql(AssertSqlSafe(format!(
            r##"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified") VALUES
                 ('{ADA}', 1, 'ada@example.com', 'Ada', 'ada', TRUE),
                 ('{BOB}', 1, 'bob@example.com', 'Bob', 'bob', TRUE),
                 ('{CY}', 1, 'cy@example.com', 'Cy', 'cy', TRUE);
               INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{PROJ}', 1, 'Acme', 'acme');
               INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{PROJ}', 1, '{PROJ}', 'Everybody', 'everybody');
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               SELECT 1, '{PROJ}', '{PROJ}', person, TRUE FROM unnest(ARRAY['{ADA}', '{BOB}', '{CY}']::uuid[]) AS person;
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived") VALUES
                 ('{CRITICAL}', 1, '{PROJ}', 'Critical', 'critical', '#ff0000', 1, FALSE),
                 ('{MINOR}', 1, '{PROJ}', 'Minor', 'minor', '#ffff00', 2, FALSE),
                 ('{RETIRED}', 1, '{PROJ}', 'Retired', 'retired', '#cccccc', 3, TRUE);
               INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{HIGH}', 1, '{PROJ}', 'High', 'high', '#ff0000', 1);
               INSERT INTO "UserWebhook" ("_id", "version", "projectId", "userId", "name", "webhookUrl")
               VALUES ('{BOB_HOOK}', 1, '{PROJ}', '{BOB}', 'Pager', 'https://hooks.example.com/bob');
               INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode") VALUES
                 ('{BOB_EMAIL}', 1, '{PROJ}', '{BOB}', 'bob@example.com', TRUE, '000000'),
                 ('{CY_EMAIL}', 1, '{PROJ}', '{CY}', 'cy@example.com', TRUE, '000000');
               INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "isVerified", "verificationCode")
               VALUES ('{BOB_SMS}', 1, '{PROJ}', '{BOB}', '+15555550101', TRUE, '000000');
               INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceName", "deviceToken", "deviceType", "isVerified")
               VALUES ('{CY_PHONE}', 1, '{PROJ}', '{CY}', 'Phone', 'token-of-cy', 'iOS', TRUE);"##
        )))
        .execute(&pool)
        .await?;

        let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
        auth.add_project(ProjectAuthState {
            project_id: PROJ.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        for (person, role) in [
            (ADA, "ProjectAdmin"),
            (BOB, "ProjectMember"),
            (CY, "ProjectMember"),
        ] {
            auth.set_user_global_permissions(
                person.to_string(),
                UserGlobalAccessPermission {
                    project_ids: vec![PROJ.to_string()],
                    global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
                },
            );
            auth.set_user_tenant_permissions(
                person.to_string(),
                PROJ.to_string(),
                UserTenantAccessPermission {
                    permissions: ["ProjectUser", "CurrentUser", role]
                        .map(UserPermission::allow)
                        .into(),
                    is_sso_sign_in_awaited: false,
                },
                vec![PROJ.to_string()],
            );
        }

        let told = Arc::new(RecordingNotificationDispatcher::default());
        let audit = Arc::new(RecordingAuditEmitter::default());
        let state = IncidentsDomainState::new(
            Arc::clone(&auth) as Arc<_>,
            Arc::new(PgIncidentsStore::new(pool.clone())),
            Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
            Arc::new(UnconfiguredAiDraftProvider),
            Arc::new(UnconfiguredTranscriptProvider),
            Arc::clone(&told) as Arc<dyn NotificationDispatcher>,
            SECRET,
            Arc::new(SystemClock),
            IncidentsSharedParts::in_process(),
        );
        state.set_audit_emitter(Arc::clone(&audit) as Arc<_>);
        Ok(Some(Self {
            _db: db,
            pool,
            app: build_router(state),
            auth,
            told,
            audit,
        }))
    }

    async fn sql(&self, statement: String) -> TestResult {
        sqlx::raw_sql(AssertSqlSafe(statement))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn post(&self, person: Uuid, path: &str, body: Value) -> TestResult<Value> {
        let (status, answer) = self.send(person, path, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    }

    async fn send(&self, person: Uuid, path: &str, body: Value) -> TestResult<(StatusCode, Value)> {
        let session = self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: person.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: Some(Utc::now().timestamp() + 3600),
        })?;
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HEADER_PROJECT_ID, PROJ.to_string())
            .header("authorization", format!("Bearer {session}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&answer)?))
    }

    /// `by` saves a ladder of `of`'s but for the cards kept: each step a way to reach them and its
    /// wait. How many rules were created, changed, deleted and left as they were.
    async fn save(
        &self,
        by: Uuid,
        of: Uuid,
        steps: &[(&str, Uuid, u32)],
        kept_cards: &[(&str, Uuid)],
    ) -> TestResult<[u64; 4]> {
        let steps: Vec<Value> = steps
            .iter()
            .map(|(channel, method, wait)| {
                json!({ "methodType": channel, "methodId": method, "notifyAfterMinutes": wait })
            })
            .collect();
        let kept_cards: Vec<Value> = kept_cards
            .iter()
            .map(|(rule_type, severity)| json!({ "ruleType": rule_type, "severityId": severity }))
            .collect();
        let body = json!({ "userId": of, "steps": steps, "keepCards": kept_cards });
        let answer = self.post(by, "/paging-ladder/apply", body).await?;
        Ok([
            "createdCount",
            "updatedCount",
            "deletedCount",
            "unchangedCount",
        ]
        .map(|count| answer[count].as_u64().unwrap_or(u64::MAX)))
    }

    /// Ada applies the project's default ladder to `members`: how many rules of each changed.
    async fn apply_default(&self, members: &[Uuid]) -> TestResult<Vec<Value>> {
        let results = self.answers_to_default(members).await?;
        Ok(results
            .into_iter()
            .map(|result| result["changedRuleCount"].clone())
            .collect())
    }

    /// The same: what she is answered about each of them.
    async fn answers_to_default(&self, members: &[Uuid]) -> TestResult<Vec<Value>> {
        let body = json!({ "userIds": members });
        let answer = self.post(ADA, "/paging-ladder/apply-default", body).await?;
        let results = answer["results"].as_array().cloned().unwrap_or_default();
        let about: Vec<&Value> = results.iter().map(|result| &result["userId"]).collect();
        assert_eq!(json!(about), json!(members));
        Ok(results)
    }

    /// The project's default ladder is an email after `minutes`.
    async fn default_to_email_after(&self, minutes: u32) -> TestResult {
        self.sql(format!(
            r#"UPDATE "Project" SET "defaultPagingLadder" =
                 '[{{"channel": "Email", "notifyAfterMinutes": {minutes}}}]'::jsonb
               WHERE "_id" = '{PROJ}'"#
        ))
        .await
    }

    /// Bob is paged by email at once, and after ten minutes through a custom channel that was
    /// turned off since.
    async fn page_bob_through_a_channel_that_is_off(&self) -> TestResult {
        let email = [("Email", BOB_EMAIL, 0)];
        self.save(BOB, BOB, &email, &[]).await?;
        self.sql(format!(
            r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "secret", "isEnabled")
               VALUES ('{PAGER}', 1, 'Old pager', 'secret', FALSE);
               INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "alertSeverityId", "customNotificationChannelId", "notifyAfterMinutes")
               SELECT 1, "projectId", "userId", "ruleType", "incidentSeverityId", "alertSeverityId", '{PAGER}', 10
               FROM "UserNotificationRule" WHERE "userId" = '{BOB}'"#
        ))
        .await
    }

    async fn rules(&self, of: Uuid) -> TestResult<Vec<Rule>> {
        Ok(sqlx::query_as(
            r#"SELECT "_id", "ruleType", COALESCE("incidentSeverityId", "alertSeverityId"),
                   COALESCE("userWebhookId", "userEmailId", "userSmsId", "userPushId",
                            "customNotificationChannelId"),
                   "notifyAfterMinutes", "pushNotificationLevel", "repeatEveryMinutes"
               FROM "UserNotificationRule" WHERE "userId" = $1 AND "deletedAt" IS NULL
               ORDER BY "_id""#,
        )
        .bind(of)
        .fetch_all(&self.pool)
        .await?)
    }

    /// How many emails told `person` that an administrator changed their ladder.
    fn emails_to(&self, person: Uuid) -> usize {
        let sent = self.told.sent();
        sent.iter()
            .filter(|it| it.kind == "adminRuleChange" && it.target_id == person.to_string())
            .count()
    }
}

fn ids_of(rules: &[Rule], method: Uuid) -> BTreeSet<Uuid> {
    rules
        .iter()
        .filter(|rule| rule.3 == method)
        .map(|rule| rule.0)
        .collect()
}

/// Rules used to be deleted and written anew by every save, also by one that changed nothing.
#[tokio::test]
async fn a_saved_ladder_writes_only_what_differs_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    // A severity in the archive keeps the rules it has.
    world
        .sql(format!(
            r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes")
               VALUES (1, '{PROJ}', '{BOB}', '{ON_INCIDENTS}', '{RETIRED}', '{BOB_EMAIL}', 60)"#
        ))
        .await?;
    let (email, sms) = (("Email", BOB_EMAIL, 0), ("SMS", BOB_SMS, 5));
    assert_eq!(
        world.save(BOB, BOB, &[email, sms], &[]).await?,
        [12, 0, 0, 0]
    );
    let first = world.rules(BOB).await?;
    assert_eq!(first.len(), 2 * CARDS + 1);

    // The same steps again, in another order and one of them twice.
    assert_eq!(
        world.save(BOB, BOB, &[sms, email, sms], &[]).await?,
        [0, 0, 0, 12]
    );
    assert_eq!(world.rules(BOB).await?, first);

    // The text message comes later: its rules say so, and stay the rules they are.
    let later = ("SMS", BOB_SMS, 10);
    assert_eq!(
        world.save(BOB, BOB, &[email, later], &[]).await?,
        [0, 6, 0, 6]
    );
    let expected: Vec<Rule> = first
        .iter()
        .cloned()
        .map(|mut rule| {
            if rule.3 == BOB_SMS {
                rule.4 = 10;
            }
            rule
        })
        .collect();
    assert_eq!(world.rules(BOB).await?, expected);

    // And goes, but on the card he keeps.
    let kept = (ON_INCIDENTS, MINOR);
    assert_eq!(world.save(BOB, BOB, &[email], &[kept]).await?, [0, 0, 5, 5]);
    let expected: Vec<Rule> = expected
        .into_iter()
        .filter(|rule| rule.3 != BOB_SMS || (rule.1 == ON_INCIDENTS && rule.2 == MINOR))
        .collect();
    assert_eq!(world.rules(BOB).await?, expected);

    // Two saves at a time add each rule once.
    let steps = [("Email", CY_EMAIL, 0), ("Push", CY_PHONE, 5)];
    let (one, other) = tokio::try_join!(
        world.save(CY, CY, &steps, &[]),
        world.save(CY, CY, &steps, &[])
    )?;
    assert_eq!(one[0] + other[0], 12, "{one:?} {other:?}");
    assert_eq!(world.rules(CY).await?.len(), 2 * CARDS);
    Ok(())
}

/// A long ladder is written in a few statements, whatever a save adds, changes and deletes: it
/// holds one of the connections that everybody waits for.
#[tokio::test]
async fn a_long_ladder_is_written_in_a_few_statements_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world
        .sql(
            r#"CREATE TABLE "Statements" ("of" text NOT NULL);
               CREATE FUNCTION count_statement() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN INSERT INTO "Statements" VALUES (TG_OP); RETURN NULL; END $$;
               CREATE TRIGGER count_statements AFTER INSERT OR UPDATE OR DELETE
                 ON "UserNotificationRule" FOR EACH STATEMENT EXECUTE FUNCTION count_statement();"#
                .to_string(),
        )
        .await?;
    let emails = |waits: &[std::ops::Range<u32>]| -> Vec<(&str, Uuid, u32)> {
        let waits = waits.iter().cloned().flatten();
        waits.map(|wait| ("Email", BOB_EMAIL, wait)).collect()
    };
    let first = emails(&[0..10, 10..40]);
    assert_eq!(world.save(BOB, BOB, &first, &[]).await?, [240, 0, 0, 0]);

    // Of each card's 40 emails 30 stay, five come later and five go; a text message is new.
    let mut then = emails(&[10..40, 50..55]);
    then.push(("SMS", BOB_SMS, 3));
    assert_eq!(world.save(BOB, BOB, &then, &[]).await?, [6, 30, 30, 180]);
    let waits: BTreeSet<(Uuid, i32)> = then
        .iter()
        .map(|(_, method, wait)| (*method, *wait as i32))
        .collect();
    let rules = world.rules(BOB).await?;
    assert_eq!(rules.len(), CARDS * waits.len());
    for card in rules.chunk_by(|a, b| (&a.1, a.2) == (&b.1, b.2)) {
        assert!(card.iter().all(|rule| waits.contains(&(rule.3, rule.4))));
    }

    let statements: Vec<String> = sqlx::query_scalar(r#"SELECT "of" FROM "Statements""#)
        .fetch_all(&world.pool)
        .await?;
    assert!(statements.len() <= 6, "{} statements", statements.len());
    Ok(())
}

/// A ladder of more rules than anybody is paged by is refused, and their rules stay. Whoever has
/// as many already can still save them.
#[tokio::test]
async fn a_ladder_of_more_rules_than_anybody_is_paged_by_is_refused_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world
        .sql(format!(
            r#"INSERT INTO "UserWebhook" ("version", "projectId", "userId", "name", "webhookUrl")
               SELECT 1, '{PROJ}', '{BOB}', 'Pager ' || n, 'https://hooks.example.com/bob/' || n
               FROM generate_series(1, 60) n"#
        ))
        .await?;
    let email = [("Email", BOB_EMAIL, 0)];
    assert_eq!(world.save(BOB, BOB, &email, &[]).await?, [6, 0, 0, 0]);

    let steps: Vec<Value> = (0..30)
        .map(|wait| json!({ "methodType": "Webhook", "notifyAfterMinutes": wait }))
        .collect();
    let ladder = json!({ "steps": steps });
    let (status, answer) = world
        .send(BOB, "/paging-ladder/apply", ladder.clone())
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let why = "This ladder comes to more than 10000 notification rules: one for each of its steps, on each notification method and for each severity. Take steps out of it, or remove notification methods that are not used, then save.";
    assert_eq!(answer["message"], why, "{answer}");
    assert_eq!(world.rules(BOB).await?.len(), CARDS);

    world
        .sql(format!(
            r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "alertSeverityId", "userWebhookId", "notifyAfterMinutes")
               SELECT 1, card."projectId", card."userId", card."ruleType", card."incidentSeverityId",
                   card."alertSeverityId", hook."_id", wait
               FROM "UserNotificationRule" card, "UserWebhook" hook, generate_series(0, 29) wait
               WHERE card."userId" = '{BOB}'"#
        ))
        .await?;
    let answer = world.post(BOB, "/paging-ladder/apply", ladder).await?;
    assert_eq!(answer["unchangedCount"], 61 * 30 * CARDS, "{answer}");
    assert_eq!(answer["deletedCount"], CARDS, "{answer}");
    Ok(())
}

/// The default was applied anew each time, its members told of a change that was none.
#[tokio::test]
async fn a_default_ladder_applied_again_changes_nothing_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world
        .sql(format!(
            r#"UPDATE "Project" SET "defaultPagingLadder" = '[
                 {{"channel": "Email", "notifyAfterMinutes": 0}},
                 {{"channel": "Push", "notifyAfterMinutes": 5, "pushNotificationLevel": "Standard", "repeatEveryMinutes": 10}}
               ]'::jsonb WHERE "_id" = '{PROJ}'"#
        ))
        .await?;
    // Bob has no phone, so he keeps his text message until he has.
    world
        .save(
            BOB,
            BOB,
            &[("Email", BOB_EMAIL, 0), ("SMS", BOB_SMS, 5)],
            &[],
        )
        .await?;
    let of_bob = world.rules(BOB).await?;
    assert_eq!(world.apply_default(&[BOB, CY]).await?, [0, 12]);
    assert_eq!(world.rules(BOB).await?, of_bob);
    let of_cy = world.rules(CY).await?;
    for (_, _, _, method, wait, level, repeat) in &of_cy {
        let how = (*wait, level.as_str(), *repeat);
        if *method == CY_PHONE {
            assert_eq!(how, (5, "Standard", 10));
        } else {
            assert_eq!(how, (0, "Critical", 0));
        }
    }
    assert_eq!((world.emails_to(BOB), world.emails_to(CY)), (0, 1));

    assert_eq!(world.apply_default(&[BOB, CY]).await?, [0, 0]);
    assert_eq!(world.rules(CY).await?, of_cy);
    assert_eq!((world.emails_to(BOB), world.emails_to(CY)), (0, 1));
    Ok(())
}

/// Sends an open page's rules when their time comes, as the job of every minute does. A webhook
/// may be on this machine.
pub(crate) struct PageSender {
    pool: PgPool,
    service: PgService,
    cache: Arc<LocalCacheBackend>,
    dispatcher: LiveNotificationDispatcher,
}

impl PageSender {
    pub(crate) fn new(pool: &PgPool, mail: Option<Arc<MailService>>) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(256));
        let webhooks = SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        };
        Self {
            pool: pool.clone(),
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            ),
            cache: Arc::clone(&cache),
            dispatcher: LiveNotificationDispatcher::new(pool.clone(), mail, SECRET, None)
                .with_webhook_ssrf_policy(webhooks)
                .with_cache(cache),
        }
    }

    /// The same, where Twilio is at `address`.
    pub(crate) fn with_twilio_at(mut self, address: &str) -> Self {
        self.dispatcher = self.dispatcher.with_twilio_base_url(address);
        self
    }

    pub(crate) async fn run(&self, now: DateTime<Utc>) -> TestResult {
        let deps = UserOnCallPendingDeps {
            pool: &self.pool,
            service: &self.service,
            cache: self.cache.as_ref(),
            dispatcher: &self.dispatcher,
        };
        execute_pending_user_on_call_logs(deps, now, &|| false).await?;
        on_their_way::finish().await;
        Ok(())
    }
}

/// A web server that takes every call: its address, and what counts them.
pub(crate) async fn webhook_server() -> TestResult<(String, Arc<AtomicUsize>)> {
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}/", listener.local_addr()?);
    let counted = Arc::clone(&calls);
    let hook = Router::new().fallback(move || async move {
        counted.fetch_add(1, Ordering::SeqCst);
        "ok"
    });
    tokio::spawn(async move {
        let _ = axum::serve(listener, hook).await;
    });
    Ok((address, calls))
}

/// Starts a page of `person`'s about an incident of `severity`, as of `at`.
pub(crate) async fn start_page(
    pool: &PgPool,
    project: Uuid,
    person: Uuid,
    severity: Uuid,
    at: DateTime<Utc>,
) -> TestResult {
    // One id for each row there is one of: they are in tables of their own.
    let id = Uuid::from_u128(0x5555_5555_5555_4555_8555_5555_5555_5555);
    sqlx::raw_sql(AssertSqlSafe(format!(
        r##"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{id}', 1, '{project}', 'Primary', 'primary');
           INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ('{id}', 1, '{project}', '{id}', 'Level 1', 1, 60);
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ('{id}', 1, '{project}', 'Identified', 'identified', '#ff0000', 1, TRUE);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix")
           VALUES ('{id}', 1, '{project}', 'Checkout is down', 'checkout', '{id}', '{severity}', 1, '#1');
           INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "triggeredByIncidentId", "onCallPolicyExecutionRepeatCount")
           VALUES ('{id}', 1, '{project}', '{id}', 'Executing', 'Paging', 'Incident Created', '{id}', 1);
           INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId", "userNotificationEventType", "status", "statusMessage", "alertSentToUserId")
           VALUES ('{id}', 1, '{project}', '{id}', '{id}', '{id}', 'Incident Created', 'Executing', 'Sending', '{person}');
           INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "onCallDutyPolicyEscalationRuleId",
               "userId", "userNotificationEventType", "status", "statusMessage", "triggeredByIncidentId", "executedNotificationRules", "createdAt")
           VALUES ('{id}', 1, '{project}', '{id}', '{id}', '{id}', '{id}', '{person}', 'Incident Created', 'Executing', 'Paging', '{id}', '{{}}'::jsonb, '{at}');"##,
        at = at.to_rfc3339()
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// An open page remembers what it sent by the rules that sent it. Written anew, they were rules
/// it had not sent: a phone rang again for a save that changed nothing about it.
#[tokio::test]
async fn an_open_page_does_not_page_again_for_a_saved_ladder_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (address, calls) = webhook_server().await?;
    world
        .sql(format!(
            r#"UPDATE "UserWebhook" SET "webhookUrl" = '{address}' WHERE "_id" = '{BOB_HOOK}'"#
        ))
        .await?;
    let start = Utc::now() - Duration::minutes(1);
    start_page(&world.pool, PROJ, BOB, CRITICAL, start).await?;
    let sender = PageSender::new(&world.pool, None);
    let run_rules = |minutes: i64| sender.run(start + Duration::minutes(minutes));

    let hook = ("Webhook", BOB_HOOK, 0);
    world
        .save(BOB, BOB, &[hook, ("Email", BOB_EMAIL, 60)], &[])
        .await?;
    run_rules(1).await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Bob saves his ladder with an earlier email.
    let earlier = ("Email", BOB_EMAIL, 45);
    world.save(BOB, BOB, &[hook, earlier], &[]).await?;
    run_rules(2).await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Ada applies the default to him.
    world
        .sql(format!(
            r#"UPDATE "Project" SET "defaultPagingLadder" = '[
                 {{"channel": "Webhook", "notifyAfterMinutes": 0}},
                 {{"channel": "Email", "notifyAfterMinutes": 30}}
               ]'::jsonb WHERE "_id" = '{PROJ}'"#
        ))
        .await?;
    assert_eq!(world.apply_default(&[BOB]).await?, [CARDS]);
    run_rules(3).await?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

/// Somebody who takes over an administrator's account can send another person's pages elsewhere:
/// the audit log says which rules they changed.
#[tokio::test]
async fn an_administrators_ladder_change_is_told_rule_by_rule_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let audit = &world.audit;
    // Bob's own ladder is his own business.
    world
        .save(
            BOB,
            BOB,
            &[("Email", BOB_EMAIL, 0), ("SMS", BOB_SMS, 5)],
            &[],
        )
        .await?;
    world
        .save(
            BOB,
            BOB,
            &[("Email", BOB_EMAIL, 1), ("SMS", BOB_SMS, 5)],
            &[],
        )
        .await?;
    assert!(audit.events().is_empty() && audit.updates().is_empty());
    assert_eq!(world.emails_to(BOB), 0);

    // Ada has his email come later, his webhook called, and his text message stopped.
    let before = world.rules(BOB).await?;
    let steps = [("Email", BOB_EMAIL, 30), ("Webhook", BOB_HOOK, 0)];
    assert_eq!(world.save(ADA, BOB, &steps, &[]).await?, [6, 6, 6, 0]);
    let after = world.rules(BOB).await?;
    let entries_of = |operation: &str| -> BTreeSet<Uuid> {
        let events = audit.events();
        let ids = events.iter().filter(|event| event.operation == operation);
        ids.filter_map(|event| Uuid::parse_str(&event.record_id).ok())
            .collect()
    };
    assert_eq!(entries_of("create"), ids_of(&after, BOB_HOOK));
    assert_eq!(entries_of("delete"), ids_of(&before, BOB_SMS));
    let deleted = audit.deletes();
    assert_eq!(deleted.len(), CARDS);
    for (event, rule) in &deleted {
        assert_eq!(rule["_id"], event.record_id);
        assert_eq!(rule["userSmsId"], BOB_SMS.to_string());
        assert_eq!(rule["notifyAfterMinutes"], 5);
    }
    let updates = audit.updates();
    let changed: BTreeSet<Uuid> = updates
        .iter()
        .filter_map(|update| Uuid::parse_str(&update.event.record_id).ok())
        .collect();
    assert_eq!((updates.len(), changed), (CARDS, ids_of(&after, BOB_EMAIL)));
    for update in &updates {
        assert_eq!(json!(update.before), json!({ "notifyAfterMinutes": 1 }));
        assert_eq!(json!(update.after), json!({ "notifyAfterMinutes": 30 }));
    }
    let events = audit.events();
    for event in events.iter().chain(updates.iter().map(|it| &it.event)) {
        assert_eq!(event.table_name, "UserNotificationRule");
        assert_eq!(event.user_id, Some(ADA.to_string()));
        assert_eq!(event.tenant_id, Some(PROJ.to_string()));
    }
    assert_eq!(world.emails_to(BOB), 1);

    // The same again changes no rule, so there is nothing to tell.
    assert_eq!(world.save(ADA, BOB, &steps, &[]).await?, [0, 0, 0, 12]);
    assert_eq!((audit.events().len(), audit.updates().len()), (12, 6));
    assert_eq!(world.emails_to(BOB), 1);

    // The default, applied to two members: Cy gets rules, and Bob loses those of his webhook.
    world
        .sql(format!(
            r#"UPDATE "Project" SET "defaultPagingLadder" = '[{{"channel": "Email", "notifyAfterMinutes": 30}}]'::jsonb
               WHERE "_id" = '{PROJ}'"#
        ))
        .await?;
    assert_eq!(world.apply_default(&[BOB, CY]).await?, [CARDS, CARDS]);
    let events: Vec<(String, Uuid)> = audit
        .events()
        .split_off(12)
        .into_iter()
        .map(|event| Ok((event.operation, Uuid::parse_str(&event.record_id)?)))
        .collect::<TestResult<_>>()?;
    let (of_bob, of_cy) = events.split_at(CARDS);
    let ids = |events: &[(String, Uuid)], operation: &str| -> BTreeSet<Uuid> {
        let told = events.iter().filter(|(told, _)| told == operation);
        told.map(|(_, id)| *id).collect()
    };
    assert_eq!(ids(of_bob, "delete"), ids_of(&after, BOB_HOOK));
    assert_eq!(
        ids(of_cy, "create"),
        ids_of(&world.rules(CY).await?, CY_EMAIL)
    );
    assert_eq!(audit.updates().len(), 6);
    Ok(())
}

/// #20730: turning a custom channel off changes nobody's rules. Whoever has it can save their
/// ladder and gets the default one, and keeps its step. Whoever has not cannot add it now.
#[tokio::test]
async fn a_channel_that_is_off_stays_in_a_saved_ladder_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.page_bob_through_a_channel_that_is_off().await?;
    let of_the_pager = ids_of(&world.rules(BOB).await?, PAGER);
    assert_eq!(of_the_pager.len(), CARDS);
    let pager = ("Custom Channel", PAGER, 10);

    // He gives himself more time for the email.
    let steps = [("Email", BOB_EMAIL, 5), pager];
    assert_eq!(world.save(BOB, BOB, &steps, &[]).await?, [0, 6, 0, 6]);
    assert_eq!(ids_of(&world.rules(BOB).await?, PAGER), of_the_pager);

    world.default_to_email_after(30).await?;
    let answers = world.answers_to_default(&[BOB]).await?;
    assert_eq!(answers[0]["outcome"], "Applied", "{answers:?}");
    assert_eq!(answers[0]["keptChannels"], json!(["Custom Channel"]));
    assert_eq!(ids_of(&world.rules(BOB).await?, PAGER), of_the_pager);

    let body = json!({ "steps": [{ "methodType": pager.0, "methodId": pager.1, "notifyAfterMinutes": pager.2 }] });
    let (status, answer) = world.send(CY, "/paging-ladder/apply", body).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert!(world.rules(CY).await?.is_empty());

    // He can take it out himself, as any step.
    let email = [("Email", BOB_EMAIL, 30)];
    assert_eq!(world.save(BOB, BOB, &email, &[]).await?, [0, 0, 6, 6]);
    Ok(())
}

/// #17466: an administrator applies the default ladder to many people at a time. Somebody whose
/// ladder names a custom channel that is gone since is refused, and those after them get the
/// ladder all the same.
#[tokio::test]
async fn a_member_the_default_is_refused_for_stops_nobody_else_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.page_bob_through_a_channel_that_is_off().await?;
    world
        .sql(format!(
            r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
               VALUES ('{ADA_EMAIL}', 1, '{PROJ}', '{ADA}', 'ada@example.com', TRUE, '000000');
               UPDATE "CustomNotificationChannel" SET "deletedAt" = now()"#
        ))
        .await?;
    world.default_to_email_after(30).await?;
    let of_bob = world.rules(BOB).await?;
    assert_eq!(of_bob.len(), 2 * CARDS);

    let answers = world.answers_to_default(&[CY, BOB, ADA]).await?;
    assert_eq!(answers[0]["outcome"], "Applied");
    assert_eq!(
        answers[1],
        json!({
            "userId": BOB, "outcome": "Failed", "appliedSteps": [], "leftOutChannels": [],
            "keptChannels": [], "changedRuleCount": 0,
            "message": "A step names a notification method that is not verified, or is not theirs in this project. Verify it in Notification Methods, or choose another method, then save.",
        })
    );
    assert_eq!(answers[2]["outcome"], "Applied");
    for (person, method) in [(CY, CY_EMAIL), (ADA, ADA_EMAIL)] {
        let rules = world.rules(person).await?;
        assert_eq!(rules.len(), CARDS);
        assert!(rules.iter().all(|rule| (rule.3, rule.4) == (method, 30)));
    }
    assert_eq!(world.rules(BOB).await?, of_bob);
    assert_eq!((world.emails_to(CY), world.emails_to(BOB)), (1, 0));
    Ok(())
}

/// #17466: what went wrong at the server is for its log. The administrator reads for whom it
/// failed, and the next person gets the ladder.
#[tokio::test]
async fn a_member_the_database_fails_for_stops_nobody_else_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.default_to_email_after(30).await?;
    world
        .sql(format!(
            r#"CREATE FUNCTION refuse_bob() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN RAISE EXCEPTION 'the disk is full'; END $$;
               CREATE TRIGGER refuse_bob BEFORE INSERT ON "UserNotificationRule" FOR EACH ROW
               WHEN (NEW."userId" = '{BOB}') EXECUTE FUNCTION refuse_bob()"#
        ))
        .await?;

    let log = CapturedLog::default();
    let answers = {
        let _listening = log.listen();
        world.answers_to_default(&[BOB, CY]).await?
    };
    assert_eq!(answers[0]["outcome"], "Failed");
    assert_eq!(
        answers[0]["message"],
        "The default ladder could not be applied to this member. Try again, or open their How to Reach Me."
    );
    assert_eq!(answers[1]["outcome"], "Applied");
    assert!(world.rules(BOB).await?.is_empty());
    assert_eq!(world.rules(CY).await?.len(), CARDS);
    let errors: Vec<String> = log
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("ERROR"))
        .collect();
    // What the database said, and whom it failed for.
    assert!(
        errors.iter().any(|line| line.contains("the disk is full")),
        "{errors:?}"
    );
    let failed_for: Vec<&String> = errors
        .iter()
        .filter(|line| line.contains("could not be applied to a member"))
        .collect();
    assert_eq!(failed_for.len(), 1, "{errors:?}");
    assert!(failed_for[0].contains(&BOB.to_string()), "{errors:?}");
    Ok(())
}

/// #17466: an API client names people who are no members, some of them or all.
#[tokio::test]
async fn the_default_fails_for_whoever_is_not_a_member_pg() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.default_to_email_after(30).await?;
    let [dee, eve] = [Uuid::from_u128(1), Uuid::from_u128(2)];
    for people in [vec![dee, eve], vec![dee, CY]] {
        for answer in world.answers_to_default(&people).await? {
            if answer["userId"] == json!(CY) {
                assert_eq!(answer["outcome"], "Applied");
                continue;
            }
            assert_eq!(answer["outcome"], "Failed");
            assert_eq!(
                answer["message"],
                "This person is not a member of this project."
            );
        }
    }
    Ok(())
}

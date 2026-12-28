//! The hooks of `ou_domain_platform::security_data_hooks`, run by a `PgService` over a database
//! copied from Node's baseline, as the server runs them: a block and an automatic response
//! policy are stored, refused in Node's words, recorded on their case's timeline and queued for
//! as Node's services store, refuse, record and queue them.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, PgHookRegistry, PgRow,
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::security_automatic_response_policy::{
    SecurityAutomaticResponsePolicyHooks, CHOOSE_MODE_MESSAGE, KIND_NEVER_CHANGES_MESSAGE,
    MATCH_NAMES_NOTHING_MESSAGE, NAME_REQUIRED_MESSAGE, NOT_AN_ACTION_MESSAGE,
    NOT_A_DURATION_MESSAGE, ONE_AT_A_TIME_MESSAGE, READY_POLICY_FIXED_MESSAGE,
};
use ou_domain_platform::security_data_hooks::security_block::{
    BlockDestination, BlockTargets, DestinationsFound, ProtectionCheck, SecurityBlockHooks,
    UnreadBlockTargets, ACKNOWLEDGES_UNCHECKED_NETWORK_KEY,
};
use ou_domain_platform::security_data_hooks::security_block_rules::{
    asn_takes_admin_message, asn_unchecked_message, Action, IndicatorType, IndicatorValue,
    ACTION_NEVER_CHANGES_MESSAGE, CHALLENGE_ONLY_ADDRESSES_MESSAGE,
    CHALLENGE_ONLY_AT_THE_EDGE_MESSAGE, CHOOSE_ACTION_MESSAGE, CHOOSE_REACH_MESSAGE,
    ENTER_VALUE_MESSAGE, EXPIRY_IN_THE_PAST_MESSAGE, EXPIRY_TOO_FAR_MESSAGE, LIFT_ONLY_MESSAGE,
    NEEDS_A_PROJECT_MESSAGE, NOT_DELETABLE_MESSAGE, REACH_NEVER_CHANGES_MESSAGE,
    REASON_TOO_LONG_MESSAGE, UNTIL_LIFTED_TAKES_ADMIN_MESSAGE, VALUE_NEVER_CHANGES_MESSAGE,
    WILDCARD_DOMAIN_MESSAGE,
};
use ou_domain_platform::security_data_hooks::security_blocklist_jobs::{
    queue_reconciles, take_whole_pass_request, ReconcileOptions,
};
use ou_domain_platform::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use ou_domain_platform::security_data_hooks::security_case_step_checks::request_check;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration as Wait;
use tracing::instrument::WithSubscriber;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Setup<T> = Result<Option<T>, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// A Security Member of the project.
const ADA: &str = "44444444-4444-4444-8444-444444444444";
/// A Security Admin of the project.
const BO: &str = "55555555-5555-4555-8555-555555555555";
const API_KEY: &str = "66666666-6666-4666-8666-666666666666";
const STATUS: &str = "77777777-7777-4777-8777-777777777777";
const PRIORITY: &str = "88888888-8888-4888-8888-888888888888";
/// An open case.
const CASE: &str = "99999999-9999-4999-8999-999999999999";
/// A closed case.
const CLOSED_CASE: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

const RED: &str = "#ef4444";
const GRAY: &str = "#6b7280";
const NOTHING_ENFORCES: &str = " Nothing enforces the blocklist yet, so it is not blocked anywhere: connect Cloudflare, AWS WAF, Azure WAF, Cloud Armor or a firewall that reads a list.";

/// A place a test's blocklist is enforced at.
#[derive(Debug, Clone, Copy)]
struct Destination {
    every_machine: bool,
    supports: bool,
}

impl BlockDestination for Destination {
    fn enforces_on_every_machine(&self) -> bool {
        self.every_machine
    }

    fn supports(&self, _indicator_type: IndicatorType, _action: Action, _value: &str) -> bool {
        self.supports
    }
}

/// What a test's blocks meet.
#[derive(Debug, Clone)]
struct Targets {
    protection: ProtectionCheck,
    destinations: Vec<Destination>,
    failed: bool,
}

impl Targets {
    /// Nothing protects anything, and nothing enforces the blocklist.
    fn clear() -> Self {
        Self {
            protection: ProtectionCheck::Clear,
            destinations: Vec::new(),
            failed: false,
        }
    }

    /// Nothing protects anything, and the places blocklists are enforced at could not be
    /// listed.
    fn unlisted() -> Self {
        Self {
            failed: true,
            ..Self::clear()
        }
    }

    fn with(destinations: &[Destination]) -> Self {
        Self {
            destinations: destinations.to_vec(),
            ..Self::clear()
        }
    }
}

#[async_trait]
impl BlockTargets for Targets {
    async fn find_protection(
        &self,
        _ctx: HookContext<'_>,
        _project_id: &str,
        _value: &IndicatorValue,
        _props: &InteractionProps,
    ) -> ProtectionCheck {
        self.protection.clone()
    }

    async fn find_destinations(
        &self,
        _ctx: HookContext<'_>,
        _project_id: &str,
    ) -> DestinationsFound {
        DestinationsFound {
            destinations: self
                .destinations
                .iter()
                .map(|destination| Box::new(*destination) as Box<dyn BlockDestination>)
                .collect(),
            failed_providers: if self.failed {
                vec!["Cloudflare".to_string()]
            } else {
                Vec::new()
            },
        }
    }
}

/// A cache that cannot be reached.
#[derive(Debug)]
struct UnreachableCache;

#[async_trait]
impl CacheBackend for UnreachableCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Wait) -> Result<(), CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
}

#[async_trait]
impl AtomicCacheBackend for UnreachableCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: Wait,
    ) -> Result<bool, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
}

/// A database copied from Node's baseline, holding the project, its people, an open and a
/// closed case, and the worker queue.
async fn database() -> Setup<(TestPgDatabase, PgPool)> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Acme', 'acme')"#)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    for (id, email) in [(ADA, "ada@example.com"), (BO, "bo@example.com")] {
        sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1::uuid, 1, $2, $2)"#)
            .bind(id)
            .bind(email)
            .execute(&pool)
            .await?;
    }
    for (table, id, name) in [
        ("SecurityCaseStatus", STATUS, "Open"),
        ("SecurityCasePriority", PRIORITY, "High"),
    ] {
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1::uuid, 1, $2::uuid, $3, $3, '#3b82f6', 1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(PROJECT)
            .bind(name)
            .execute(&pool)
            .await?;
    }
    for (id, closed_at) in [(CASE, None), (CLOSED_CASE, Some(Utc::now()))] {
        sqlx::query(
            r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "closedAt") VALUES ($1::uuid, 1, $2::uuid, 'Beaconing', $3::uuid, $4::uuid, $5)"#,
        )
        .bind(id)
        .bind(PROJECT)
        .bind(STATUS)
        .bind(PRIORITY)
        .bind(closed_at)
        .execute(&pool)
        .await?;
    }
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    Ok(Some((database, pool)))
}

/// A `PgService` on a fresh database, running the hooks with `targets`, and what it reaches.
struct Harness {
    _database: TestPgDatabase,
    pool: PgPool,
    cache: Arc<LocalCacheBackend>,
    service: PgService,
}

impl Harness {
    async fn start(targets: Targets) -> Setup<Self> {
        let Some((database, pool)) = database().await? else {
            return Ok(None);
        };
        let cache = Arc::new(LocalCacheBackend::new(100));
        let deps = SecurityDataHookDeps::new(Some(pool.clone()), Some(cache.clone()));
        let mut hooks = PgHookRegistry::new();
        let block = SecurityBlockHooks::new(deps, Arc::new(targets));
        hooks.register("SecurityBlock", Arc::new(block))?;
        hooks.register(
            "SecurityAutomaticResponsePolicy",
            Arc::new(SecurityAutomaticResponsePolicyHooks),
        )?;
        let service = service(&pool, hooks);
        Ok(Some(Self {
            _database: database,
            pool,
            cache,
            service,
        }))
    }

    async fn create(
        &self,
        table: &str,
        data: Value,
        props: &InteractionProps,
    ) -> Result<String, DbError> {
        let created = self
            .service
            .create(table_of(table)?, object(data), props, Vec::new())
            .await?;
        Ok(created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    async fn block(&self, data: Value, props: &InteractionProps) -> Result<String, DbError> {
        self.create("SecurityBlock", data, props).await
    }

    async fn update(
        &self,
        table: &str,
        id: &str,
        data: Value,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let id = Uuid::parse_str(id).map_err(|error| DbError::BadData(error.to_string()))?;
        self.service
            .update_one_by_id(table_of(table)?, id, object(data), None, props)
            .await
    }

    async fn row(&self, table: &str, id: &str) -> Result<PgRow, Box<dyn std::error::Error>> {
        let sql =
            format!(r#"SELECT row_to_json(t)::jsonb FROM "{table}" t WHERE "_id" = $1::uuid"#);
        let (row,): (Value,) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        Ok(object(row))
    }

    /// The case's timeline: each entry's Markdown, color, person and kind.
    async fn feed(
        &self,
        case: &str,
    ) -> Result<Vec<(String, String, Option<String>, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "displayColor", "userId"::text, "securityCaseFeedEventType" FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1::uuid ORDER BY "createdAt", "_id""#,
        )
        .bind(case)
        .fetch_all(&self.pool)
        .await
    }

    /// The jobs queued: each one's key, payload, attempts and how long it waits, in seconds.
    async fn jobs(&self) -> Result<Vec<(Option<String>, Value, i32, f64)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "waiting_dedup_key", "payload", "max_attempts", EXTRACT(EPOCH FROM ("available_at" - "created_at"))::float8 FROM "ou_jobs" ORDER BY "id""#,
        )
        .fetch_all(&self.pool)
        .await
    }

    async fn clear_jobs(&self) -> Result<(), sqlx::Error> {
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await
            .map(|_| ())
    }
}

/// A `PgService` on `pool` that runs `hooks`.
fn service(pool: &PgPool, hooks: PgHookRegistry) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )
}

fn table_of(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| DbError::Database(format!("no table {name}")))
}

/// An object from JSON.
fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The refusal `result` holds.
fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        other => format!("not refused in words: {other:?}"),
    }
}

/// `user`, signed in to the project, holding `permissions` there.
fn person(user: &str, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJECT.to_string()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .copied()
                .map(UserPermission::allow)
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn member() -> InteractionProps {
    person(ADA, &["SecurityMember"])
}

fn admin() -> InteractionProps {
    person(BO, &["SecurityAdmin"])
}

/// The project's API key, with what a Security Member may do.
fn api_key() -> InteractionProps {
    let mut props = InteractionProps::for_api_key(PROJECT, API_KEY, None::<&str>);
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("SecurityMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A master admin, asking about the project, who belongs to no project.
fn master_admin() -> InteractionProps {
    let mut props = InteractionProps::for_user(ADA, Some(PROJECT));
    props.is_master_admin = true;
    props.current_plan = Some(PlanType::Enterprise);
    props
}

fn at(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.get(column)
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

fn text<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column).and_then(Value::as_str)
}

/// Whether `moment` is `expected`, give or take `slack` seconds.
fn about(moment: Option<DateTime<Utc>>, expected: DateTime<Utc>, slack: i64) -> bool {
    moment.is_some_and(|moment| (moment - expected).num_seconds().abs() <= slack)
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339()
}

#[tokio::test]
async fn a_person_blocks_an_address_as_node_keeps_it() -> TestResult {
    let Some(h) = Harness::start(Targets::clear()).await? else {
        return Ok(());
    };
    let id = h
        .block(
            json!({"value": " 203.0.113.7 ", "securityCaseId": CASE}),
            &member(),
        )
        .await?;
    let row = h.row("SecurityBlock", &id).await?;
    assert_eq!(text(&row, "projectId"), Some(PROJECT));
    assert_eq!(text(&row, "value"), Some("203.0.113.7"));
    assert_eq!(text(&row, "indicatorType"), Some("IpAddress"));
    assert_eq!(text(&row, "action"), Some("Block"));
    assert_eq!(text(&row, "reach"), Some("Edge"));
    assert_eq!(text(&row, "state"), Some("Active"));
    assert_eq!(text(&row, "source"), Some("Person"));
    assert_eq!(row.get("reason"), Some(&Value::Null));
    let created = at(&row, "createdAt").ok_or("createdAt")?;
    assert!(
        about(at(&row, "expiresAt"), created + Duration::hours(24), 5),
        "{row:?}"
    );
    // Its case's timeline says so, as the person, and the case's steps are checked at once.
    let line = format!("🚫 Blocked `203.0.113.7` for 24 hours.{NOTHING_ENFORCES}");
    assert_eq!(
        h.feed(CASE).await?,
        vec![(
            line,
            RED.to_string(),
            Some(ADA.to_string()),
            "ResponseAction".to_string()
        )]
    );
    assert!(h
        .row("SecurityCase", CASE)
        .await?
        .get("nextStepCheckAt")
        .is_some_and(|at| !at.is_null()));
    let jobs = h.jobs().await?;
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    let (key, payload, attempts, wait) = &jobs[0];
    assert_eq!(
        key.as_deref(),
        Some(format!("security-case-step-check-{CASE}").as_str())
    );
    assert_eq!(payload["jobName"], "SecurityCases:CheckResponseStepsNow");
    assert_eq!(payload["isScheduledRun"], false);
    assert_eq!(
        payload["data"],
        json!({"projectId": PROJECT, "securityCaseId": CASE})
    );
    // Tried once, as Node's Worker queue tries a job no caller asks to retry.
    assert_eq!(*attempts, 1);
    assert!((*wait - 5.0).abs() < 1.0, "{wait}");
    let (key, payload, attempts, wait) = &jobs[1];
    assert_eq!(
        key.as_deref(),
        Some(format!("security-blocklist-reconcile-{PROJECT}").as_str())
    );
    assert_eq!(payload["jobName"], "SecurityBlocklist:ReconcileProject");
    assert_eq!(payload["data"], json!({"projectId": PROJECT}));
    assert_eq!(*attempts, 1);
    assert!(wait.abs() < 1.0, "{wait}");
    // The project's next pass is a whole one.
    let request = h
        .cache
        .get(&format!("SecurityBlocklistWholePass-{PROJECT}"))
        .await?;
    assert_eq!(request.as_deref(), Some("1"));
    Ok(())
}

#[tokio::test]
async fn a_value_a_person_may_not_block_is_refused_in_nodes_words() -> TestResult {
    let Some(h) = Harness::start(Targets::unlisted()).await? else {
        return Ok(());
    };
    let member = member();
    let soon = Utc::now() + Duration::hours(1);
    for (data, expected) in [
        (json!({}), ENTER_VALUE_MESSAGE.to_string()),
        (json!({"value": "*.evil.example"}), WILDCARD_DOMAIN_MESSAGE.to_string()),
        (
            json!({"value": "35.205.0.0/16"}),
            "35.205.0.0/16 is wider than a /24, which would block whole networks. Block single addresses or a narrower range, or ask a Security Admin to block it.".to_string(),
        ),
        (
            json!({"value": "AS14061"}),
            "AS14061 is a whole network, and blocking or challenging it reaches everyone it serves. Only a Security Admin, a Project Admin or a Project Owner can do it.".to_string(),
        ),
        (json!({"value": "203.0.113.7", "action": "Ban"}), CHOOSE_ACTION_MESSAGE.to_string()),
        (json!({"value": "203.0.113.7", "reach": "Machines"}), CHOOSE_REACH_MESSAGE.to_string()),
        (json!({"value": "evil.example", "action": "Challenge"}), CHALLENGE_ONLY_ADDRESSES_MESSAGE.to_string()),
        (
            json!({"value": "203.0.113.7", "action": "Challenge", "reach": "Everywhere"}),
            CHALLENGE_ONLY_AT_THE_EDGE_MESSAGE.to_string(),
        ),
        (json!({"value": "203.0.113.7", "expiresAt": null}), UNTIL_LIFTED_TAKES_ADMIN_MESSAGE.to_string()),
        (
            json!({"value": "203.0.113.7", "expiresAt": iso(Utc::now() - Duration::minutes(2))}),
            EXPIRY_IN_THE_PAST_MESSAGE.to_string(),
        ),
        (json!({"value": "203.0.113.7", "expiresAt": "soon"}), EXPIRY_IN_THE_PAST_MESSAGE.to_string()),
        (
            json!({"value": "203.0.113.7", "expiresAt": iso(Utc::now() + Duration::days(367))}),
            EXPIRY_TOO_FAR_MESSAGE.to_string(),
        ),
        (
            json!({"value": "203.0.113.7", "expiresAt": iso(soon), "reason": "x".repeat(501)}),
            REASON_TOO_LONG_MESSAGE.to_string(),
        ),
    ] {
        assert_eq!(refusal(h.block(data.clone(), &member).await), expected, "{data}");
    }
    // A network by its ASN is refused through a create even to an admin: OneUptime cannot
    // check what it holds.
    assert_eq!(
        refusal(h.block(json!({"value": "as14061"}), &admin()).await),
        "OneUptime cannot tell whether AS14061 holds your own servers or your users, so it did not block it. Challenge it from Campaigns, where a Security Admin can do it knowingly."
    );
    // A block needs its project.
    assert_eq!(
        refusal(
            h.block(json!({"value": "203.0.113.7"}), &InteractionProps::root())
                .await
        ),
        NEEDS_A_PROJECT_MESSAGE
    );
    let (count,): (i64,) = sqlx::query_as(r#"SELECT COUNT(*) FROM "SecurityBlock""#)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn an_admin_goes_past_what_everyone_may_and_oneuptime_keeps_to_it() -> TestResult {
    let Some(h) = Harness::start(Targets::unlisted()).await? else {
        return Ok(());
    };
    let wide = h
        .block(
            json!({"value": "35.205.0.0/16", "expiresAt": null, "reason": "  scanner farm  "}),
            &admin(),
        )
        .await?;
    let row = h.row("SecurityBlock", &wide).await?;
    assert_eq!(text(&row, "indicatorType"), Some("IpRange"));
    assert_eq!(row.get("expiresAt"), Some(&Value::Null));
    assert_eq!(text(&row, "reason"), Some("scanner farm"));
    let blank = h
        .block(json!({"value": "198.51.100.1", "reason": "   "}), &member())
        .await?;
    assert_eq!(
        h.row("SecurityBlock", &blank).await?.get("reason"),
        Some(&Value::Null)
    );
    let master = h
        .block(json!({"value": "2001:db8::/32"}), &master_admin())
        .await?;
    assert_eq!(
        text(&h.row("SecurityBlock", &master).await?, "value"),
        Some("2001:db8::/32")
    );
    // OneUptime's own writes keep to the largest range, but may keep a block until lifted.
    let mut root = InteractionProps::root();
    root.tenant_id = Some(PROJECT.to_string());
    assert_eq!(
        refusal(h.block(json!({"projectId": PROJECT, "value": "198.51.100.0/23"}), &root).await),
        "198.51.100.0/23 is wider than a /24, which would block whole networks. Block single addresses or a narrower range, or ask a Security Admin to block it."
    );
    let playbook = h
        .block(json!({"projectId": PROJECT, "value": "198.51.100.9", "expiresAt": null, "source": "Playbook"}), &root)
        .await?;
    let row = h.row("SecurityBlock", &playbook).await?;
    assert_eq!(row.get("expiresAt"), Some(&Value::Null));
    assert_eq!(text(&row, "source"), Some("Playbook"));
    let robot = h
        .block(
            json!({"projectId": PROJECT, "value": "198.51.100.10", "source": "Robot"}),
            &root,
        )
        .await?;
    assert_eq!(
        text(&h.row("SecurityBlock", &robot).await?, "source"),
        Some("Api")
    );
    let key = h
        .block(json!({"value": "198.51.100.11"}), &api_key())
        .await?;
    assert_eq!(
        text(&h.row("SecurityBlock", &key).await?, "source"),
        Some("Api")
    );
    // An end as the wire writes a date, kept to the millisecond.
    let ends = Utc::now() + Duration::days(3);
    let wire = json!({"_type": "DateTime", "value": ends.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)});
    let dated = h
        .block(
            json!({"value": "198.51.100.12", "expiresAt": wire}),
            &member(),
        )
        .await?;
    let kept = at(&h.row("SecurityBlock", &dated).await?, "expiresAt").ok_or("expiresAt")?;
    assert_eq!(kept.timestamp_millis(), ends.timestamp_millis());
    assert_eq!(kept.timestamp_subsec_micros() % 1000, 0);
    Ok(())
}

#[tokio::test]
async fn a_value_an_active_block_covers_is_already_blocked() -> TestResult {
    let Some(h) = Harness::start(Targets::unlisted()).await? else {
        return Ok(());
    };
    let member = member();
    h.block(json!({"value": "203.0.113.0/24"}), &member).await?;
    assert_eq!(
        refusal(h.block(json!({"value": "203.0.113.9"}), &member).await),
        "203.0.113.9 is already blocked: 203.0.113.0/24 covers it."
    );
    assert_eq!(
        refusal(h.block(json!({"value": "203.0.113.77/24"}), &member).await),
        "203.0.113.0/24 is already blocked."
    );
    h.block(json!({"value": "evil.example"}), &member).await?;
    assert_eq!(
        refusal(h.block(json!({"value": "Evil.Example."}), &member).await),
        "evil.example is already blocked."
    );
    // A range past its end, or lifted, covers nothing.
    for (value, state, expires) in [
        (
            "192.0.2.0/24",
            "Active",
            Some(Utc::now() - Duration::hours(1)),
        ),
        ("192.0.3.0/24", "Lifted", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value", "state", "expiresAt") VALUES ($1::uuid, 1, $2::uuid, 'IpRange', $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(PROJECT)
        .bind(value)
        .bind(state)
        .bind(expires)
        .execute(&h.pool)
        .await?;
    }
    h.block(json!({"value": "192.0.2.5"}), &member).await?;
    h.block(json!({"value": "192.0.3.5"}), &member).await?;
    // A block at the edge is no block on every machine.
    h.block(
        json!({"value": "192.0.2.5", "reach": "Everywhere"}),
        &member,
    )
    .await?;
    assert_eq!(
        refusal(
            h.block(
                json!({"value": "192.0.2.5", "reach": "Everywhere"}),
                &member
            )
            .await
        ),
        "192.0.2.5 is already blocked."
    );
    Ok(())
}

#[tokio::test]
async fn what_protects_a_value_and_what_could_hold_it_are_asked() -> TestResult {
    let protected = Targets {
        protection: ProtectionCheck::Protected {
            message: "203.0.113.7 is one of your own addresses: Acme's load balancer.".to_string(),
        },
        ..Targets::clear()
    };
    let Some(h) = Harness::start(protected).await? else {
        return Ok(());
    };
    assert_eq!(
        refusal(h.block(json!({"value": "203.0.113.7"}), &member()).await),
        "203.0.113.7 is one of your own addresses: Acme's load balancer."
    );
    let unread = Targets {
        protection: ProtectionCheck::Unread,
        ..Targets::clear()
    };
    let Some(h) = Harness::start(unread).await? else {
        return Ok(());
    };
    assert_eq!(
        refusal(h.block(json!({"value": "203.0.113.7"}), &member()).await),
        "OneUptime could not check whether 203.0.113.7 is one of your own addresses, so it did not block it. Try again in a minute."
    );
    assert_eq!(
        refusal(h.block(json!({"value": "evil.example"}), &member()).await),
        "OneUptime could not check whether evil.example is protected, so it did not block it. Try again in a minute."
    );
    // Nothing connected could hold a domain, a file or an address on every machine.
    let Some(h) = Harness::start(Targets::clear()).await? else {
        return Ok(());
    };
    assert_eq!(
        refusal(h.block(json!({"value": "evil.example"}), &member()).await),
        "Nothing you have connected blocks domains. Turn on Block domains, addresses and files with Defender on your Microsoft Defender XDR connection."
    );
    assert_eq!(
        refusal(h.block(json!({"value": "203.0.113.7", "reach": "Everywhere"}), &member()).await),
        "Nothing you have connected blocks an address on every machine. Turn on Block domains, addresses and files with Defender on your Microsoft Defender XDR connection, or block the address at the edge."
    );
    h.block(json!({"value": "203.0.113.7"}), &member()).await?;
    let endpoint = Destination {
        every_machine: true,
        supports: false,
    };
    let Some(h) = Harness::start(Targets::with(&[endpoint])).await? else {
        return Ok(());
    };
    assert_eq!(
        refusal(h.block(json!({"value": "3395856ce81f2b7382dee72602f798b642f14140"}), &member()).await),
        "Nothing you have connected blocks a file by its SHA-1 hash. Turn on Block domains, addresses and files with Defender on your Microsoft Defender XDR connection, or block the file by its SHA-256 or MD5 hash."
    );
    let edge = Destination {
        every_machine: false,
        supports: true,
    };
    let holder = Destination {
        every_machine: true,
        supports: true,
    };
    let Some(h) = Harness::start(Targets::with(&[endpoint, holder, edge])).await? else {
        return Ok(());
    };
    let file = h
        .block(json!({"value": "3395856ce81f2b7382dee72602f798b642f14140", "action": "BlockAndQuarantine"}), &member())
        .await?;
    let row = h.row("SecurityBlock", &file).await?;
    assert_eq!(text(&row, "indicatorType"), Some("FileSha1"));
    assert_eq!(text(&row, "reach"), Some("Everywhere"));
    assert_eq!(text(&row, "action"), Some("BlockAndQuarantine"));
    Ok(())
}

#[tokio::test]
async fn a_block_on_a_case_says_who_made_it_and_whether_anything_holds_it() -> TestResult {
    let endpoint = Destination {
        every_machine: true,
        supports: true,
    };
    let Some(h) = Harness::start(Targets::with(&[endpoint])).await? else {
        return Ok(());
    };
    // An endpoint product holds no block at the edge.
    h.block(
        json!({"value": "198.51.100.20", "securityCaseId": CASE, "reason": "C2 [beacon]"}),
        &api_key(),
    )
    .await?;
    let mut root = InteractionProps::root();
    root.tenant_id = Some(PROJECT.to_string());
    let data = json!({"projectId": PROJECT, "value": "198.51.100.21", "securityCase": {"_id": CASE}, "expiresAt": null, "source": "Playbook"});
    h.block(data, &root).await?;
    h.block(
        json!({"value": "198.51.100.22", "reach": "Everywhere", "securityCaseId": CASE}),
        &member(),
    )
    .await?;
    let lines: Vec<(String, Option<String>)> = h
        .feed(CASE)
        .await?
        .into_iter()
        .map(|(markdown, _, user, _)| (markdown, user))
        .collect();
    assert_eq!(
        lines,
        vec![
            (format!("🚫 An API key blocked `198.51.100.20` for 24 hours.{NOTHING_ENFORCES} Reason: C2 \\[beacon\\]"), None),
            (format!("🚫 A playbook blocked `198.51.100.21` until someone lifts it.{NOTHING_ENFORCES}"), None),
            ("🚫 Blocked `198.51.100.22` on every machine for 24 hours.".to_string(), Some(ADA.to_string())),
        ]
    );
    // A closed case keeps its timeline, but its steps are no longer checked.
    let Some(h) = Harness::start(Targets::unlisted()).await? else {
        return Ok(());
    };
    h.block(
        json!({"value": "evil.example", "securityCaseId": CLOSED_CASE}),
        &member(),
    )
    .await?;
    assert_eq!(h.feed(CLOSED_CASE).await?.len(), 1);
    assert_eq!(
        h.feed(CLOSED_CASE).await?[0].0,
        "🚫 Blocked `evil.example` for 24 hours."
    );
    assert_eq!(
        h.row("SecurityCase", CLOSED_CASE)
            .await?
            .get("nextStepCheckAt"),
        Some(&Value::Null)
    );
    assert_eq!(h.jobs().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_block_is_lifted_or_its_end_moved_and_never_changed_otherwise() -> TestResult {
    let Some(h) = Harness::start(Targets::clear()).await? else {
        return Ok(());
    };
    let member = member();
    let id = h
        .block(
            json!({"value": "203.0.113.50", "securityCaseId": CASE}),
            &member,
        )
        .await?;
    let root = InteractionProps::root();
    for (data, expected) in [
        (
            json!({"value": "203.0.113.51"}),
            VALUE_NEVER_CHANGES_MESSAGE,
        ),
        (
            json!({"indicatorType": "Domain"}),
            VALUE_NEVER_CHANGES_MESSAGE,
        ),
        (json!({"action": "Challenge"}), ACTION_NEVER_CHANGES_MESSAGE),
        (json!({"reach": "Everywhere"}), REACH_NEVER_CHANGES_MESSAGE),
        (json!({"state": "Expired"}), LIFT_ONLY_MESSAGE),
        (json!({"expiresAt": "soon"}), EXPIRY_IN_THE_PAST_MESSAGE),
        (
            json!({"liftReason": "y".repeat(501)}),
            REASON_TOO_LONG_MESSAGE,
        ),
    ] {
        assert_eq!(
            refusal(h.update("SecurityBlock", &id, data.clone(), &root).await),
            expected,
            "{data}"
        );
    }
    // A reason alone changes no timeline and queues nothing.
    h.clear_jobs().await?;
    h.update(
        "SecurityBlock",
        &id,
        json!({"reason": "  beaconing  "}),
        &member,
    )
    .await?;
    assert_eq!(
        text(&h.row("SecurityBlock", &id).await?, "reason"),
        Some("beaconing")
    );
    h.update("SecurityBlock", &id, json!({"reason": "   "}), &member)
        .await?;
    assert_eq!(
        h.row("SecurityBlock", &id).await?.get("reason"),
        Some(&Value::Null)
    );
    assert_eq!(h.jobs().await?.len(), 0);
    assert_eq!(h.feed(CASE).await?.len(), 1);
    // Its end moved.
    let ends = Utc::now() + Duration::days(7);
    h.update(
        "SecurityBlock",
        &id,
        json!({"expiresAt": iso(ends)}),
        &member,
    )
    .await?;
    assert!(about(
        at(&h.row("SecurityBlock", &id).await?, "expiresAt"),
        ends,
        1
    ));
    assert_eq!(
        refusal(
            h.update("SecurityBlock", &id, json!({"expiresAt": null}), &member)
                .await
        ),
        UNTIL_LIFTED_TAKES_ADMIN_MESSAGE
    );
    h.update("SecurityBlock", &id, json!({"expiresAt": null}), &admin())
        .await?;
    assert_eq!(
        h.row("SecurityBlock", &id).await?.get("expiresAt"),
        Some(&Value::Null)
    );
    let jobs = h.jobs().await?;
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    assert_eq!(jobs[1].1["jobName"], "SecurityBlocklist:ReconcileProject");
    // Lifted, by a person, with a reason.
    h.clear_jobs().await?;
    h.update(
        "SecurityBlock",
        &id,
        json!({"state": "Lifted", "liftReason": "  false positive  "}),
        &member,
    )
    .await?;
    let row = h.row("SecurityBlock", &id).await?;
    assert_eq!(text(&row, "state"), Some("Lifted"));
    assert_eq!(text(&row, "liftReason"), Some("false positive"));
    assert_eq!(text(&row, "liftedByUserId"), Some(ADA));
    assert!(about(at(&row, "liftedAt"), Utc::now(), 10));
    assert_eq!(h.jobs().await?.len(), 2);
    let feed = h.feed(CASE).await?;
    let lines: Vec<(&str, &str, Option<&str>)> = feed
        .iter()
        .map(|(markdown, color, user, _)| (markdown.as_str(), color.as_str(), user.as_deref()))
        .collect();
    assert_eq!(
        lines[1..],
        [
            (
                "🚫 The block on `203.0.113.50` now ends in 7 days.",
                RED,
                Some(ADA)
            ),
            (
                "🚫 The block on `203.0.113.50` now stays until someone lifts it.",
                RED,
                Some(BO)
            ),
            (
                "✅ Lifted the block on `203.0.113.50`: false positive.",
                GRAY,
                Some(ADA)
            ),
        ]
    );
    // An ended block stays as it ended.
    let lifted = "The block on 203.0.113.50 was lifted, so it cannot be changed. Block 203.0.113.50 again to block it once more.";
    assert_eq!(
        refusal(
            h.update("SecurityBlock", &id, json!({"state": "Lifted"}), &member)
                .await
        ),
        lifted
    );
    let later = json!({"expiresAt": iso(Utc::now() + Duration::days(1))});
    assert_eq!(
        refusal(h.update("SecurityBlock", &id, later, &member).await),
        lifted
    );
    let expired = h.block(json!({"value": "203.0.113.60"}), &member).await?;
    sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = 'Expired' WHERE "_id" = $1::uuid"#)
        .bind(&expired)
        .execute(&h.pool)
        .await?;
    assert_eq!(
        refusal(h.update("SecurityBlock", &expired, json!({"state": "Lifted"}), &member).await),
        "The block on 203.0.113.60 has expired, so it cannot be changed. Block 203.0.113.60 again to block it once more."
    );
    // Lifted by a key: by nobody, and a reason that ends its own sentence.
    let keyed = h
        .block(
            json!({"value": "203.0.113.61", "securityCaseId": CASE}),
            &member,
        )
        .await?;
    h.update(
        "SecurityBlock",
        &keyed,
        json!({"state": "Lifted", "liftReason": "Done!"}),
        &api_key(),
    )
    .await?;
    let row = h.row("SecurityBlock", &keyed).await?;
    assert_eq!(row.get("liftedByUserId"), Some(&Value::Null));
    let last = h.feed(CASE).await?.pop().ok_or("a line")?;
    assert_eq!(
        (last.0.as_str(), last.2),
        ("✅ The block on `203.0.113.61` was lifted: Done!", None)
    );
    // A block with no case has no timeline, but its project's blocklist is reconciled.
    let bare = h.block(json!({"value": "203.0.113.62"}), &member).await?;
    h.clear_jobs().await?;
    h.update("SecurityBlock", &bare, json!({"state": "Lifted"}), &member)
        .await?;
    let jobs = h.jobs().await?;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].1["jobName"], "SecurityBlocklist:ReconcileProject");
    Ok(())
}

#[tokio::test]
async fn a_block_is_never_deleted_but_by_oneuptime() -> TestResult {
    let Some(h) = Harness::start(Targets::clear()).await? else {
        return Ok(());
    };
    let id = h.block(json!({"value": "203.0.113.70"}), &member()).await?;
    let table = table_of("SecurityBlock")?;
    let uuid = Uuid::parse_str(&id)?;
    // Nobody holds the permission; the hook says so in words should a caller get past it.
    let hooks =
        SecurityBlockHooks::new(SecurityDataHookDeps::default(), Arc::new(Targets::clear()));
    let ctx = HookContext {
        service: &h.service,
        table,
    };
    let refused = hooks
        .on_before_delete(ctx, DeleteBy::by_id(uuid, master_admin()))
        .await;
    assert_eq!(refusal(refused), NOT_DELETABLE_MESSAGE);
    assert_eq!(
        h.service
            .delete_one_by_id(table, uuid, false, &InteractionProps::root())
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn the_registered_hooks_refuse_a_block_whose_protection_cannot_be_read() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let service = service(&pool, hooks);
    let table = table_of("SecurityBlock")?;

    // An address nothing protects is blocked once PgBlockTargets reads what the project protects
    // (#14476).
    let created = service
        .create(
            table,
            object(json!({"value": "203.0.113.7"})),
            &member(),
            Vec::new(),
        )
        .await?;
    assert_eq!(
        created.record.get("value").and_then(Value::as_str),
        Some("203.0.113.7")
    );

    // Protected IP in SecurityProtectedEntity is refused.
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "projectId", "entityType", "value", "description",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'IP Address', '203.0.113.0/24', 'Office egress', 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::parse_str(PROJECT)?)
    .execute(&pool)
    .await?;

    let refused_protected = service
        .create(
            table,
            object(json!({"value": "203.0.113.42"})),
            &member(),
            Vec::new(),
        )
        .await;
    assert_eq!(
        refusal(refused_protected),
        "203.0.113.42 is inside 203.0.113.0/24. 203.0.113.0/24 is on your Protected Entities list."
    );

    // UnreadBlockTargets itself still fails closed when protection cannot be read.
    let ctx = HookContext {
        service: &service,
        table,
    };
    let found = UnreadBlockTargets.find_destinations(ctx, PROJECT).await;
    assert!(found.destinations.is_empty());
    assert_eq!(found.failed_providers.len(), 8);
    Ok(())
}

#[tokio::test]
async fn the_timeline_the_step_checks_and_the_reconciles_never_fail() -> TestResult {
    let Some(h) = Harness::start(Targets::clear()).await? else {
        return Ok(());
    };
    let (asked, logged) = logged_while(ask_what_never_fails(&h)).await?;
    let missing = asked?;
    // What could not be done is logged in Node's words.
    for expected in [
        format!("ERROR SecurityCaseFeedService: could not write a feed item for case {missing}: error="),
        format!("ERROR SecurityCaseStepChecks: could not ask for case {CASE}'s steps to be checked: the database is not reachable from this process"),
        "ERROR SecurityCaseStepChecks: could not ask for case not-a-case's steps to be checked: error=".to_string(),
        " WARN SecurityBlocklistJobs: could not keep the request for a whole pass of 1 project(s); their jobs still ask for one: Cache is not connected.".to_string(),
        " WARN SecurityBlocklistJobs: could not keep the request for a whole pass of 1 project(s); their jobs still ask for one: cache backend error: down".to_string(),
        "ERROR SecurityBlocklistJobs: could not queue a reconcile of 1 project(s)' blocklists; the every-minute pass will reach them: the worker queue is not reachable from this process".to_string(),
        "ERROR SecurityBlocklistJobs: could not queue a reconcile of 1 project(s)' blocklists; the every-minute pass will reach them: error=".to_string(),
        format!(" WARN SecurityBlocklistJobs: could not read whether project {PROJECT} asked for a whole pass, so it gets one: Cache is not connected."),
        format!(" WARN SecurityBlocklistJobs: could not read whether project {PROJECT} asked for a whole pass, so it gets one: cache backend error: down"),
    ] {
        assert!(
            logged.iter().any(|line| line.starts_with(&expected)),
            "{expected}\n{logged:#?}"
        );
    }
    Ok(())
}

/// The feed writer, the step checks and the reconciles, each asked what it cannot do as well as
/// what it can, none failing; the case no feed item could be written for.
async fn ask_what_never_fails(h: &Harness) -> Result<String, Box<dyn std::error::Error>> {
    let posted = Utc::now() - Duration::hours(2);
    let item = SecurityCaseFeedItem {
        project_id: PROJECT,
        security_case_id: CASE,
        feed_info_in_markdown: "🛡️ Enforced.",
        event_type: "ResponseAction",
        more_information_in_markdown: Some("At the edge."),
        display_color: None,
        user_id: Some(""),
        posted_at: Some(posted),
    };
    create_security_case_feed_item(&h.service, &item).await;
    create_security_case_feed_item(
        &h.service,
        &SecurityCaseFeedItem {
            feed_info_in_markdown: "",
            ..item
        },
    )
    .await;
    let missing = Uuid::new_v4().to_string();
    create_security_case_feed_item(
        &h.service,
        &SecurityCaseFeedItem {
            security_case_id: &missing,
            ..item
        },
    )
    .await;
    let (more, color, user, when): (Option<String>, String, Option<String>, DateTime<Utc>) = sqlx::query_as(
        r#"SELECT "moreInformationInMarkdown", "displayColor", "userId"::text, "postedAt" FROM "SecurityCaseFeed""#,
    )
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        (more.as_deref(), color.as_str(), user),
        (Some("At the edge."), "#3b82f6", None)
    );
    assert_eq!(when.timestamp_millis(), posted.timestamp_millis());
    // A check asked for with no database, or of no case, is dropped.
    request_check(None, PROJECT, CASE).await;
    request_check(Some(&h.pool), PROJECT, "not-a-case").await;
    assert_eq!(h.jobs().await?.len(), 0);
    // Reconciles: of nothing, of what is due, later, and when nothing can be reached.
    let cache: &dyn CacheBackend = h.cache.as_ref();
    assert_eq!(
        queue_reconciles(Some(&h.pool), Some(cache), &[], ReconcileOptions::default()).await,
        0
    );
    let due = ReconcileOptions {
        only_due: true,
        delay: Some(Wait::from_secs(30)),
    };
    assert_eq!(
        queue_reconciles(Some(&h.pool), Some(cache), &[PROJECT], due).await,
        1
    );
    let jobs = h.jobs().await?;
    assert_eq!(
        jobs[0].1["data"],
        json!({"projectId": PROJECT, "onlyDue": true})
    );
    assert!((jobs[0].3 - 30.0).abs() < 1.0, "{}", jobs[0].3);
    let key = format!("SecurityBlocklistWholePass-{PROJECT}");
    assert_eq!(h.cache.get(&key).await?, None);
    assert_eq!(
        queue_reconciles(None, None, &[PROJECT], ReconcileOptions::default()).await,
        0
    );
    let down: &dyn CacheBackend = &UnreachableCache;
    assert_eq!(
        queue_reconciles(
            Some(&h.pool),
            Some(down),
            &[PROJECT],
            ReconcileOptions::default()
        )
        .await,
        1
    );
    // A whole pass asked for is taken once; one that cannot be read is a whole pass.
    assert_eq!(
        queue_reconciles(
            Some(&h.pool),
            Some(cache),
            &[PROJECT],
            ReconcileOptions::default()
        )
        .await,
        1
    );
    let atomic: &dyn AtomicCacheBackend = h.cache.as_ref();
    assert!(take_whole_pass_request(Some(atomic), PROJECT).await);
    assert!(!take_whole_pass_request(Some(atomic), PROJECT).await);
    assert!(take_whole_pass_request(None, PROJECT).await);
    assert!(take_whole_pass_request(Some(&UnreachableCache), PROJECT).await);
    // A queue that cannot be written to queues nothing.
    sqlx::query(r#"DROP TABLE "ou_jobs""#)
        .execute(&h.pool)
        .await?;
    assert_eq!(
        queue_reconciles(Some(&h.pool), None, &[PROJECT], ReconcileOptions::default()).await,
        0
    );
    Ok(missing)
}

/// What `work` gives back, and what was logged while it ran, one line for each event, as a
/// plain subscriber writes it.
async fn logged_while<T>(
    work: impl std::future::Future<Output = T>,
) -> Result<(T, Vec<String>), std::string::FromUtf8Error> {
    #[derive(Clone, Default)]
    struct Lines(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if let Ok(mut lines) = self.0.lock() {
                lines.extend_from_slice(buf);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .finish();
    let output = work.with_subscriber(subscriber).await;
    let written = lines
        .0
        .lock()
        .map(|lines| lines.clone())
        .unwrap_or_default();
    let text = String::from_utf8(written)?;
    Ok((output, text.lines().map(str::to_string).collect()))
}

/// A policy of the project, made by OneUptime as Node makes the ready ones.
async fn ready_policy(h: &Harness, kind: &str, name: &str) -> Result<String, DbError> {
    let mut root = InteractionProps::root();
    root.tenant_id = Some(PROJECT.to_string());
    let data = json!({
        "projectId": PROJECT,
        "kind": kind,
        "name": format!(" {name} "),
        "mode": "Off",
        "blockAction": "Challenge",
        "duration": "OneHour",
        "matchConditions": {"mitreTechniques": ["T1595", "T1190"], "requiresEveryRequestTurnedAway": true, "note": 1},
    });
    h.create("SecurityAutomaticResponsePolicy", data, &root)
        .await
}

#[tokio::test]
async fn a_person_makes_their_own_policy_off_and_acting_on_something() -> TestResult {
    let Some(h) = Harness::start(Targets::clear()).await? else {
        return Ok(());
    };
    let admin = admin();
    let good = json!({
        "name": "  Block scanners  ",
        "mode": "On",
        "blockAction": "Block",
        "duration": "OneDay",
        "matchConditions": {"mitreTechniques": [" t1595 ", "T1595", "bad"], "detectionRuleIds": [" r1 ", "r1", ""], "requiresThreatIntel": "yes"},
    });
    let id = h
        .create("SecurityAutomaticResponsePolicy", good.clone(), &admin)
        .await?;
    let row = h.row("SecurityAutomaticResponsePolicy", &id).await?;
    assert_eq!(text(&row, "kind"), Some("Custom"));
    assert_eq!(text(&row, "mode"), Some("Off"));
    assert_eq!(text(&row, "name"), Some("Block scanners"));
    assert_eq!(text(&row, "createdByUserId"), Some(BO));
    assert_eq!(
        row.get("matchConditions"),
        Some(
            &json!({"mitreTechniques": ["T1595"], "detectionRuleIds": ["r1"], "requiresThreatIntel": false, "requiresEveryRequestTurnedAway": false})
        )
    );
    for (key, value, expected) in [
        ("name", json!("   "), NAME_REQUIRED_MESSAGE),
        (
            "blockAction",
            json!("BlockAndQuarantine"),
            NOT_AN_ACTION_MESSAGE,
        ),
        ("duration", json!("TwoDays"), NOT_A_DURATION_MESSAGE),
        (
            "matchConditions",
            json!({"mitreTechniques": ["nope"]}),
            MATCH_NAMES_NOTHING_MESSAGE,
        ),
    ] {
        let mut data = object(good.clone());
        data.insert("name".to_string(), json!(format!("Policy {key}")));
        data.insert(key.to_string(), value);
        assert_eq!(
            refusal(
                h.create(
                    "SecurityAutomaticResponsePolicy",
                    Value::Object(data),
                    &admin
                )
                .await
            ),
            expected,
            "{key}"
        );
    }
    let mut unmatched = object(good);
    unmatched.remove("matchConditions");
    unmatched.insert("name".to_string(), json!("Unmatched"));
    assert_eq!(
        refusal(
            h.create(
                "SecurityAutomaticResponsePolicy",
                Value::Object(unmatched),
                &admin
            )
            .await
        ),
        MATCH_NAMES_NOTHING_MESSAGE
    );
    // OneUptime makes a ready policy as it is, by nobody.
    let ready = ready_policy(&h, "Scanners", "Scanners").await?;
    let row = h.row("SecurityAutomaticResponsePolicy", &ready).await?;
    assert_eq!(
        (text(&row, "kind"), text(&row, "name")),
        (Some("Scanners"), Some("Scanners"))
    );
    assert_eq!(row.get("createdByUserId"), Some(&Value::Null));
    assert_eq!(row["matchConditions"]["note"], 1);
    Ok(())
}

#[tokio::test]
async fn a_policys_mode_changes_one_at_a_time_and_is_stamped() -> TestResult {
    let Some(h) = Harness::start(Targets::clear()).await? else {
        return Ok(());
    };
    let admin = admin();
    let custom = json!({"name": "Mine", "blockAction": "Block", "duration": "OneHour", "matchConditions": {"requiresThreatIntel": true}});
    let mine = h
        .create("SecurityAutomaticResponsePolicy", custom, &admin)
        .await?;
    let ready = ready_policy(&h, "PasswordGuessing", "Password Guessing").await?;
    let table = "SecurityAutomaticResponsePolicy";
    // What a person may not change.
    assert_eq!(
        refusal(
            h.update(table, &mine, json!({"kind": "Scanners"}), &master_admin())
                .await
        ),
        KIND_NEVER_CHANGES_MESSAGE
    );
    assert_eq!(
        refusal(
            h.update(table, &mine, json!({"mode": "Paused"}), &admin)
                .await
        ),
        CHOOSE_MODE_MESSAGE
    );
    assert_eq!(
        refusal(
            h.update(table, &ready, json!({"name": "Guessing"}), &admin)
                .await
        ),
        READY_POLICY_FIXED_MESSAGE
    );
    assert_eq!(
        refusal(h.update(table, &mine, json!({"name": " "}), &admin).await),
        NAME_REQUIRED_MESSAGE
    );
    let both = UpdateBy::new(
        object(json!({"projectId": PROJECT})),
        object(json!({"mode": "On"})),
        admin.clone(),
    );
    assert_eq!(
        refusal(h.service.update_by(table_of(table)?, both).await),
        ONE_AT_A_TIME_MESSAGE
    );
    // What a person may change, as Node keeps it.
    h.update(
        table,
        &mine,
        json!({"name": " Renamed ", "matchConditions": {"detectionRuleIds": [" r1 ", "r1"]}}),
        &admin,
    )
    .await?;
    let row = h.row(table, &mine).await?;
    assert_eq!(text(&row, "name"), Some("Renamed"));
    assert_eq!(row["matchConditions"]["detectionRuleIds"], json!(["r1"]));
    assert_eq!(row.get("modeChangedAt"), Some(&Value::Null));
    // Into its trial run.
    h.update(table, &mine, json!({"mode": "TrialRun"}), &admin)
        .await?;
    let row = h.row(table, &mine).await?;
    let changed = at(&row, "modeChangedAt").ok_or("modeChangedAt")?;
    assert!(about(Some(changed), Utc::now(), 10));
    assert_eq!(text(&row, "modeChangedByUserId"), Some(BO));
    assert_eq!(at(&row, "trialStartedAt"), Some(changed));
    assert_eq!(at(&row, "trialEndsAt"), Some(changed + Duration::days(7)));
    assert_eq!(row.get("trialSkippedAt"), Some(&Value::Null));
    // On after its whole week: the trial is finished, not skipped.
    let ended = Utc::now() - Duration::hours(1);
    sqlx::query(
        r#"UPDATE "SecurityAutomaticResponsePolicy" SET "trialEndsAt" = $1 WHERE "_id" = $2::uuid"#,
    )
    .bind(ended)
    .bind(&mine)
    .execute(&h.pool)
    .await?;
    h.update(table, &mine, json!({"mode": "On"}), &admin)
        .await?;
    let row = h.row(table, &mine).await?;
    assert_eq!(
        at(&row, "trialFinishedAt").map(|at| at.timestamp_millis()),
        Some(ended.timestamp_millis())
    );
    assert_eq!(text(&row, "turnedOnByUserId"), Some(BO));
    assert_eq!(row.get("trialSkippedAt"), Some(&Value::Null));
    // A ready policy turned on before any trial skips it.
    h.update(table, &ready, json!({"mode": "On"}), &admin)
        .await?;
    let row = h.row(table, &ready).await?;
    assert!(at(&row, "turnedOnAt").is_some() && at(&row, "trialSkippedAt").is_some());
    assert_eq!(text(&row, "trialSkippedByUserId"), Some(BO));
    // The same mode again stamps nothing.
    let before = h.row(table, &ready).await?;
    h.update(table, &ready, json!({"mode": "On"}), &admin)
        .await?;
    assert_eq!(
        h.row(table, &ready).await?.get("modeChangedAt"),
        before.get("modeChangedAt")
    );
    // OneUptime changes what it likes, stamped as nobody's, one policy at a time.
    let root = InteractionProps::root();
    h.update(
        table,
        &ready,
        json!({"kind": "Scanners", "mode": "Off"}),
        &root,
    )
    .await?;
    let row = h.row(table, &ready).await?;
    assert_eq!(
        (text(&row, "kind"), text(&row, "mode")),
        (Some("Scanners"), Some("Off"))
    );
    assert_eq!(row.get("modeChangedByUserId"), Some(&Value::Null));
    let all = UpdateBy::new(
        object(json!({"projectId": PROJECT})),
        object(json!({"mode": "TrialRun"})),
        root,
    );
    h.service.update_by(table_of(table)?, all).await?;
    assert_eq!(
        h.row(table, &ready).await?.get("trialStartedAt"),
        Some(&Value::Null)
    );
    Ok(())
}

#[tokio::test]
async fn turning_a_ready_policy_into_trial_or_on_runs_its_library_rules_in_real_time() -> TestResult
{
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(
            Some(pool.clone()),
            Some(Arc::new(LocalCacheBackend::new(100))),
        ),
    )?;
    let svc = service(&pool, hooks);
    let root = InteractionProps::root();
    let admin = admin();
    let policy_table = table_of("SecurityAutomaticResponsePolicy")?;
    let rule_table = table_of("DetectionRule")?;

    // Seed two existing scanner rules: one scheduled+enabled (should become real-time),
    // and one disabled (must stay disabled and off real-time).
    let scheduled_sqli_id: Uuid = Uuid::new_v4();
    let disabled_traversal_id: Uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $3::uuid, 'SQL injection attempts',
            E'title: SQL injection attempts\nid: cfdf6ad4-7138-4201-8a1c-6bf962335cee\nlevel: high\ndetection:\n  selection:\n    className: HTTP Activity\n    web.attack.kind: sql-injection\n  condition: selection\n',
            true, false, 5, 'principalIp', 3, 'System', NOW(), NOW()),
           ($2, 1, $3::uuid, 'Path traversal attempts',
            E'title: Path traversal attempts\nid: 68d61e5d-79d2-4f41-8c1b-c017f6d0bd52\nlevel: medium\ndetection:\n  selection:\n    className: HTTP Activity\n    web.attack.kind: path-traversal\n  condition: selection\n',
            false, false, 5, 'principalIp', 3, 'System', NOW(), NOW())"#,
    )
    .bind(scheduled_sqli_id)
    .bind(disabled_traversal_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let scanners_id = svc
        .create(
            policy_table,
            object(json!({
                "projectId": PROJECT,
                "kind": "Scanners",
                "name": "Scanners",
                "mode": "Off",
                "blockAction": "Challenge",
                "duration": "OneHour",
                "matchConditions": { "note": 1 },
            })),
            &root,
            Vec::new(),
        )
        .await?
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or("scanners id")?;

    // Turn Scanners into TrialRun -> adds the 3 missing scanner rules in real time, switches
    // SQL injection probe to real time, leaves disabled Path traversal probe untouched.
    svc.update_one_by_id(
        policy_table,
        scanners_id,
        object(json!({ "mode": "TrialRun" })),
        None,
        &admin,
    )
    .await?;

    let scanner_rows: Vec<(String, bool, bool, Option<Value>)> = sqlx::query_as(
        r#"SELECT "name", "isEnabled", "isRealTime", "responseSteps"
           FROM "DetectionRule"
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "name" ASC"#,
    )
    .bind(PROJECT)
    .fetch_all(&pool)
    .await?;
    assert_eq!(scanner_rows.len(), 5);
    for (name, enabled, real_time, steps) in &scanner_rows {
        if name == "Path traversal attempts" {
            assert!(!enabled && !real_time, "disabled rule must stay off");
        } else {
            assert!(
                *enabled && *real_time,
                "{name} should be enabled & real-time"
            );
            if name != "SQL injection attempts" {
                assert!(
                    steps
                        .as_ref()
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty()),
                    "{name} should carry Rule Library responseSteps"
                );
            }
        }
    }

    // Turn PasswordGuessing to On -> adds its 3 Rule Library rules in real time.
    let password_id = svc
        .create(
            policy_table,
            object(json!({
                "projectId": PROJECT,
                "kind": "PasswordGuessing",
                "name": "Password Guessing",
                "mode": "Off",
                "blockAction": "Block",
                "duration": "OneHour",
                "matchConditions": { "note": 1 },
            })),
            &root,
            Vec::new(),
        )
        .await?
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or("password guessing id")?;
    svc.update_one_by_id(
        policy_table,
        password_id,
        object(json!({ "mode": "On" })),
        None,
        &admin,
    )
    .await?;

    let after_password = svc
        .count_by(
            rule_table,
            object(json!({ "projectId": PROJECT })),
            None,
            &root,
            false,
        )
        .await?;
    assert_eq!(after_password.count, 8);

    // Turning KnownBadAddresses or Custom to On adds no rules.
    let known_bad_id = svc
        .create(
            policy_table,
            object(json!({
                "projectId": PROJECT,
                "kind": "KnownBadAddresses",
                "name": "Known Bad Addresses",
                "mode": "Off",
                "blockAction": "Block",
                "duration": "OneHour",
                "matchConditions": { "note": 1 },
            })),
            &root,
            Vec::new(),
        )
        .await?
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or("known bad id")?;
    svc.update_one_by_id(
        policy_table,
        known_bad_id,
        object(json!({ "mode": "On" })),
        None,
        &admin,
    )
    .await?;

    let after_known_bad = svc
        .count_by(
            rule_table,
            object(json!({ "projectId": PROJECT })),
            None,
            &root,
            false,
        )
        .await?;
    assert_eq!(after_known_bad.count, 8);
    Ok(())
}

#[tokio::test]
async fn ready_policy_rule_activation_stops_cleanly_at_real_time_cap() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(
            Some(pool.clone()),
            Some(Arc::new(LocalCacheBackend::new(100))),
        ),
    )?;
    let svc = service(&pool, hooks);
    let root = InteractionProps::root();
    let admin = admin();
    let policy_table = table_of("SecurityAutomaticResponsePolicy")?;

    // Seed 49 real-time rules so only 1 slot remains under the 50 real-time rule cap.
    for idx in 0..49 {
        sqlx::query(
            r#"INSERT INTO "DetectionRule" (
                   "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
                   "evaluationIntervalInMinutes", "matchCountThreshold",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2::uuid, $3, $4, true, true, 5, 1, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(PROJECT)
        .bind(format!("Existing RT Rule {idx}"))
        .bind(format!(
            "title: Existing RT Rule {idx}\nid: 11111111-1111-4111-8111-{idx:012}\nlevel: low\ndetection:\n  sel:\n    activityName: login\n  condition: sel\n"
        ))
        .execute(&pool)
        .await?;
    }

    let scanners_id = svc
        .create(
            policy_table,
            object(json!({
                "projectId": PROJECT,
                "kind": "Scanners",
                "name": "Scanners",
                "mode": "Off",
                "blockAction": "Challenge",
                "duration": "OneHour",
                "matchConditions": { "note": 1 },
            })),
            &root,
            Vec::new(),
        )
        .await?
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or("scanners id")?;

    // Policy update succeeds and fills only the single remaining slot (total = 50).
    svc.update_one_by_id(
        policy_table,
        scanners_id,
        object(json!({ "mode": "TrialRun" })),
        None,
        &admin,
    )
    .await?;

    let real_time_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DetectionRule"
           WHERE "projectId" = $1::uuid AND "isRealTime" = true AND "deletedAt" IS NULL"#,
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(real_time_count, 50);
    Ok(())
}

#[tokio::test]
async fn asn_block_requires_admin_and_internal_acknowledgement() -> TestResult {
    let Some(h) = Harness::start(Targets::with(&[Destination {
        every_machine: false,
        supports: true,
    }]))
    .await?
    else {
        return Ok(());
    };
    let admin = admin();
    let member = member();
    let block_table = table_of("SecurityBlock")?;

    // Without the internal flag, even Security Admin is refused on direct create.
    assert_eq!(
        refusal(
            h.block(
                json!({
                    "projectId": PROJECT,
                    "value": "AS14061",
                    "action": "Challenge",
                    "reach": "Edge",
                }),
                &admin,
            )
            .await
        ),
        asn_unchecked_message("AS14061")
    );

    // Non-admin with the internal flag is still refused as needing Security Admin.
    let mut member_create = CreateBy::new(
        object(json!({
            "projectId": PROJECT,
            "value": "AS14061",
            "action": "Challenge",
            "reach": "Edge",
        })),
        member,
    );
    member_create
        .misc_data_props
        .insert(ACKNOWLEDGES_UNCHECKED_NETWORK_KEY.to_string(), json!(true));
    assert_eq!(
        refusal(h.service.create_with(block_table, member_create).await),
        asn_takes_admin_message("AS14061")
    );

    // Security Admin with the internal flag succeeds.
    let mut admin_create = CreateBy::new(
        object(json!({
            "projectId": PROJECT,
            "value": "AS14061",
            "action": "Challenge",
            "reach": "Edge",
        })),
        admin,
    );
    admin_create
        .misc_data_props
        .insert(ACKNOWLEDGES_UNCHECKED_NETWORK_KEY.to_string(), json!(true));
    let created = h.service.create_with(block_table, admin_create).await?;
    assert_eq!(text(&created.record, "value"), Some("AS14061"));
    assert_eq!(text(&created.record, "indicatorType"), Some("Asn"));
    assert_eq!(text(&created.record, "action"), Some("Challenge"));
    assert_eq!(text(&created.record, "reach"), Some("Edge"));
    Ok(())
}

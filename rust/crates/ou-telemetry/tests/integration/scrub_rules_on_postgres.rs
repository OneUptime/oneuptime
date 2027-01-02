//! The projects' scrub rules on PostgreSQL, read as Node's
//! `LogScrubRuleService.loadScrubRules` and `TraceScrubRuleService.loadScrubRules`
//! read them: rows as Node's schema holds them, the rules ingest runs of
//! them, what is kept and until when (the versions under the Valkey keys
//! Node's own code names: the fixture), the refusal of a project's telemetry
//! whose rules cannot be read, and the OTLP routes scrubbing with them.
use crate::logged::Logged;
use axum::body::Body;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_ch::{IngestBuffer, WalConfig};
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
    HEADER_ONEUPTIME_TOKEN,
};
use ou_telemetry::otlp_codec::{TABLE_EXCEPTION_V3, TABLE_LOG_V3, TABLE_SPAN_V3};
use ou_telemetry::otlp_http::{
    build_otlp_http_router, InMemoryPipelineConfigProvider, OtlpIngestService,
};
use ou_telemetry::pipelines::{
    ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule, ScrubRuleStore,
    ScrubRulesUnreadableError,
};
use ou_telemetry::scrub_rules::PgScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::telemetry_config::{TelemetryConfigKind, TelemetryConfigVersions};
use ou_telemetry::ttl_cache::ManualClock;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_testkit::TestPgDatabase;
use ou_wire::SERDE_JSON_KEY;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The keys Node's own code names its configuration versions under
/// (`TelemetryConfigVersions`, `GlobalCache.formatKey`), printed by ts-node.
const NODE_VERSIONS: &str = include_str!("../fixtures/node_telemetry_config_versions.json");

/// A database of the test's own, holding OneUptime's schema and a project.
struct Db {
    _db: TestPgDatabase,
    pool: PgPool,
    project_id: String,
}

async fn db() -> Result<Option<Db>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = add_project(&pool).await?;
    Ok(Some(Db {
        _db: db,
        pool,
        project_id,
    }))
}

async fn add_project(pool: &PgPool) -> Result<String, sqlx::Error> {
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'P', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("p-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

/// A scrub rule row as Node's form saves one: what it was given, the
/// columns it leaves out at their defaults.
#[derive(Debug, Clone)]
struct RuleRow {
    id: String,
    name: &'static str,
    pattern_type: &'static str,
    custom_regex: Option<&'static str>,
    scrub_action: Option<&'static str>,
    fields_to_scrub: Option<&'static str>,
    is_enabled: bool,
    sort_order: i32,
    service_id: Option<String>,
    attribute_keys: Option<Value>,
    minutes_old: i32,
    is_deleted: bool,
}

impl RuleRow {
    fn of(name: &'static str, pattern_type: &'static str) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name,
            pattern_type,
            custom_regex: None,
            scrub_action: None,
            fields_to_scrub: None,
            is_enabled: true,
            sort_order: 0,
            service_id: None,
            attribute_keys: None,
            minutes_old: 0,
            is_deleted: false,
        }
    }
}

async fn insert(
    pool: &PgPool,
    table: &str,
    project_id: &str,
    row: &RuleRow,
) -> Result<(), sqlx::Error> {
    // What the form leaves out is left to the column's default.
    let mut columns = vec![
        r#"_id"#,
        "version",
        r#""projectId""#,
        "name",
        r#""patternType""#,
        r#""customRegex""#,
        r#""isEnabled""#,
        r#""sortOrder""#,
        r#""serviceId""#,
        r#""attributeKeys""#,
        r#""createdAt""#,
        r#""deletedAt""#,
    ];
    let mut values = vec![
        "$1::uuid",
        "1",
        "$2::uuid",
        "$3",
        "$4",
        "$5",
        "$6",
        "$7",
        "$8::uuid",
        "$9",
        "now() - make_interval(mins => $10)",
        "CASE WHEN $11 THEN now() END",
    ];
    if row.scrub_action.is_some() {
        columns.push(r#""scrubAction""#);
        values.push("$12");
    }
    if row.fields_to_scrub.is_some() {
        columns.push(r#""fieldsToScrub""#);
        values.push(if row.scrub_action.is_some() {
            "$13"
        } else {
            "$12"
        });
    }
    let sql = format!(
        r#"INSERT INTO "{table}" ({}) VALUES ({})"#,
        columns.join(", "),
        values.join(", ")
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(&row.id)
        .bind(project_id)
        .bind(row.name)
        .bind(row.pattern_type)
        .bind(row.custom_regex)
        .bind(row.is_enabled)
        .bind(row.sort_order)
        .bind(row.service_id.as_deref())
        .bind(row.attribute_keys.as_ref())
        .bind(row.minutes_old)
        .bind(row.is_deleted);
    if let Some(scrub_action) = row.scrub_action {
        query = query.bind(scrub_action);
    }
    if let Some(fields_to_scrub) = row.fields_to_scrub {
        query = query.bind(fields_to_scrub);
    }
    query.execute(pool).await?;
    Ok(())
}

/// The rules on `pool`, their versions in `cache`.
fn store_on(
    pool: &PgPool,
    cache: Arc<dyn CacheBackend>,
    clock: &Arc<ManualClock>,
) -> (Arc<PgScrubRuleStore>, Arc<TelemetryConfigVersions>) {
    let versions = Arc::new(TelemetryConfigVersions::new(
        Some(cache),
        None,
        clock.clone(),
    ));
    let store = Arc::new(PgScrubRuleStore::new(
        pool.clone(),
        versions.clone(),
        clock.clone(),
    ));
    (store, versions)
}

fn local() -> Arc<dyn CacheBackend> {
    Arc::new(LocalCacheBackend::new(1_000))
}

fn rule(row: &RuleRow, pattern_type: ScrubPatternType, fields: ScrubFieldsTarget) -> ScrubRule {
    ScrubRule {
        id: row.id.clone(),
        name: row.name.to_string(),
        pattern_type,
        custom_regex: row.custom_regex.map(str::to_string),
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: fields,
        service_id: row.service_id.clone(),
        service_name: None,
        attribute_keys: Vec::new(),
        sort_order: row.sort_order,
    }
}

fn names(rules: &[ScrubRule]) -> Vec<&str> {
    rules.iter().map(|rule| rule.name.as_str()).collect()
}

#[tokio::test]
async fn a_projects_enabled_log_rules_are_read_in_the_lists_order() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let service_id: String = sqlx::query_scalar(
        r#"INSERT INTO "Service" ("projectId", name, slug, version) VALUES ($1::uuid, 'api', 'api', 1) RETURNING _id::text"#,
    )
    .bind(&db.project_id)
    .fetch_one(&db.pool)
    .await?;
    let email = RuleRow {
        sort_order: 2,
        minutes_old: 10,
        ..RuleRow::of("email", "email")
    };
    let order = RuleRow {
        custom_regex: Some(r"ord-\d+"),
        scrub_action: Some("mask"),
        fields_to_scrub: Some("body"),
        sort_order: 1,
        service_id: Some(service_id.clone()),
        attribute_keys: Some(json!(["user", " User ", "gen_ai.prompt.0.content", 7])),
        ..RuleRow::of("order", "custom")
    };
    // At one number, the older first.
    let named = RuleRow {
        sort_order: 2,
        minutes_old: 60,
        attribute_keys: Some(json!("customer_name, card\nemail")),
        ..RuleRow::of("named", "namedKeys")
    };
    let address = RuleRow {
        scrub_action: Some("hash"),
        fields_to_scrub: Some("attributes"),
        sort_order: 3,
        ..RuleRow::of("address", "ipAddress")
    };
    // A key-targeted rule reads the attributes, whatever its scope says.
    let secrets = RuleRow {
        fields_to_scrub: Some("events"),
        sort_order: 4,
        ..RuleRow::of("secrets", "sensitiveKeys")
    };
    // A scope saved empty is both; an action no engine knows redacts.
    let place = RuleRow {
        scrub_action: Some("shred"),
        fields_to_scrub: Some(""),
        sort_order: 5,
        ..RuleRow::of("place", "coordinates")
    };
    let mut rows = vec![email.clone(), order.clone(), named.clone(), address.clone()];
    rows.extend([secrets.clone(), place.clone()]);
    // Left out: disabled, deleted, a pattern no engine knows, a scope a rule
    // that reads values reads nothing under.
    rows.push(RuleRow {
        is_enabled: false,
        ..RuleRow::of("off", "phoneNumber")
    });
    rows.push(RuleRow {
        is_deleted: true,
        ..RuleRow::of("gone", "ssn")
    });
    rows.push(RuleRow::of("passport", "passportNumber"));
    rows.push(RuleRow {
        fields_to_scrub: Some("events"),
        ..RuleRow::of("postal", "postalCode")
    });
    for row in &rows {
        insert(&db.pool, "LogScrubRule", &db.project_id, row).await?;
    }
    // Another project's.
    let other = add_project(&db.pool).await?;
    insert(
        &db.pool,
        "LogScrubRule",
        &other,
        &RuleRow::of("theirs", "email"),
    )
    .await?;

    let clock = ManualClock::new();
    let (store, _) = store_on(&db.pool, local(), &clock);
    assert!(format!("{store:?}").contains("PgScrubRuleStore"));
    let rules = store
        .load_log_scrub_rules(&db.project_id.to_uppercase())
        .await?;
    assert_eq!(
        rules,
        [
            ScrubRule {
                scrub_action: ScrubActionType::Mask,
                attribute_keys: vec!["user".into(), "gen_ai.prompt.0.content".into()],
                ..rule(&order, ScrubPatternType::Custom, ScrubFieldsTarget::Body)
            },
            ScrubRule {
                attribute_keys: vec!["customer_name".into(), "card".into(), "email".into()],
                ..rule(&named, ScrubPatternType::NamedKeys, ScrubFieldsTarget::Both)
            },
            rule(&email, ScrubPatternType::Email, ScrubFieldsTarget::Both),
            ScrubRule {
                scrub_action: ScrubActionType::Hash,
                ..rule(
                    &address,
                    ScrubPatternType::IpAddress,
                    ScrubFieldsTarget::Attributes
                )
            },
            rule(
                &secrets,
                ScrubPatternType::SensitiveKeys,
                ScrubFieldsTarget::Attributes
            ),
            rule(
                &place,
                ScrubPatternType::Coordinates,
                ScrubFieldsTarget::Both
            ),
        ]
    );
    assert_eq!(
        names(&store.load_log_scrub_rules(&other).await?),
        ["theirs"]
    );
    // No row's project is anything but an id.
    assert_eq!(store.load_log_scrub_rules("not-an-id").await?, []);
    Ok(())
}

/// The keys of a rule are saved as JSON, in which a person may give any name: also the one that
/// serde_json keeps for itself.
#[tokio::test]
async fn a_rule_is_read_whatever_names_its_json_has() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let row = RuleRow {
        attribute_keys: Some(json!({ SERDE_JSON_KEY: 5 })),
        ..RuleRow::of("email", "email")
    };
    insert(&db.pool, "LogScrubRule", &db.project_id, &row).await?;
    let (store, _) = store_on(&db.pool, local(), &ManualClock::new());
    assert_eq!(
        store.load_log_scrub_rules(&db.project_id).await?,
        [rule(&row, ScrubPatternType::Email, ScrubFieldsTarget::Both)]
    );
    Ok(())
}

#[tokio::test]
async fn a_projects_trace_rules_read_their_scope_as_saved() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let mut kept = Vec::new();
    for (name, pattern_type, fields, read) in [
        ("default", "creditCard", None, Some(ScrubFieldsTarget::All)),
        ("all", "ssn", Some("all"), Some(ScrubFieldsTarget::All)),
        ("empty", "email", Some(""), Some(ScrubFieldsTarget::All)),
        (
            "name",
            "phoneNumber",
            Some("name"),
            Some(ScrubFieldsTarget::Name),
        ),
        (
            "attributes",
            "postalCode",
            Some("attributes"),
            Some(ScrubFieldsTarget::Attributes),
        ),
        (
            "events",
            "ipAddress",
            Some("events"),
            Some(ScrubFieldsTarget::Events),
        ),
        (
            "sensitive",
            "sensitiveKeys",
            Some("body"),
            Some(ScrubFieldsTarget::All),
        ),
        // A log's scope: nothing of a span, for a rule that reads values or names.
        ("body", "email", Some("body"), None),
        ("named", "namedKeys", Some("both"), None),
    ] {
        let row = RuleRow {
            fields_to_scrub: fields,
            sort_order: i32::try_from(kept.len() + 1)?,
            attribute_keys: Some(json!(["user"])),
            ..RuleRow::of(name, pattern_type)
        };
        insert(&db.pool, "TraceScrubRule", &db.project_id, &row).await?;
        if let Some(read) = read {
            kept.push((name, read));
        }
    }
    let (store, _) = store_on(&db.pool, local(), &ManualClock::new());
    let rules = store.load_trace_scrub_rules(&db.project_id).await?;
    let read: Vec<(&str, ScrubFieldsTarget)> = rules
        .iter()
        .map(|rule| (rule.name.as_str(), rule.fields_to_scrub))
        .collect();
    assert_eq!(read, kept);
    assert_eq!(store.load_log_scrub_rules(&db.project_id).await?, []);
    Ok(())
}

#[tokio::test]
async fn rules_are_kept_until_a_write_says_they_changed() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let other = add_project(&db.pool).await?;
    insert(
        &db.pool,
        "LogScrubRule",
        &db.project_id,
        &RuleRow::of("first", "email"),
    )
    .await?;
    let clock = ManualClock::new();
    let (store, versions) = store_on(&db.pool, local(), &clock);

    assert_eq!(
        names(&store.load_log_scrub_rules(&db.project_id).await?),
        ["first"]
    );
    assert_eq!(store.load_log_scrub_rules(&other).await?, []);

    // Saved without telling: what was read is kept, and the project known
    // to have none still has none...
    let second = RuleRow {
        sort_order: 1,
        ..RuleRow::of("second", "ssn")
    };
    insert(&db.pool, "LogScrubRule", &db.project_id, &second).await?;
    insert(
        &db.pool,
        "LogScrubRule",
        &other,
        &RuleRow::of("theirs", "email"),
    )
    .await?;
    clock.advance(Duration::from_secs(5 * 60));
    assert_eq!(
        names(&store.load_log_scrub_rules(&db.project_id).await?),
        ["first"]
    );
    assert_eq!(store.load_log_scrub_rules(&other).await?, []);

    // ...until a write tells it, as Node's write hooks do.
    versions
        .changed(
            TelemetryConfigKind::LogScrubRules,
            &[db.project_id.clone(), other.clone()],
        )
        .await;
    assert_eq!(
        names(&store.load_log_scrub_rules(&db.project_id).await?),
        ["first", "second"]
    );
    assert_eq!(
        names(&store.load_log_scrub_rules(&other).await?),
        ["theirs"]
    );

    // A project that has none any more: what it read is let go.
    sqlx::query(r#"UPDATE "LogScrubRule" SET "isEnabled" = false WHERE "projectId" = $1::uuid"#)
        .bind(&other)
        .execute(&db.pool)
        .await?;
    versions
        .changed(
            TelemetryConfigKind::LogScrubRules,
            std::slice::from_ref(&other),
        )
        .await;
    assert_eq!(store.load_log_scrub_rules(&other).await?, []);
    Ok(())
}

#[tokio::test]
async fn telemetry_is_not_stored_without_the_rules_its_project_is_known_to_have() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let other = add_project(&db.pool).await?;
    for project in [&db.project_id, &other] {
        for table in ["LogScrubRule", "TraceScrubRule"] {
            insert(&db.pool, table, project, &RuleRow::of("email", "email")).await?;
        }
    }
    let clock = ManualClock::new();
    let (store, versions) = store_on(&db.pool, local(), &clock);
    assert_eq!(
        names(&store.load_log_scrub_rules(&db.project_id).await?),
        ["email"]
    );
    assert_eq!(
        names(&store.load_trace_scrub_rules(&db.project_id).await?),
        ["email"]
    );

    db.pool.close().await;
    let (logged, _guard) = Logged::start();
    // Read before: what was read last, even once it is known to have changed.
    versions
        .changed(
            TelemetryConfigKind::LogScrubRules,
            std::slice::from_ref(&db.project_id),
        )
        .await;
    assert_eq!(
        names(&store.load_log_scrub_rules(&db.project_id).await?),
        ["email"]
    );
    // Known to have some, never read here: refused.
    let refused = store
        .load_log_scrub_rules(&other)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        (refused.project_id.as_str(), refused.signal.as_str()),
        (other.as_str(), "logs")
    );
    assert!(refused.to_string().contains(&other));
    let refused: ScrubRulesUnreadableError = store
        .load_trace_scrub_rules(&other)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(refused.signal, "traces");
    assert!(store.load_trace_scrub_rules(&other).await.is_err());

    // Said once a minute for each, as Node says a batch held back.
    let said = logged.with("this batch is not stored without them");
    let expected = [
        format!("WARN ou_telemetry::telemetry_config: OTLP logs: the log scrub rules of project {other} are not available; this batch is not stored without them, and is tried again error="),
        format!("WARN ou_telemetry::telemetry_config: OTLP traces: the trace scrub rules of project {other} are not available; this batch is not stored without them, and is tried again error="),
    ];
    assert_eq!(said.len(), expected.len(), "{said:?}");
    for (line, expected) in said.iter().zip(&expected) {
        assert!(line.trim_start().starts_with(expected.as_str()), "{line}");
    }
    clock.advance(Duration::from_secs(61));
    assert!(store.load_trace_scrub_rules(&other).await.is_err());
    let said = logged.with("were held back");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("this batch is not stored without them, and is tried again (1 more batches were held back for their trace scrub rules since the last report) error="), "{}", said[0]);
    Ok(())
}

#[tokio::test]
async fn telemetry_is_not_stored_while_more_rules_are_on_than_are_read() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let project = db.project_id.as_str();
    let (store, versions) = store_on(&db.pool, local(), &ManualClock::new());
    for (table, kind) in [
        ("LogScrubRule", TelemetryConfigKind::LogScrubRules),
        ("TraceScrubRule", TelemetryConfigKind::TraceScrubRules),
    ] {
        let read = || async {
            let changed = [project.to_string()];
            versions.changed(kind, &changed).await;
            match kind {
                TelemetryConfigKind::LogScrubRules => store.load_log_scrub_rules(project).await,
                _ => store.load_trace_scrub_rules(project).await,
            }
        };
        let last = RuleRow {
            sort_order: 1,
            ..RuleRow::of("last", "email")
        };
        insert(&db.pool, table, project, &last).await?;
        assert_eq!(names(&read().await?), ["last"]);

        // As many as are read, before it in the list.
        let sql = format!(
            r#"INSERT INTO "{table}" (version, "projectId", name, "patternType") SELECT 1, $1::uuid, 'rule', 'ssn' FROM generate_series(1, 10000)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project)
            .execute(&db.pool)
            .await?;
        // It would be stored without one of them, also where fewer were read before.
        assert!(read().await.is_err(), "{table}");

        let one_off = format!(
            r#"UPDATE "{table}" SET "isEnabled" = false WHERE "_id" = (SELECT "_id" FROM "{table}" WHERE name = 'rule' LIMIT 1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(one_off))
            .execute(&db.pool)
            .await?;
        let rules = read().await?;
        assert_eq!((rules.len(), names(&rules)[9_999]), (10_000, "last"));
    }
    Ok(())
}

/// What cannot be read is not an answer (#18869): PostgreSQL has not answered since the process
/// started, so nobody can say which projects have rules.
#[tokio::test]
async fn telemetry_is_not_stored_while_nobody_can_say_whether_its_project_has_rules() -> TestResult
{
    let Some(db) = db().await? else {
        return Ok(());
    };
    let (store, _) = store_on(&db.pool, local(), &ManualClock::new());
    db.pool.close().await;
    let (logged, _guard) = Logged::start();
    for _ in 0..2 {
        assert!(store.load_log_scrub_rules(&db.project_id).await.is_err());
        assert!(store.load_trace_scrub_rules(&db.project_id).await.is_err());
    }
    // Said once a minute for each.
    let said = logged.with("this batch is not stored without them");
    assert_eq!(said.len(), 2, "{said:?}");

    // No row's project is anything but an id: none read.
    assert_eq!(store.load_log_scrub_rules("not-an-id").await?, []);
    Ok(())
}

#[tokio::test]
async fn a_change_node_makes_is_seen_through_its_versions_on_valkey() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let Some(db) = db().await? else {
        return Ok(());
    };
    let node: Value = serde_json::from_str(NODE_VERSIONS)?;
    let named = node["kinds"]
        .as_array()
        .ok_or("the kinds")?
        .iter()
        .find(|named| named["kind"] == "log-scrub-rules")
        .ok_or("log scrub rules")?;
    let fixture_project = node["project"].as_str().ok_or("a project")?;
    let project_key = named["projectVersionKey"]
        .as_str()
        .ok_or("a key")?
        .replace(&fixture_project.trim().to_lowercase(), &db.project_id);
    let kind_key = named["kindGenerationKey"].as_str().ok_or("a key")?;
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    insert(
        &db.pool,
        "LogScrubRule",
        &db.project_id,
        &RuleRow::of("first", "email"),
    )
    .await?;
    let clock = ManualClock::new();
    let (store, versions) = store_on(&db.pool, valkey.clone(), &clock);

    assert_eq!(
        names(&store.load_log_scrub_rules(&db.project_id).await?),
        ["first"]
    );
    insert(
        &db.pool,
        "LogScrubRule",
        &db.project_id,
        &RuleRow::of("second", "ssn"),
    )
    .await?;
    // Node's write: the project's version, then the kind's generation.
    valkey
        .set(&project_key, "mknode-1".into(), Duration::from_secs(60))
        .await?;
    valkey
        .set(
            kind_key,
            format!("mknode-{}", Uuid::new_v4()),
            Duration::from_secs(86_400),
        )
        .await?;
    clock.advance(Duration::from_millis(1_001));
    assert_eq!(
        names(&store.load_log_scrub_rules(&db.project_id).await?),
        ["first", "second"]
    );

    // A write this process tells is written where Node reads it.
    versions
        .changed(
            TelemetryConfigKind::LogScrubRules,
            std::slice::from_ref(&db.project_id),
        )
        .await;
    let version = valkey.get(&project_key).await?.ok_or("a version")?;
    assert_ne!(version, "mknode-1");
    assert!(!valkey
        .get(kind_key)
        .await?
        .unwrap_or_default()
        .starts_with("mknode-"));
    valkey.delete(&project_key).await?;
    Ok(())
}

/// The OTLP routes over the rules on PostgreSQL, a key for each project.
fn otlp(
    dir: &tempfile::TempDir,
    pool: &PgPool,
    store: Arc<PgScrubRuleStore>,
    projects: &[(&str, &str)],
) -> Result<(axum::Router, Arc<WalBatchWriter>), Box<dyn std::error::Error>> {
    let mut wal_config = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
    wal_config.max_batch_rows = 1;
    let wal = Arc::new(WalBatchWriter::open(wal_config)?);
    let keys = Arc::new(InMemoryKeyStore::new());
    for (token, project_id) in projects {
        keys.insert_policy(
            *token,
            TelemetryIngestionKeyPolicy {
                project_id: project_id.to_string(),
                ingestion_key_id: format!("key-{token}"),
                key_type: TelemetryIngestionKeyType::Server,
                is_enabled: true,
                expires_at: None,
                allowed_origins: vec![],
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
        );
    }
    let resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        Arc::new(LocalCacheBackend::new(100)),
    ));
    let service = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: keys,
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: store,
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
        wal_writer: wal.clone(),
        encryption_secret: "a-test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: resolver,
    });
    Ok((build_otlp_http_router(service), wal))
}

async fn post(
    app: &axum::Router,
    uri: &str,
    token: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .header(HEADER_ONEUPTIME_TOKEN, token)
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

fn string(value: &str) -> Value {
    json!({ "stringValue": value })
}

#[tokio::test]
async fn the_otlp_routes_scrub_with_the_rules_node_saved() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let other = add_project(&db.pool).await?;
    insert(
        &db.pool,
        "LogScrubRule",
        &db.project_id,
        &RuleRow::of("email", "email"),
    )
    .await?;
    insert(
        &db.pool,
        "LogScrubRule",
        &other,
        &RuleRow::of("email", "email"),
    )
    .await?;
    // Saved for the span name, a Named Attributes rule reads every attribute.
    let named = RuleRow {
        fields_to_scrub: Some("name"),
        attribute_keys: Some(json!(["user"])),
        ..RuleRow::of("user", "namedKeys")
    };
    insert(&db.pool, "TraceScrubRule", &db.project_id, &named).await?;
    let dir = tempfile::tempdir()?;
    let (store, _) = store_on(&db.pool, local(), &ManualClock::new());
    let (app, wal) = otlp(
        &dir,
        &db.pool,
        store,
        &[("mine", db.project_id.as_str()), ("theirs", other.as_str())],
    )?;

    let logs = json!({ "resourceLogs": [{
        "resource": { "attributes": [{ "key": "service.name", "value": string("api") }] },
        "scopeLogs": [{ "logRecords": [{ "body": string("mail alice@example.com") }] }]
    }] });
    assert_eq!(
        post(&app, "/otlp/v1/logs", "mine", logs.clone()).await?.0,
        StatusCode::OK
    );
    let traces = json!({ "resourceSpans": [{
        "resource": { "attributes": [{ "key": "service.name", "value": string("api") }] },
        "scopeSpans": [{ "spans": [{
            "traceId": "11".repeat(16),
            "spanId": "22".repeat(8),
            "name": "GET /",
            "startTimeUnixNano": "100",
            "endTimeUnixNano": "200",
            "attributes": [{ "key": "user.email", "value": string("alice@example.com") }],
            "events": [{
                "timeUnixNano": "150",
                "name": "sent",
                "attributes": [{ "key": "user.id", "value": string("u-42") }]
            }]
        }] }]
    }] });
    assert_eq!(
        post(&app, "/otlp/v1/traces", "mine", traces).await?.0,
        StatusCode::OK
    );
    let written: Vec<String> = wal
        .wal()
        .read_pending()
        .await?
        .into_iter()
        .filter(|record| record.table == "LogItemV3" || record.table == "SpanItemV3")
        .map(|record| String::from_utf8_lossy(&record.payload).into_owned())
        .collect();
    assert_eq!(written.len(), 2);
    for row in &written {
        assert!(row.contains("[REDACTED]"), "{row}");
        assert!(!row.contains("alice@example.com"), "{row}");
        assert!(!row.contains("u-42"), "{row}");
    }

    // Once Postgres is down, a project known to have rules this process
    // never read is answered as Node's queue would retry it.
    db.pool.close().await;
    let (status, body) = post(&app, "/otlp/v1/logs", "theirs", logs).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "scrub-rules-unavailable");
    Ok(())
}

/// What is stored of a log and a span that `service` sends to a server that reads the scrub rules
/// from `rules` and knows no service yet.
async fn stored_of_service(
    db: &Db,
    rules: &Arc<PgScrubRuleStore>,
    service: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let project = [("mine", db.project_id.as_str())];
    let (app, wal) = otlp(&dir, &db.pool, rules.clone(), &project)?;
    let resource = json!({ "attributes": [{ "key": "service.name", "value": string(service) }] });
    let logs = json!({ "resourceLogs": [{
        "resource": resource,
        "scopeLogs": [{ "logRecords": [{ "body": string("mail alice@example.com") }] }]
    }] });
    let traces = json!({ "resourceSpans": [{
        "resource": resource,
        "scopeSpans": [{ "spans": [{
            "traceId": "11".repeat(16),
            "spanId": "22".repeat(8),
            "name": "mail alice@example.com",
            "startTimeUnixNano": "100",
            "endTimeUnixNano": "200"
        }] }]
    }] });
    for (uri, body) in [("/otlp/v1/logs", logs), ("/otlp/v1/traces", traces)] {
        assert_eq!(post(&app, uri, "mine", body).await?.0, StatusCode::OK);
    }
    let mut stored = Vec::new();
    for record in wal.wal().read_pending().await? {
        if [TABLE_LOG_V3, TABLE_SPAN_V3].contains(&&*record.table) {
            stored.push(String::from_utf8(record.payload)?);
        }
    }
    assert_eq!(stored.len(), 2);
    Ok(stored)
}

/// A service that is deleted while it still sends telemetry is added back. What its scrub rules
/// hid is hidden as before (#20395): by a server that read the rules before it was deleted, and by
/// one that reads them once it is back.
#[tokio::test]
async fn a_service_that_is_added_back_is_scrubbed_as_before_it_was_deleted() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let deleted: String = sqlx::query_scalar(
        r#"INSERT INTO "Service" ("projectId", name, slug, version, "telemetryServiceName") VALUES ($1::uuid, 'Checkout API', 'checkout', 1, 'checkout') RETURNING _id::text"#,
    )
    .bind(&db.project_id)
    .fetch_one(&db.pool)
    .await?;
    let email = RuleRow {
        service_id: Some(deleted.clone()),
        ..RuleRow::of("email", "email")
    };
    for table in ["LogScrubRule", "TraceScrubRule"] {
        insert(&db.pool, table, &db.project_id, &email).await?;
    }
    let is_as_sent = |stored: &[String]| stored.iter().all(|row| row.contains("alice@example.com"));
    let is_hidden = |stored: &[String]| stored.iter().all(|row| row.contains("mail [REDACTED]"));

    let (rules, _) = store_on(&db.pool, local(), &ManualClock::new());
    assert!(is_hidden(
        &stored_of_service(&db, &rules, "checkout").await?
    ));
    assert!(is_as_sent(&stored_of_service(&db, &rules, "web").await?));

    sqlx::query(r#"DELETE FROM "Service" WHERE "_id" = $1::uuid"#)
        .bind(&deleted)
        .execute(&db.pool)
        .await?;
    assert!(is_as_sent(&stored_of_service(&db, &rules, "web").await?));
    assert!(is_hidden(
        &stored_of_service(&db, &rules, "Checkout").await?
    ));
    let back: String = sqlx::query_scalar(
        r#"SELECT _id::text FROM "Service" WHERE "projectId" = $1::uuid AND "telemetryServiceName" = 'Checkout'"#,
    )
    .bind(&db.project_id)
    .fetch_one(&db.pool)
    .await?;
    assert_ne!(back, deleted);

    // The rules are the new service's now.
    let (rules, _) = store_on(&db.pool, local(), &ManualClock::new());
    let read = [
        rules.load_log_scrub_rules(&db.project_id).await?,
        rules.load_trace_scrub_rules(&db.project_id).await?,
    ];
    for read in read {
        let services: Vec<_> = read.iter().map(|rule| rule.service_id.as_deref()).collect();
        assert_eq!(services, [Some(back.as_str())]);
    }
    assert!(is_hidden(
        &stored_of_service(&db, &rules, "checkout").await?
    ));
    assert!(is_as_sent(&stored_of_service(&db, &rules, "web").await?));
    Ok(())
}

/// A server whose PostgreSQL did not answer yet cannot say which projects have rules (#18869). It
/// takes no logs and no spans, so that they are sent again, and stores them once it can read the
/// rules.
#[tokio::test]
async fn logs_and_spans_wait_until_it_can_be_read_whether_their_project_has_rules() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let without_rules = add_project(&db.pool).await?;
    for table in ["LogScrubRule", "TraceScrubRule"] {
        insert(
            &db.pool,
            table,
            &db.project_id,
            &RuleRow::of("email", "email"),
        )
        .await?;
    }
    let mut busy = db.pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "LogScrubRule", "TraceScrubRule" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *busy)
        .await?;
    let hurried = (*db.pool.connect_options()).clone();
    let hurried = PgPool::connect_lazy_with(hurried.options([("lock_timeout", "50ms")]));
    let dir = tempfile::tempdir()?;
    let (store, _) = store_on(&hurried, local(), &ManualClock::new());
    let projects = [
        ("mine", db.project_id.as_str()),
        ("theirs", without_rules.as_str()),
    ];
    let (app, wal) = otlp(&dir, &db.pool, store, &projects)?;

    let resource = json!({ "attributes": [{ "key": "service.name", "value": string("api") }] });
    let logs = json!({ "resourceLogs": [{
        "resource": resource,
        "scopeLogs": [{ "logRecords": [{ "body": string("mail alice@example.com") }] }]
    }] });
    let traces = json!({ "resourceSpans": [{
        "resource": resource,
        "scopeSpans": [{ "spans": [{
            "traceId": "11".repeat(16),
            "spanId": "22".repeat(8),
            "name": "mail alice@example.com",
            "startTimeUnixNano": "100",
            "endTimeUnixNano": "200"
        }] }]
    }] });
    let sent = [("/otlp/v1/logs", logs), ("/otlp/v1/traces", traces)];
    for token in ["mine", "theirs"] {
        for (uri, body) in &sent {
            let (status, answer) = post(&app, uri, token, body.clone()).await?;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {answer}");
        }
    }
    assert!(wal.wal().read_pending().await?.is_empty());

    busy.rollback().await?;
    for token in ["mine", "theirs"] {
        for (uri, body) in &sent {
            let (status, answer) = post(&app, uri, token, body.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        }
    }
    let mut stored = Vec::new();
    for record in wal.wal().read_pending().await? {
        if [TABLE_LOG_V3, TABLE_SPAN_V3].contains(&&*record.table) {
            let row: Value = serde_json::from_slice(&record.payload)?;
            stored.push((row["projectId"] == without_rules.as_str(), row.to_string()));
        }
    }
    assert_eq!(stored.len(), 4);
    for (is_as_sent, row) in stored {
        assert_eq!(row.contains("alice@example.com"), is_as_sent, "{row}");
    }
    Ok(())
}

/// What is stored of a log and a span that say `said` and hold the exception `error`, in a project
/// whose one log rule and one trace rule are `row`: a row of the log, a row of the span and the
/// exception of each, with their tables' names.
async fn stored_of_an_error(
    row: &RuleRow,
    said: &str,
    error: Value,
) -> Result<Option<Vec<(String, Value)>>, Box<dyn std::error::Error>> {
    let Some(db) = db().await? else {
        return Ok(None);
    };
    for table in ["LogScrubRule", "TraceScrubRule"] {
        insert(&db.pool, table, &db.project_id, row).await?;
    }
    let dir = tempfile::tempdir()?;
    let (store, _) = store_on(&db.pool, local(), &ManualClock::new());
    let (app, wal) = otlp(&dir, &db.pool, store, &[("mine", db.project_id.as_str())])?;

    let resource = json!({ "attributes": [{ "key": "service.name", "value": string("api") }] });
    let now = chrono::Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or_default()
        .to_string();
    let logs = json!({ "resourceLogs": [{
        "resource": resource,
        "scopeLogs": [{ "logRecords": [{
            "timeUnixNano": now,
            "severityNumber": 17,
            "body": string(said),
            "attributes": error,
        }] }]
    }] });
    let traces = json!({ "resourceSpans": [{
        "resource": resource,
        "scopeSpans": [{ "spans": [{
            "traceId": "11".repeat(16),
            "spanId": "22".repeat(8),
            "name": said,
            "startTimeUnixNano": now,
            "endTimeUnixNano": now,
            "events": [{ "timeUnixNano": now, "name": "exception", "attributes": error }]
        }] }]
    }] });
    for (uri, body) in [("/otlp/v1/logs", logs), ("/otlp/v1/traces", traces)] {
        assert_eq!(post(&app, uri, "mine", body).await?.0, StatusCode::OK);
    }
    let mut stored = Vec::new();
    for record in wal.wal().read_pending().await? {
        if [TABLE_LOG_V3, TABLE_SPAN_V3, TABLE_EXCEPTION_V3].contains(&&*record.table) {
            let row = serde_json::from_slice(&record.payload)?;
            stored.push((record.table.to_string(), row));
        }
    }
    let mut tables: Vec<&str> = stored.iter().map(|(table, _)| table.as_str()).collect();
    tables.sort_unstable();
    let mut expected = [
        TABLE_LOG_V3,
        TABLE_SPAN_V3,
        TABLE_EXCEPTION_V3,
        TABLE_EXCEPTION_V3,
    ];
    expected.sort_unstable();
    assert_eq!(tables, expected);
    Ok(Some(stored))
}

#[tokio::test]
async fn a_rules_own_pattern_hides_in_logs_spans_and_exceptions() -> TestResult {
    // Between two Japanese letters `\b` stands beside a number in JavaScript, and in Rust's
    // expressions it does not (#17133).
    let number = RuleRow {
        custom_regex: Some(r"\b\d{10}\b"),
        ..RuleRow::of("number", "custom")
    };
    let said = "電話0312345678です";
    let error = json!([
        { "key": "exception.type", "value": string("OrderError") },
        { "key": "exception.message", "value": string(said) },
        { "key": "exception.stacktrace", "value": string(&format!("OrderError: {said}\n    at pay (app.js:10:5)")) },
    ]);
    let Some(stored) = stored_of_an_error(&number, said, error).await? else {
        return Ok(());
    };
    for (table, row) in stored {
        let row = row.to_string();
        assert!(row.contains("電話[REDACTED]です"), "{table}: {row}");
        assert!(!row.contains("0312345678"), "{table}: {row}");
    }
    Ok(())
}

/// A JSON log line in which a number stands after a line break and in a key, sent as a text and as
/// a list of its own: hidden in the log, the span and the exception of each, and every text that
/// was JSON is JSON (#17165).
#[tokio::test]
async fn a_json_line_is_scrubbed_everywhere_it_is_stored_and_stays_json() -> TestResult {
    let ssn = RuleRow {
        scrub_action: Some("redact"),
        ..RuleRow::of("ssn", "ssn")
    };
    let said = r#"{"msg":"line one\n536-22-1234\nnext","536-22-1234":1}"#;
    let left = r#"{"msg":"line one\n[REDACTED]\nnext","[REDACTED]":1}"#;
    let error = json!([
        { "key": "exception.type", "value": string("OrderError") },
        { "key": "exception.message", "value": string(said) },
        { "key": "notes", "value": { "arrayValue": { "values": [
            string("line one\n536-22-1234"),
            { "kvlistValue": { "values": [{ "key": "536-22-1234", "value": string("a key") }] } },
        ] } } },
    ]);
    let Some(stored) = stored_of_an_error(&ssn, said, error).await? else {
        return Ok(());
    };
    // The shape of a list sent as one stays, its keys too.
    let notes = json!(["line one\n[REDACTED]", { "536-22-1234": "a key" }]);
    for (table, row) in &stored {
        let (text, attributes) = match table.as_str() {
            TABLE_LOG_V3 => (&row["body"], Some(&row["attributes"])),
            TABLE_SPAN_V3 => (&row["name"], Some(&row["events"][0]["attributes"])),
            _ => (&row["message"], None),
        };
        assert_eq!(*text, left, "{table}: {row}");
        if let Some(attributes) = attributes {
            assert_eq!(attributes["exception.message"], left, "{table}: {row}");
            let list = match &attributes["notes"] {
                // As a log's attributes keep one.
                Value::String(text) => serde_json::from_str(text)?,
                list => list.clone(),
            };
            assert_eq!(list, notes, "{table}: {row}");
        }
    }
    Ok(())
}

//! A metric rule, a log recording rule, a drop filter or a scrub rule that cannot work is refused
//! when it is saved, with the reason, and one that works is saved (#17170, #18156): through the
//! hooks the app registers, on create and on update, in the words Node's services answered with.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_app::database::register_telemetry_validation_hooks;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use ou_telemetry::otlp_http::PipelineConfigProvider;
use ou_telemetry::pipeline_config::PgPipelineConfigProvider;
use ou_telemetry::telemetry_config::TelemetryConfigVersions;
use ou_telemetry::ttl_cache::ManualClock;
use ou_telemetry::BudgetSignal;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, send, signed_in_owner, Services, TestResult,
};

/// What a write answers: what it is refused with, or the row's id.
type Answer = Result<String, String>;

struct Rules {
    _database: TestPgDatabase,
    pool: PgPool,
    service: PgService,
    project: Uuid,
    props: InteractionProps,
}

impl Rules {
    /// The hooks on a database of its own; none without a PostgreSQL to test on.
    async fn start() -> TestResult<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let mut hooks = PgHookRegistry::new();
        register_telemetry_validation_hooks(&mut hooks, Some(pool.clone()))?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Rules', 'rules')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let mut props = InteractionProps::root();
        props.tenant_id = Some(project.to_string());
        Ok(Some(Self {
            _database: database,
            pool,
            service,
            project,
            props,
        }))
    }

    async fn create(&self, table: &str, fields: Value) -> TestResult<Answer> {
        let mut row = row(fields);
        row.insert("projectId".to_string(), json!(self.project.to_string()));
        let table = find_table(table).ok_or("the table")?;
        if table.find_column("name").is_some() {
            row.insert("name".to_string(), json!("A rule"));
        }
        let created = self
            .service
            .create(table, row, &self.props, Vec::new())
            .await;
        match created {
            Ok(created) => Ok(Ok(created.record["_id"]
                .as_str()
                .ok_or("the row's id")?
                .to_string())),
            Err(DbError::BadData(refusal)) => Ok(Err(refusal)),
            Err(other) => Err(other.into()),
        }
    }

    async fn update(&self, table: &str, id: &str, fields: Value) -> TestResult<Answer> {
        let update = UpdateBy::new(row(json!({ "_id": id })), row(fields), self.props.clone());
        let table = find_table(table).ok_or("the table")?;
        match self.service.update_by(table, update).await {
            Ok(updated) => {
                assert_eq!(updated, 1);
                Ok(Ok(id.to_string()))
            }
            Err(DbError::BadData(refusal)) => Ok(Err(refusal)),
            Err(other) => Err(other.into()),
        }
    }

    /// Adds `copies` of a saved rule, as they were there before saves were held to a limit.
    async fn copy(&self, table: &str, id: &str, copies: i64) -> TestResult {
        let copy = format!(
            r#"INSERT INTO "{table}"
               SELECT (jsonb_populate_record(rule, jsonb_build_object('_id', gen_random_uuid()))).*
               FROM "{table}" AS rule, generate_series(1, $2) WHERE rule."_id" = $1"#
        );
        sqlx::query(sqlx::AssertSqlSafe(copy))
            .bind(Uuid::parse_str(id)?)
            .bind(copies)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// As [`copy`](Self::copy), for each of so many new services.
    async fn copy_for_services(&self, rule: &str, services: i32, copies: i32) -> TestResult {
        sqlx::query(
            r#"WITH added AS (INSERT INTO "Service" ("projectId", "name", "slug", "version")
                              SELECT $1, 's' || n, 's' || n, 1 FROM generate_series(1, $3) AS n
                              RETURNING "_id")
               INSERT INTO "MetricPipelineRule"
               SELECT (jsonb_populate_record(rule, jsonb_build_object('_id', gen_random_uuid(), 'serviceId', added."_id"))).*
               FROM "MetricPipelineRule" AS rule, added, generate_series(1, $4) WHERE rule."_id" = $2"#,
        )
        .bind(self.project)
        .bind(Uuid::parse_str(rule)?)
        .bind(services)
        .bind(copies)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The metric rules that the project's metrics go through as they arrive.
    async fn metric_rules_used(&self) -> TestResult<Vec<String>> {
        let clock = ManualClock::new();
        let versions = Arc::new(TelemetryConfigVersions::new(None, None, clock.clone()));
        let config = PgPipelineConfigProvider::new(self.pool.clone(), versions, clock)
            .get_project_config(&self.project.to_string(), BudgetSignal::Metrics)
            .await?;
        let rules = config.metric_rules.iter();
        Ok(rules.map(|rule| rule.id.clone()).collect())
    }

    async fn add_service(&self, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A column of a saved row, as PostgreSQL has it.
    async fn saved(&self, table: &str, id: &str, column: &str) -> TestResult<Value> {
        let read = format!(r#"SELECT to_jsonb("{column}") FROM "{table}" WHERE "_id" = $1"#);
        let value: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(read))
            .bind(Uuid::parse_str(id)?)
            .fetch_one(&self.pool)
            .await?;
        Ok(value.unwrap_or(Value::Null))
    }
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A rule of each list that ingest reads for a project, with what the list's rules are called.
fn of_each_list() -> [(&'static str, Value, &'static str); 8] {
    let filter = json!({ "filterQuery": "name = 'a'", "action": "drop" });
    let scrub = json!({ "patternType": "email", "scrubAction": "redact", "fieldsToScrub": "both" });
    let price = json!({
        "modelPrefix": "a-model", "inputPricePerMillionTokensInUSD": 1,
        "outputPricePerMillionTokensInUSD": 1,
    });
    let for_all = "metric pipeline rules that apply to every service";
    [
        ("LogPipeline", json!({}), "log pipelines of a project"),
        ("TracePipeline", json!({}), "trace pipelines of a project"),
        (
            "LogDropFilter",
            filter.clone(),
            "log drop filters of a project",
        ),
        ("TraceDropFilter", filter, "trace drop filters of a project"),
        (
            "LogScrubRule",
            scrub.clone(),
            "log scrub rules of a project",
        ),
        (
            "TraceScrubRule",
            with(&scrub, json!({ "fieldsToScrub": "all" })),
            "trace scrub rules of a project",
        ),
        ("LlmModelPrice", price, "LLM model prices of a project"),
        ("MetricPipelineRule", json!({ "ruleType": "Drop" }), for_all),
    ]
}

/// `fields` with `more`.
fn with(fields: &Value, more: Value) -> Value {
    let mut fields = row(fields.clone());
    fields.extend(row(more));
    Value::Object(fields)
}

#[tokio::test]
async fn no_more_rules_of_a_list_can_be_on_than_are_read() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    for (table, fields, what) in of_each_list() {
        let first = rules.create(table, fields.clone()).await??;
        rules.copy(table, &first, 9_998).await?;
        // Two at once, and room for one.
        let (one, other) = tokio::join!(
            rules.create(table, fields.clone()),
            rules.create(table, fields.clone())
        );
        let refused = Err(format!(
            "At most 10,000 {what} can be on. Turn off or delete one first."
        ));
        let (one, other) = (one?, other?);
        assert_ne!(one.is_ok(), other.is_ok(), "{table}: {one:?}, {other:?}");
        assert!([one, other].contains(&refused), "{table}");

        // One that is off can be there, and is not turned on.
        let off = with(&fields, json!({ "isEnabled": false }));
        let off = rules.create(table, off).await??;
        let on = json!({ "isEnabled": true });
        assert_eq!(rules.update(table, &off, on.clone()).await?, refused);
        // Those that are on can be changed, and one that is turned off leaves room.
        let description = json!({ "description": "Why it is there" });
        rules.update(table, &first, description).await??;
        let changed = json!({ "isEnabled": false });
        rules.update(table, &first, changed).await??;
        rules.update(table, &off, on).await??;
    }
    Ok(())
}

#[tokio::test]
async fn a_service_can_have_its_first_metric_rules_whatever_others_have() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let table = "MetricPipelineRule";
    let [many, few] = [
        rules.add_service("many").await?,
        rules.add_service("few").await?,
    ];
    let of = |service: Uuid| json!({ "ruleType": "Drop", "serviceId": service.to_string() });
    let first = rules.create(table, of(many)).await??;
    rules.copy(table, &first, 5_098).await?;
    rules.create(table, of(many)).await??;
    let refused = Err(
        "At most 5,000 metric pipeline rules for single services can be on beyond the first 100, or 80\u{a0}KB, of each. Turn off or delete one first."
            .to_string(),
    );
    assert_eq!(rules.create(table, of(many)).await?, refused);

    let of_few = rules.create(table, of(few)).await??;
    rules.copy(table, &of_few, 98).await?;
    let hundredth = rules.create(table, of(few)).await??;
    assert_eq!(rules.create(table, of(few)).await?, refused);
    // Those for every service have room of their own.
    rules.create(table, json!({ "ruleType": "Drop" })).await??;

    // One that is moved is one more of the service it is moved to.
    let [to_many, to_few] = [many, few].map(|service| json!({ "serviceId": service.to_string() }));
    assert_eq!(rules.update(table, &hundredth, to_many).await?, refused);
    rules.update(table, &first, to_few).await??;
    assert_eq!(rules.metric_rules_used().await?.len(), 5_201);
    Ok(())
}

#[tokio::test]
async fn a_metric_rule_that_would_put_another_services_out_of_use_is_refused() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let table = "MetricPipelineRule";
    let [one, payments] = [
        rules.add_service("one").await?,
        rules.add_service("payments").await?,
    ];
    // Ten services with a thousand each, from before that was refused.
    let drop = json!({ "ruleType": "Drop", "serviceId": one.to_string() });
    let first = rules.create(table, drop).await??;
    rules.copy(table, &first, 999).await?;
    rules.copy_for_services(&first, 9, 1_000).await?;

    let refused = Err(
        "At most 10,000 metric pipeline rules for single services can be on. Turn off or delete one first."
            .to_string(),
    );
    let redact = json!({
        "ruleType": "RedactAttribute", "addAttributeKey": "user.email",
        "serviceId": payments.to_string(),
    });
    assert_eq!(rules.create(table, redact.clone()).await?, refused);
    let [on, off] = [true, false].map(|is_on| json!({ "isEnabled": is_on }));
    let redact = rules.create(table, with(&redact, off.clone())).await??;
    assert_eq!(rules.update(table, &redact, on.clone()).await?, refused);

    // Those that are on can be changed, and one that is turned off leaves room for one that is
    // used then. It does not get its place back from that one, though it was there before.
    let description = json!({ "description": "Why it is there" });
    rules.update(table, &first, description).await??;
    rules.update(table, &first, off).await??;
    rules.update(table, &redact, on.clone()).await??;
    assert_eq!(rules.update(table, &first, on).await?, refused);
    let used = rules.metric_rules_used().await?;
    assert_eq!((used.len(), used.contains(&redact)), (10_000, true));
    Ok(())
}

#[tokio::test]
async fn the_metric_rules_of_all_services_have_no_more_text_than_is_read() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let table = "MetricPipelineRule";
    let mut services = Vec::new();
    for name in ["long", "other", "another"] {
        services.push(rules.add_service(name).await?.to_string());
    }
    let filters = |kb: usize| json!([{ "checkOn": "Metric Name", "conditionType": "Equal To", "value": "a".repeat(kb << 10) }]);
    let of = |service: usize, kb: usize| json!({ "ruleType": "Drop", "serviceId": services[service], "filters": filters(kb) });
    let refused = |most: &str| {
        Err(format!(
            "At most {most}. Make this one shorter, or turn off or delete others first."
        ))
    };
    let of_later = refused("4\u{a0}MB of metric pipeline rules for single services can be on beyond the first 100, or 80\u{a0}KB, of each");

    // A long rule leaves the other services room for short ones.
    rules.create(table, of(0, 3 << 10)).await??;
    assert_eq!(rules.create(table, of(1, 2 << 10)).await?, of_later);
    let short = rules.create(table, of(1, 60)).await??;
    let longer = json!({ "filters": filters(2 << 10) });
    assert_eq!(rules.update(table, &short, longer).await?, of_later);

    // Nor do the short ones take its place.
    rules.copy_for_services(&short, 83, 1).await?;
    let of_all = refused("8\u{a0}MB of metric pipeline rules for single services can be on");
    assert_eq!(rules.create(table, of(2, 60)).await?, of_all);
    rules.create(table, of(2, 1)).await??;
    assert_eq!(rules.metric_rules_used().await?.len(), 86);
    Ok(())
}

#[tokio::test]
async fn no_more_text_of_a_list_can_be_on_than_is_read() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    for (pipelines, column, processors, what) in [
        (
            "LogPipeline",
            "logPipelineId",
            "LogPipelineProcessor",
            "log",
        ),
        (
            "TracePipeline",
            "tracePipelineId",
            "TracePipelineProcessor",
            "trace",
        ),
    ] {
        let pipeline = rules.create(pipelines, json!({})).await??;
        let settings = |mb: usize| json!({ "sourceKey": "a".repeat(mb << 20), "targetKey": "b" });
        let named = json!({ "processorType": "AttributeRemapper", column: pipeline });
        let of = |mb: usize| with(&named, json!({ "configuration": settings(mb) }));
        let refused = Err(format!(
            "At most 8\u{a0}MB of {what} pipeline processors of a project can be on. Make this one shorter, or turn off or delete others first."
        ));
        let long = rules.create(processors, of(6)).await??;
        let short = rules.create(processors, of(1)).await??;
        assert_eq!(rules.create(processors, of(1)).await?, refused);
        let longer = json!({ "configuration": settings(2) });
        assert_eq!(
            rules.update(processors, &short, longer.clone()).await?,
            refused
        );

        // A list that had more before can be changed to anything that has no more.
        let before = format!(r#"UPDATE "{processors}" SET configuration = $1 WHERE "_id" = $2"#);
        sqlx::query(sqlx::AssertSqlSafe(before))
            .bind(settings(12))
            .bind(Uuid::parse_str(&long)?)
            .execute(&rules.pool)
            .await?;
        rules
            .update(processors, &short, json!({ "sortOrder": 7 }))
            .await??;
        assert_eq!(
            rules.update(processors, &short, longer.clone()).await?,
            refused
        );
        let shorter = json!({ "configuration": settings(9) });
        rules.update(processors, &long, shorter).await??;
        rules
            .update(processors, &long, json!({ "isEnabled": false }))
            .await??;
        rules.update(processors, &short, longer).await??;
    }
    Ok(())
}

#[tokio::test]
async fn a_metric_rules_pattern_is_checked_by_what_runs_it() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let filters = |condition: &str, value: &str| {
        json!([
            { "checkOn": "Metric Name", "conditionType": "Starts With", "value": "(http" },
            {
                "checkOn": "Attribute", "attributeKey": "route",
                "conditionType": condition, "value": value,
            },
        ])
    };
    let rule = |filters: Value| json!({ "ruleType": "Drop", "filters": filters });
    let saved = rules
        .create("MetricPipelineRule", rule(filters("Contains", "x")))
        .await??;

    let not_valid = |reason: &str| {
        format!("Filter 2: the pattern is not a valid regular expression ({reason}), so the filter would never match. Fix the pattern.")
    };
    let refers_back = "Filter 2: the pattern refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it.";
    let no_type = "Filter 2: \"IP Address\" is no pattern type, so the filter would never match. Pick Email Address, Credit Card Number, SSN, Phone Number or IP Address.";
    for (condition, value, refusal) in [
        ("Matches Regex", r"^(?!test).*", None),
        ("Does Not Match Regex", r"(?<=a)b", None),
        ("Matches Regex", r"[\w-\.]+", None),
        ("Matches Regex", r"a{1,2000}\w{500}", None),
        ("Matches Regex", "", None),
        (
            "Matches Regex",
            r"(?i)abc",
            Some(not_valid("Invalid group")),
        ),
        (
            "Does Not Match Regex",
            "[unclosed",
            Some(not_valid("Unterminated character class")),
        ),
        ("Matches Regex", r"(\w)\1", Some(refers_back.to_string())),
        ("Matches Pattern Type", "ipAddress", None),
        (
            "Matches Pattern Type",
            "IP Address",
            Some(no_type.to_string()),
        ),
    ] {
        let sent = filters(condition, value);
        let created = rules
            .create("MetricPipelineRule", rule(sent.clone()))
            .await?;
        let updated = rules
            .update("MetricPipelineRule", &saved, json!({ "filters": sent }))
            .await?;
        assert_eq!(created.err(), refusal, "{condition} {value}");
        assert_eq!(updated.err(), refusal, "{condition} {value}");
    }

    // A rule saved before with a pattern that never runs can still be changed and switched off.
    sqlx::query(r#"UPDATE "MetricPipelineRule" SET "filters" = $1 WHERE "_id" = $2"#)
        .bind(filters("Matches Regex", "(?i)abc"))
        .bind(Uuid::parse_str(&saved)?)
        .execute(&rules.pool)
        .await?;
    let others = json!({ "ruleType": "Sample", "samplePercentage": 10, "isEnabled": false });
    let changed = rules.update("MetricPipelineRule", &saved, others).await?;
    assert_eq!(changed, Ok(saved));
    Ok(())
}

#[tokio::test]
async fn a_rename_that_does_not_say_which_metric_is_refused() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let table = "MetricPipelineRule";
    let unnamed = "Enter the current name of the metric to rename under Rename From (renameFromKey), or add a filter on Metric Name. Without either, the rule does not say which metric to rename.".to_string();
    let on_the_name =
        json!([{ "checkOn": "Metric Name", "conditionType": "Equal To", "value": "a.name" }]);
    let on_an_attribute =
        json!([{ "checkOn": "Attribute", "attributeKey": "env", "conditionType": "Is Present" }]);
    let rename = |from: Value, filters: Value| {
        json!({
            "ruleType": "RenameMetric", "renameFromKey": from, "renameToKey": "a.new.name",
            "filters": filters,
        })
    };
    for (rule, refusal) in [
        (rename(json!("a.name"), json!([])), None),
        (rename(json!("a.name"), on_an_attribute.clone()), None),
        (rename(json!(null), on_the_name.clone()), None),
        (rename(json!(null), json!(on_the_name.to_string())), None),
        (rename(json!(null), json!([])), Some(&unnamed)),
        (rename(json!("  "), json!(null)), Some(&unnamed)),
        (rename(json!(null), on_an_attribute.clone()), Some(&unnamed)),
        (
            json!({ "ruleType": "RenameMetric", "renameToKey": "a.new.name" }),
            Some(&unnamed),
        ),
        (json!({ "ruleType": "Drop" }), None),
    ] {
        let created = rules.create(table, rule.clone()).await?;
        assert_eq!(created.err().as_ref(), refusal, "{rule}");
    }

    // A change is judged with what the rule has besides.
    let named = rules
        .create(table, rename(json!("a.name"), json!([])))
        .await??;
    let filtered = rules
        .create(table, rename(json!(null), on_the_name))
        .await??;
    let drops = rules
        .create(
            table,
            json!({ "ruleType": "Drop", "renameToKey": "a.new.name" }),
        )
        .await??;
    let becomes_a_rename = json!({ "ruleType": "RenameMetric" });
    for (id, change, refusal) in [
        (&named, json!({ "renameFromKey": null }), Some(&unnamed)),
        (&named, json!({ "renameFromKey": "another.name" }), None),
        (&filtered, json!({ "filters": [] }), Some(&unnamed)),
        (
            &filtered,
            json!({ "filters": on_an_attribute }),
            Some(&unnamed),
        ),
        (
            &filtered,
            json!({ "filters": [], "renameFromKey": "a.name" }),
            None,
        ),
        (&drops, becomes_a_rename.clone(), Some(&unnamed)),
        (&drops, json!({ "filters": on_an_attribute }), None),
    ] {
        let changed = rules.update(table, id, change.clone()).await?;
        assert_eq!(changed.err().as_ref(), refusal, "{change}");
    }

    // One saved before this was asked can still be renamed, changed and switched off, and
    // told which metric it is for.
    sqlx::query(r#"UPDATE "MetricPipelineRule" SET "ruleType" = 'RenameMetric' WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&drops)?)
        .execute(&rules.pool)
        .await?;
    for change in [
        json!({ "name": "Another name", "isEnabled": false }),
        json!({ "ruleType": "RenameMetric", "renameFromKey": null, "filters": [], "renameToKey": "b.new.name" }),
        json!({ "renameFromKey": "a.name" }),
    ] {
        rules.update(table, &drops, change).await??;
    }
    let emptied = rules
        .update(table, &drops, json!({ "renameFromKey": "" }))
        .await?;
    assert_eq!(emptied, Err(unnamed));
    Ok(())
}

#[tokio::test]
async fn a_metric_rule_without_what_its_type_needs_is_refused() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let table = "MetricPipelineRule";
    let no_key = "Enter the attribute to act on under Attribute Key (addAttributeKey). Without it, the rule would change nothing.";
    let no_old_key = "Enter the attribute to rename under Rename From (renameFromKey). Without it, the rule would change nothing.";
    let no_new_key = "Enter the attribute's new key under Rename To (renameToKey). Without it, the rule would change nothing.";
    let no_share = "Enter the percentage of data points to keep under Sample Percentage (samplePercentage). Without it, the rule would keep all of them.";

    // What each type needs, without it, and what is said then.
    let kinds = [
        (
            "RedactAttribute",
            json!({ "addAttributeKey": "user" }),
            no_key,
        ),
        (
            "RemoveAttribute",
            json!({ "addAttributeKey": "user" }),
            no_key,
        ),
        ("AddAttribute", json!({ "addAttributeKey": "tier" }), no_key),
        (
            "RenameAttribute",
            json!({ "renameFromKey": "env", "renameToKey": "stage" }),
            no_old_key,
        ),
        (
            "RenameAttribute",
            json!({ "renameToKey": "stage", "renameFromKey": "env" }),
            no_new_key,
        ),
        ("Sample", json!({ "samplePercentage": 0 }), no_share),
    ];
    for (rule_type, needs, refusal) in &kinds {
        let missing = match *refusal {
            message if message == no_old_key => "renameFromKey",
            message if message == no_new_key => "renameToKey",
            message if message == no_share => "samplePercentage",
            _ => "addAttributeKey",
        };
        let mut complete = needs.clone();
        complete["ruleType"] = json!(rule_type);
        let saved = rules.create(table, complete.clone()).await??;
        let mut empty = vec![json!(null)];
        if missing != "samplePercentage" {
            empty.extend([json!(""), json!("  ")]);
        }
        for value in empty {
            let mut lacking = complete.clone();
            lacking[missing] = value.clone();
            let created = rules.create(table, lacking).await?;
            assert_eq!(created, Err((*refusal).to_string()), "{rule_type} {value}");
            let emptied = rules
                .update(table, &saved, json!({ missing: value }))
                .await?;
            assert_eq!(emptied, Err((*refusal).to_string()), "{rule_type} {value}");
        }

        // One saved before this was asked keeps its other settings open to change... The
        // percentage alone was never missing: its column is never empty.
        if missing == "samplePercentage" {
            continue;
        }
        let column =
            format!(r#"UPDATE "MetricPipelineRule" SET "{missing}" = NULL WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(column))
            .bind(Uuid::parse_str(&saved)?)
            .execute(&rules.pool)
            .await?;
        for change in [
            json!({ "name": "Another name", "isEnabled": false }),
            json!({ "ruleType": rule_type, "filters": [], missing: null }),
        ] {
            rules.update(table, &saved, change).await??;
        }
        // ...but becomes no other rule that lacks something, and works once it has it.
        let other = if *rule_type == "AddAttribute" {
            "RenameAttribute"
        } else {
            "AddAttribute"
        };
        let changed = rules
            .update(table, &saved, json!({ "ruleType": other }))
            .await?;
        assert!(changed.is_err(), "{rule_type} became {other}");
        rules
            .update(table, &saved, json!({ missing: complete[missing] }))
            .await??;
    }

    // An empty value is a value, and a key is kept without the blanks around it.
    let added =
        json!({ "ruleType": "AddAttribute", "addAttributeKey": " tier ", "addAttributeValue": "" });
    let added = rules.create(table, added).await??;
    let key = rules.saved(table, &added, "addAttributeKey").await?;
    assert_eq!(key, json!("tier"));
    rules
        .update(table, &added, json!({ "addAttributeKey": "\tlevel" }))
        .await??;
    let key = rules.saved(table, &added, "addAttributeKey").await?;
    assert_eq!(key, json!("level"));
    Ok(())
}

#[tokio::test]
async fn an_output_metric_name_with_a_space_is_saved() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    // As long as the column takes, and three bytes to a character.
    let in_japanese = "\u{6ce8}\u{6587}\u{6570}".repeat(33);
    for table in [
        "MetricRecordingRule",
        "TraceRecordingRule",
        "LogRecordingRule",
    ] {
        let sent = json!({
            "outputMetricName": "Orders per minute",
            "definition": { "aggregationType": "Count" },
        });
        let id = rules.create(table, sent).await??;
        assert_eq!(
            rules.saved(table, &id, "outputMetricName").await?,
            json!("Orders per minute"),
            "{table}"
        );
        for name in ["Orders per hour", &in_japanese] {
            rules
                .update(table, &id, json!({ "outputMetricName": name }))
                .await??;
            assert_eq!(
                rules.saved(table, &id, "outputMetricName").await?,
                json!(name),
                "{table}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_log_recording_rule_that_cannot_work_is_refused_with_the_reason() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let table = "LogRecordingRule";
    let rule =
        |definition: Value| json!({ "outputMetricName": "errors", "definition": definition });
    let count = json!({ "aggregationType": "Count", "groupByAttributes": [] });
    let id = rules.create(table, rule(count)).await??;
    let kept = rules.saved(table, &id, "definition").await?;

    let one_of = "Choose one of: Count, Avg, Sum, Min, Max, P50, P75, P90, P95, P99.";
    for (definition, refusal) in [
        (json!(null), "Definition is required.".to_string()),
        (json!({}), "Choose an aggregation.".to_string()),
        (
            json!({ "filter": { "body": "timeout" } }),
            "Choose an aggregation.".to_string(),
        ),
        (
            json!({ "aggregationType": "Median", "valueAttribute": "latency" }),
            format!("Unknown aggregation \"Median\". {one_of}"),
        ),
        (
            json!({ "aggregationType": "Avg" }),
            "Choose the numeric attribute to aggregate (e.g. latency).".to_string(),
        ),
        (
            json!({ "aggregationType": "Count", "filter": { "severityTexts": ["Loud"] } }),
            "\"Loud\" is not a log severity. Use one of: Unspecified, Information, Warning, Error, Trace, Debug, Fatal.".to_string(),
        ),
        (
            json!({ "aggregationType": "Count", "groupByAttributes": ["a b"] }),
            "Group by attribute \"a b\" may only contain letters, digits and . _ : / - characters.".to_string(),
        ),
        (
            json!({ "aggregationType": "Count", "groupByAttributes": ["a", "b", "c", "d", "e", "f"] }),
            "A rule can group by at most 5 attributes.".to_string(),
        ),
        (
            json!({ "aggregationType": "Count", "filter": { "attributeFilters": [{ "key": "env", "value": "" }] } }),
            "Each attribute filter needs both a key and a value (or remove the row).".to_string(),
        ),
    ] {
        let created = rules.create(table, rule(definition.clone())).await?;
        assert_eq!(created, Err(refusal.clone()), "{definition}");
        let sent = json!({ "definition": definition });
        let updated = rules.update(table, &id, sent).await?;
        assert_eq!(updated, Err(refusal), "{definition}");
    }
    assert_eq!(rules.saved(table, &id, "definition").await?, kept);

    // What is accepted is stored trimmed and without repeats, on create and on update.
    let sent = json!({
        "aggregationType": "P95",
        "valueAttribute": " latency ",
        "groupByAttributes": ["gw_name", "", " site "],
        "filter": { "severityTexts": ["Error", "Error"], "body": " slow " },
    });
    let stored = json!({
        "aggregationType": "P95",
        "valueAttribute": "latency",
        "groupByAttributes": ["gw_name", "site"],
        "unit": "",
        "filter": {
            "telemetryServiceIds": [],
            "severityTexts": ["Error"],
            "body": "slow",
            "attributeFilters": [],
        },
    });
    let created = rules.create(table, rule(sent.clone())).await??;
    assert_eq!(rules.saved(table, &created, "definition").await?, stored);
    // The dashboard's JSON field sends it as text.
    let as_text = json!({ "definition": sent.to_string() });
    rules.update(table, &id, as_text).await??;
    assert_eq!(rules.saved(table, &id, "definition").await?, stored);
    // An update of something else leaves it.
    let renamed = json!({ "name": "Latency", "isEnabled": false });
    rules.update(table, &id, renamed).await??;
    assert_eq!(rules.saved(table, &id, "definition").await?, stored);
    Ok(())
}

#[tokio::test]
async fn a_sample_keeps_from_1_to_99_percent() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    for (table, noun) in [("LogDropFilter", "logs"), ("TraceDropFilter", "spans")] {
        let sample = |percentage: Value| {
            json!({
                "filterQuery": "name = 'GET /health'", "action": "sample",
                "samplePercentage": percentage,
            })
        };
        let id = rules.create(table, sample(json!(50))).await??;
        let range = |whole: &str| {
            format!("Sample percentage must be {whole}between 1 and 99. Use the \"Drop\" action to discard every matching record, or disable the filter to keep every one.")
        };
        let required = format!("Sample percentage is required when the action is \"Sample\". Enter the percentage of matching {noun} to keep, between 1 and 99.");
        for (percentage, refusal) in [
            (json!(0), Some(range(""))),
            (json!(1), None),
            (json!(99), None),
            (json!(100), Some(range(""))),
            (json!(12.5), Some(range("a whole number "))),
            (json!(null), Some(required.clone())),
        ] {
            let created = rules.create(table, sample(percentage.clone())).await?;
            assert_eq!(created.err(), refusal, "{table} {percentage}");
            let sent = json!({ "samplePercentage": percentage });
            let updated = rules.update(table, &id, sent).await?;
            assert_eq!(updated.err(), refusal, "{table} {percentage}");
        }

        // An update of one field is judged with what the row has of the others.
        let drop = json!({ "filterQuery": "name = 'GET /health'", "action": "drop" });
        let drop = rules.create(table, drop).await??;
        let sampled = rules
            .update(table, &drop, json!({ "action": "sample" }))
            .await?;
        assert_eq!(sampled, Err(required), "{table}");
        let everything = format!("Filter query is required. A drop filter with an empty query matches every record, which would discard all of this project's {noun}. Add a condition, or delete the filter.");
        let emptied = rules
            .update(table, &drop, json!({ "filterQuery": "  " }))
            .await?;
        assert_eq!(emptied, Err(everything.clone()), "{table}");
        let created = rules.create(table, json!({ "action": "drop" })).await?;
        assert_eq!(created, Err(everything), "{table}");
    }
    Ok(())
}

#[tokio::test]
async fn the_attributes_a_scrub_rule_names_are_stored_as_a_list() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let column = "attributeKeys";
    let listed = json!(["customer_name", "request.headers"]);
    for table in ["LogScrubRule", "TraceScrubRule"] {
        for pattern_type in ["namedKeys", "email"] {
            for sent in [
                json!("customer_name\r\n request.headers \n\nCustomer_Name\n"),
                json!("customer_name, request.headers"),
                json!(["customer_name", "request.headers", "customer_name", ""]),
                json!(r#"["customer_name", "request.headers"]"#),
            ] {
                let rule = json!({ "patternType": pattern_type, "attributeKeys": sent });
                let id = rules.create(table, rule).await??;
                assert_eq!(rules.saved(table, &id, column).await?, listed, "{sent}");
                for (sent, listed) in [
                    (json!("user.email"), json!(["user.email"])),
                    (sent, listed.clone()),
                ] {
                    let change = json!({ "attributeKeys": sent });
                    rules.update(table, &id, change).await??;
                    assert_eq!(rules.saved(table, &id, column).await?, listed, "{sent}");
                }
            }
        }

        // A rule for a pattern reads every attribute when it names none.
        let rule = json!({ "patternType": "email" });
        let id = rules.create(table, rule).await??;
        assert_eq!(rules.saved(table, &id, column).await?, Value::Null);
        for (sent, stored) in [(json!(" \n"), json!([])), (Value::Null, Value::Null)] {
            let change = json!({ "attributeKeys": sent });
            rules.update(table, &id, change).await??;
            assert_eq!(rules.saved(table, &id, column).await?, stored, "{sent}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_scrub_rule_that_would_hide_less_than_it_says_is_refused_with_the_reason() -> TestResult {
    let Some(rules) = Rules::start().await? else {
        return Ok(());
    };
    let none = "A Named Attributes rule hides the attributes it names, and this one names none, so it would scrub nothing. Enter at least one attribute key, such as customer_name.";
    let too_many = "A rule names at most 50 attributes. Name a prefix they share instead, such as request.headers, or split them into several rules.";
    let too_long = "An attribute key is at most 256 characters long.";
    let a_tab = "An attribute key holds no tab and no line break. Write one key a line.";
    let types = "email, creditCard, ssn, phoneNumber, ipAddress, postalCode, coordinates, sensitiveKeys, namedKeys, custom";
    let no_type = |written: &str| {
        format!("Pattern type \"{written}\" is not one ingest can scrub with, so the rule would scrub nothing. Use one of {types}.")
    };
    let keys: Vec<String> = (0..51).map(|number| format!("key_{number}")).collect();
    let of_type = |pattern_type: &str| json!({ "patternType": pattern_type });
    let named = |keys: Value| json!({ "patternType": "namedKeys", "attributeKeys": keys });
    let only_in = |keys: Value| json!({ "patternType": "email", "attributeKeys": keys });
    for (table, records, fields) in [
        ("LogScrubRule", "logs", "body, attributes, both"),
        ("TraceScrubRule", "spans", "name, attributes, events, all"),
    ] {
        let id = rules.create(table, named(json!("customer_name"))).await??;
        for (written, refusal) in [
            (named(Value::Null), none.to_string()),
            (named(json!(" \n, ")), none.to_string()),
            (named(json!([])), none.to_string()),
            (named(json!(keys)), too_many.to_string()),
            (named(json!(keys.join("\n"))), too_many.to_string()),
            (only_in(json!(keys.join(","))), too_many.to_string()),
            (named(json!("k".repeat(257))), too_long.to_string()),
            (only_in(json!(["k".repeat(257)])), too_long.to_string()),
            (named(json!("customer_name\temail")), a_tab.to_string()),
            (
                of_type(" "),
                format!("Pattern type is required: one of {types}."),
            ),
            (of_type("Email"), no_type("Email")),
            (of_type("credit_card"), no_type("credit_card")),
            (
                json!({ "patternType": "email", "fieldsToScrub": "Attributes" }),
                format!("Fields to scrub \"Attributes\" is not one ingest knows, so the rule would scrub none of your {records}' fields. Use one of {fields}."),
            ),
            (
                json!({ "patternType": "email", "scrubAction": "Hash" }),
                "Scrub action \"Hash\" is not one ingest knows. Use one of redact, mask, hash."
                    .to_string(),
            ),
        ] {
            let created = rules.create(table, written.clone()).await?;
            assert_eq!(created.err().as_ref(), Some(&refusal), "{table} {written}");
            let updated = rules.update(table, &id, written.clone()).await?;
            assert_eq!(updated, Err(refusal), "{table} {written}");
        }
        let kept = rules.saved(table, &id, "attributeKeys").await?;
        assert_eq!(kept, json!(["customer_name"]), "{table}");

        // As many and as long as a rule takes.
        for keys in [json!(keys[..50]), json!(["k".repeat(256)])] {
            rules.update(table, &id, named(keys.clone())).await??;
            let kept = rules.saved(table, &id, "attributeKeys").await?;
            assert_eq!(kept, keys, "{table}");
        }
    }
    Ok(())
}

/// The attributes a scrub rule names, which an earlier build stored as the text the Dashboard sent,
/// are a list with every one of them. What is a list, or nothing, stays (#18156).
#[tokio::test]
async fn the_attributes_scrub_rules_name_become_lists() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Rules', 'rules')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let sixty: Vec<String> = (0..60).map(|number| format!("key_{number:02}")).collect();
    let stored = [
        ("a list", json!(["User", "user"])),
        ("a list as JSON", json!(r#"["customer_name"]"#)),
        ("many", json!(sixty.join("\n"))),
        ("nothing", Value::Null),
        ("typed", json!("customer_name\r\n request.headers,\n")),
    ];
    for table in ["LogScrubRule", "TraceScrubRule"] {
        for (name, keys) in &stored {
            let keys = (!keys.is_null()).then_some(keys);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("version", "projectId", "name", "patternType", "attributeKeys")
                   VALUES (1, $1, $2, 'email', $3)"#
            )))
            .bind(project)
            .bind(name)
            .bind(keys)
            .execute(&pool)
            .await?;
        }
    }

    let env = services.env(&[]);
    let secret = concat!("rules-", "encryption-0123456789").to_string();
    let runner = AppDomainDataMigrationRunner::new(pool.clone(), None, None, &env, secret, None);
    for _ in 0..2 {
        let name = "Repair:ScrubRulesListTheAttributesTheyName";
        runner.run_domain_migration(name).await?;
    }
    for table in ["LogScrubRule", "TraceScrubRule"] {
        let rules: Vec<(String, Option<Value>, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(
            format!(r#"SELECT "name", "attributeKeys", "version" FROM "{table}" ORDER BY "name""#),
        ))
        .fetch_all(&pool)
        .await?;
        let expected = [
            ("a list", Some(json!(["User", "user"])), 1),
            ("a list as JSON", Some(json!(["customer_name"])), 2),
            ("many", Some(json!(sixty)), 2),
            ("nothing", None, 1),
            (
                "typed",
                Some(json!(["customer_name", "request.headers"])),
                2,
            ),
        ];
        assert_eq!(
            rules,
            expected.map(|(name, keys, version)| (name.to_string(), keys, version)),
            "{table}"
        );
    }
    pool.close().await;
    Ok(())
}

/// The form of the Dashboard sends the attributes as they were typed, one on each line, with a new
/// rule and with every change of one. The API gives them as a list.
#[test]
fn a_rule_that_names_attributes_is_saved_as_the_dashboard_sends_it() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let project = project.to_string();
        let owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
        let ask = async |method: Method, path: &str, body: Value| -> TestResult<Value> {
            let mut request = Request::builder().method(method).uri(path);
            for (name, value) in owner
                .into_iter()
                .chain([("content-type", "application/json")])
            {
                request = request.header(name, value);
            }
            let request = request.body(Body::from(body.to_string()))?;
            let answer = send(&server.router, request).await?;
            assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
            answer.json()
        };

        for path in ["/api/log-scrub-rule", "/api/trace-scrub-rule"] {
            let rule = json!({
                "projectId": project,
                "name": "Scrub named attributes",
                "patternType": "namedKeys",
                "attributeKeys": "customer_name\nrequest.headers",
                "scrubAction": "redact",
                "isEnabled": true,
            });
            let made = ask(Method::POST, path, json!({ "data": rule })).await?;
            let path = format!("{path}/{}", made["_id"].as_str().ok_or("the rule's id")?);
            let read = format!("{path}/get-item");
            let select = json!({ "select": { "attributeKeys": true } });
            let rule = ask(Method::POST, &read, select.clone()).await?;
            let named = json!(["customer_name", "request.headers"]);
            assert_eq!(rule["attributeKeys"], named, "{path}");

            let change = json!({
                "name": "Scrub what customers send",
                "patternType": "namedKeys",
                "attributeKeys": "customer_name\nrequest.headers\nuser.email",
            });
            ask(Method::PUT, &path, json!({ "data": change })).await?;
            let rule = ask(Method::POST, &read, select).await?;
            let named = json!(["customer_name", "request.headers", "user.email"]);
            assert_eq!(rule["attributeKeys"], named, "{path}");
        }
        Ok(())
    })
}

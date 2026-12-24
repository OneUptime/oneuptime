//! A metric rule, a log recording rule or a drop filter that cannot work is refused when it is
//! saved, with the reason, and one that works is saved (#17170): through the hooks the app
//! registers, on create and on update, in the words Node's services answered with.

use ou_app::database::register_telemetry_validation_hooks;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use crate::support::TestResult;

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
        row.insert("name".to_string(), json!("A rule"));
        let table = find_table(table).ok_or("the table")?;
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

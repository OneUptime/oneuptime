//! What a monitor is used by, among the rules: each kind that can name one, in either form.

use super::projects_users_archivable_pg::{seed_and_build, send_json, PROJECT_A};
use axum::http::{Method, StatusCode};
use ou_db_pg::rule_emptied_limits::{lists_of, RuleLimitListKind};
use ou_db_pg::testing::{any_record, store_record};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The Dashboard writes the monitors of a rule as a condition, the API and Terraform as a list.
#[tokio::test]
async fn a_monitor_is_used_by_each_rule_that_names_it() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;
    let project = Uuid::parse_str(PROJECT_A)?;
    let tables = ou_schema_ir::pg_tables();

    let [in_a_condition, in_a_list, in_none] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let monitor = tables.iter().find(|table| table.table_name == "Monitor");
    let monitor = monitor.ok_or("Monitor")?;
    for id in [in_a_condition, in_a_list, in_none] {
        let mut row = any_record(monitor, id, project, |column| !column.nullable);
        row.insert("isArchived".to_string(), json!(false));
        store_record(&pool, "Monitor", &row).await?;
    }

    let mut rules = 0;
    for table in tables {
        let lists = lists_of(table.table_name).into_iter();
        let mut lists =
            lists.filter(|list| list.kind == RuleLimitListKind::Match && list.list == "monitors");
        let Some(list) = lists.next() else {
            continue;
        };
        rules += 1;
        for has_conditions in [true, false] {
            let id = Uuid::new_v4();
            let mut rule = any_record(table, id, project, |column| !column.nullable);
            if has_conditions {
                let condition = json!({ "field": "monitors", "operator": "HasAnyOf", "value": [in_a_condition] });
                rule.insert(
                    "criteria".to_string(),
                    json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [condition] }),
                );
            } else {
                let entry = Map::from_iter([
                    (list.rule_column.clone(), json!(id)),
                    (list.record_column.clone(), json!(in_a_list)),
                ]);
                store_record(&pool, list.join_table, &entry).await?;
            }
            store_record(&pool, table.table_name, &rule).await?;
        }

        for (monitor, expected) in [(in_a_condition, rules), (in_a_list, rules), (in_none, 0)] {
            let (status, used) = send_json(
                &h.app,
                Method::GET,
                &format!("/api/used-by/monitor/{monitor}"),
                Some(&h.owner_jwt),
                Some(PROJECT_A),
                None,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{used}");
            let mut groups = used["groups"].as_array().into_iter().flatten();
            let of_rules = groups.find(|group| group["relation"] == "MonitorRules");
            let count = of_rules.map_or(Value::from(0), |group| group["count"].clone());
            assert_eq!(count, expected, "with {}", table.table_name);
        }
    }
    assert!(rules >= 17, "{rules} kinds of rules");
    Ok(())
}

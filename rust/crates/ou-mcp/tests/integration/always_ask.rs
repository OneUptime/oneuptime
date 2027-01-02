//! The changes OneUptime asks a person before in every mode, as Node's `AIAlwaysAskChanges.ts`
//! said them: which writes of its records make each, and what an agent that sends one is told.

use crate::pg_stores::{call_tool, mcp_server_with, seed_api_key, seed_project_and_user};
use crate::tools_do_what_they_say::{call, rpc, state};
use ou_db_pg::{PgHookRegistry, PgServiceConfig};
use ou_mcp::always_ask::{
    asks_in_every_mode_refusal, find_always_ask_changes, AlwaysAskCondition, AlwaysAskPage,
    ALWAYS_ASK_CHANGES, ASKS_IN_EVERY_MODE_REFUSAL_PREFIX,
};
use ou_mcp::{build_router, McpOperation};
use ou_model_hooks::security_playbook::{SecurityPlaybookHooks, PLAYBOOK_ACTIONS};
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIXTURE: &str = include_str!("../fixtures/node_always_ask_changes.json");
const PAGE: &str = "https://oneuptime.test/dashboard/page";

const fn name_of(write: McpOperation) -> &'static str {
    match write {
        McpOperation::Create => "create",
        McpOperation::Update => "update",
        McpOperation::Delete => "delete",
        _ => "no write",
    }
}

#[test]
fn the_changes_and_the_refusals_are_nodes() -> TestResult {
    let node: Value = serde_json::from_str(FIXTURE)?;
    let ours: Vec<Value> = ALWAYS_ASK_CHANGES
        .iter()
        .map(|change| {
            let records: Vec<Value> = change
                .records
                .iter()
                .map(|record| {
                    let writes: Vec<&str> = record.writes.iter().map(|w| name_of(*w)).collect();
                    json!({
                        "tableName": record.table_name,
                        "writes": writes,
                        "columns": record.columns,
                        "comparesWith": record.compares_with,
                        "written": record.written,
                        "page": record.page.as_str(),
                    })
                })
                .collect();
            let refusals = [None, Some(PAGE)]
                .map(|page| asks_in_every_mode_refusal(change, "update_record", page));
            json!({
                "name": change.name,
                "product": change.product,
                "byAskAi": change.by_ask_ai,
                "onlyWhen": change.only_when.map(AlwaysAskCondition::as_str),
                "asksBecause": change.asks_because,
                "records": records,
                "refusals": refusals,
            })
        })
        .collect();
    let nodes = node["changes"].as_array().ok_or("no changes")?;
    assert_eq!(ours.len(), nodes.len());
    for (ours, nodes) in ours.iter().zip(nodes) {
        assert_eq!(ours, nodes);
    }
    Ok(())
}

#[test]
fn a_write_makes_the_changes_node_finds_in_it() -> TestResult {
    let node: Value = serde_json::from_str(FIXTURE)?;
    let answers = node["answers"].as_array().ok_or("no answers")?;
    assert!(answers.len() > 200);
    for asked in answers {
        let write = match asked["write"].as_str() {
            Some("create") => McpOperation::Create,
            Some("update") => McpOperation::Update,
            _ => McpOperation::Delete,
        };
        let table = asked["tableName"].as_str().ok_or("no table")?;
        let written = asked["data"].as_object().cloned().unwrap_or_default();
        let found: Vec<&str> =
            find_always_ask_changes(table, write, &written, asked["stored"].as_object())
                .iter()
                .map(|each| each.change.name)
                .collect();
        assert_eq!(json!(found), asked["found"], "{asked}");
    }
    Ok(())
}

/// The steps of a playbook that blocks an address, with a person's approval or without, in every
/// form the API takes them in: a list, the text of one, with any white space around it, and typed.
fn steps_in_every_form(waits: bool) -> [Value; 4] {
    let steps = json!([{ "action": "Block Address", "requiresApproval": waits }]);
    let text = steps.to_string();
    [
        steps,
        json!(text),
        json!(format!("\u{feff}{text}\u{a0}")),
        json!({ "_type": "Name", "value": text }),
    ]
}

/// A playbook's steps are judged as the playbook saves them, whatever form they are sent in.
#[test]
fn a_playbooks_steps_are_judged_in_every_form_the_api_takes() -> TestResult {
    for write in [McpOperation::Create, McpOperation::Update] {
        for waits in [false, true] {
            for steps in steps_in_every_form(waits) {
                let written = json!({ "name": "Contain", "steps": steps });
                let written = written.as_object().ok_or("no columns")?;
                let held = json!({ "steps": [] });
                let found =
                    find_always_ask_changes("SecurityPlaybook", write, written, held.as_object());
                assert_eq!(found.is_empty(), waits, "{write:?} {steps}");
            }
        }
    }
    Ok(())
}

/// The same over the API, on a PostgreSQL database of the test's own: an agent saves no playbook
/// whose containment waits for nobody, though its key's owner could; one that waits is saved.
#[tokio::test]
async fn pg_an_agent_saves_no_playbook_whose_containment_waits_for_nobody() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, _, _) =
        seed_project_and_user(&pool, "Contains", "contains", "dev@contains.test").await?;
    let key = seed_api_key(&pool, project, &[("ProjectOwner", None, false)]).await?;
    let mut hooks = PgHookRegistry::new();
    hooks.register("SecurityPlaybook", Arc::new(SecurityPlaybookHooks))?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let app = mcp_server_with(config, &pool);
    let mut saved: i64 = 0;
    for waits in [false, true] {
        for steps in steps_in_every_form(waits) {
            let playbook = json!({ "name": "Contain", "steps": steps });
            let answer = call_tool(&app, &key, "create_security_playbook", playbook).await?;
            let refused = answer["structuredContent"]["error"]
                .as_str()
                .is_some_and(|error| error.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX));
            assert_eq!(refused, !waits, "{steps} {answer}");
            saved += i64::from(waits);
            let playbooks: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "SecurityPlaybook""#)
                .fetch_one(&pool)
                .await?;
            assert_eq!(playbooks, saved, "{steps} {answer}");
        }
    }
    Ok(())
}

/// The actions whose steps wait for a person's approval are the playbook's own: each that cuts
/// somebody or something off, and each response on a data store.
#[test]
fn every_containment_a_playbook_runs_is_asked_about() -> TestResult {
    for action in PLAYBOOK_ACTIONS {
        let config = json!({ "connectionId": "550e8400-e29b-41d4-a716-446655440000" });
        let steps =
            json!([{ "action": action.action, "config": config, "requiresApproval": false }]);
        let written = json!({ "steps": steps });
        let written = written.as_object().ok_or("no columns")?;
        let found =
            find_always_ask_changes("SecurityPlaybook", McpOperation::Create, written, None);
        let is_response_on_a_store = matches!(
            action.action,
            "Block Data Store Public Access" | "Revoke Data Store Sharing"
        );
        assert_eq!(
            !found.is_empty(),
            action.is_disruptive || is_response_on_a_store,
            "{}",
            action.action
        );
    }
    Ok(())
}

#[test]
fn every_change_names_records_and_columns_this_server_has() -> TestResult {
    for change in ALWAYS_ASK_CHANGES {
        for record in change.records {
            let name = record.table_name;
            let table = ou_schema_ir::find_pg_table(name).ok_or_else(|| format!("no {name}"))?;
            // A field is a column of the table, or a relation of its model (a rule's labels).
            for column in record.columns.iter().chain(record.compares_with) {
                let is_column = table.columns().iter().any(|each| each.name == *column);
                let is_relation = table
                    .relations()
                    .iter()
                    .any(|each| each.property_name == *column);
                assert!(is_column || is_relation, "{name}.{column}");
            }
        }
    }
    Ok(())
}

/// What its tools refuse is said where an agent reads the record's fields.
#[tokio::test]
async fn a_record_is_described_with_the_changes_a_person_is_asked_about() -> TestResult {
    let described = |name: &'static str| async move {
        let asked = call(
            1,
            "oneuptime_describe_resource",
            json!({ "resource": name }),
        );
        let (_, answer) = rpc(&build_router(state().0), asked, None).await?;
        Ok::<_, Box<dyn std::error::Error>>(answer["result"]["structuredContent"]["usage"].clone())
    };
    assert_eq!(
        described("Label").await?["asksAPerson"],
        "OneUptime asks a person before these in every mode, so its tools refuse them and name the page in OneUptime where the person makes the change; do not retry one or make it another way. A label that says production renamed or deleted: an update of name, of a label whose name says production (such as \"Production\", \"prod\" or \"env: live\"), to a name that does not. A label that says production renamed or deleted: a delete of a label whose name says production. Every other write is made as usual."
    );
    assert_eq!(described("Monitor").await?.get("asksAPerson"), None);
    Ok(())
}

#[test]
fn each_page_is_where_the_dashboard_has_it() {
    let (record, store) = (Some("r1"), Some("s1"));
    for (page, known, unknown) in [
        (
            AlwaysAskPage::DataSecurityIssue,
            Some("data-security/issues/r1"),
            None,
        ),
        (
            AlwaysAskPage::DataStoreFindings,
            Some("data-security/stores/s1/inside"),
            None,
        ),
        (
            AlwaysAskPage::DataStoreOwners,
            Some("data-security/stores/s1/owners"),
            None,
        ),
        (
            AlwaysAskPage::DataStoreSettings,
            Some("data-security/stores/s1/settings"),
            None,
        ),
        (
            AlwaysAskPage::ResidencyRules,
            Some("data-security/settings/residency"),
            Some("data-security/settings/residency"),
        ),
        (
            AlwaysAskPage::OwnerRules,
            Some("data-security/settings/owner-rules"),
            Some("data-security/settings/owner-rules"),
        ),
        (
            AlwaysAskPage::LabelRules,
            Some("data-security/settings/label-rules"),
            Some("data-security/settings/label-rules"),
        ),
        (
            AlwaysAskPage::DataTypes,
            Some("data-security/settings/data-types"),
            Some("data-security/settings/data-types"),
        ),
        (
            AlwaysAskPage::DataSecurityAi,
            Some("data-security/ai"),
            Some("data-security/ai"),
        ),
        (
            AlwaysAskPage::SecurityPlaybook,
            Some("security-events/playbooks/r1"),
            Some("security-events/playbooks"),
        ),
        (
            AlwaysAskPage::Labels,
            Some("settings/labels"),
            Some("settings/labels"),
        ),
        (
            AlwaysAskPage::HostAiAgent,
            Some("host/r1/ai/agent"),
            Some("host"),
        ),
    ] {
        assert_eq!(page.path(record, store).as_deref(), known, "{page:?}");
        assert_eq!(page.path(None, None).as_deref(), unknown, "{page:?}");
    }
}

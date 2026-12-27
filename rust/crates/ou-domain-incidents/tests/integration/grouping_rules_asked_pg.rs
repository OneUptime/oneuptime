//! Which of a project's grouping rules an incident or an alert goes to. A pattern that was emptied
//! asks for nothing, and what the API takes as `matchCriteria` says nothing (#20545); of two rules
//! at one number the older is asked first (#20546). "Who is told" on a monitor names the same rule.

use crate::grouping_rule_episodes_pg::{on_a_deep_stack, seed, service};
use crate::rule_patterns_pg::{a_project, add_record, row};
use crate::who_is_told_pg::{monitor_steps, object_id, state_of};
use chrono::Utc;
use ou_db_pg::metadata::{find_relation, find_table};
use ou_db_pg::PgService;
use ou_domain_incidents::state::{IncidentsDomainState, ManualClock};
use ou_domain_incidents::who_is_told::context::ServerSettings;
use ou_domain_incidents::who_is_told::resolve::{read_chain_monitors, resolve_project};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A kind of record, what the columns about it start with, and its grouping rules.
const KINDS: [(&str, &str, &str); 2] = [
    ("Incident", "incident", "IncidentGroupingRule"),
    ("Alert", "alert", "AlertGroupingRule"),
];

/// Settings of a rule that ask for nothing: a column, `{}` being what those about its records start
/// with, and what it holds.
const SAY_NOTHING: [(&str, &str); 8] = [
    ("monitorNamePattern", ""),
    ("monitorDescriptionPattern", ""),
    ("monitorDescriptionPattern", "  "),
    ("{}TitlePattern", ""),
    ("{}DescriptionPattern", ""),
    ("matchCriteria", r#"{"alertTitlePattern":"payments"}"#),
    // In the shape of `criteria`.
    (
        "matchCriteria",
        r#"{"schemaVersion":1,"filterCondition":"All","filters":[{"field":"monitorNamePattern","operator":"Contains","value":"payments"}]}"#,
    ),
    ("groupByFields", r#"{"monitorId":true}"#),
];

/// A monitor without a description, whose criteria opens an incident and an alert without one.
async fn a_monitor(pool: &PgPool, project: &HashMap<&'static str, Uuid>) -> TestResult<Uuid> {
    let opens = |column: &str, severity: &str| json!({ "id": severity, "title": "Down", "description": "", column: object_id(project[severity]) });
    let steps = monitor_steps(
        project["MonitorStatus"],
        Some(opens("incidentSeverityId", "IncidentSeverity")),
        Some(opens("alertSeverityId", "AlertSeverity")),
    );
    let monitor = json!({ "monitorType": "Website", "monitorSteps": steps,
        "currentMonitorStatusId": project["MonitorStatus"] });
    row(pool, "Monitor", project.get("Project"), monitor).await
}

/// The grouping rules "Who is told" names for the incident and the alert the project's monitor opens.
async fn named(
    pool: &PgPool,
    state: &IncidentsDomainState,
    project: Uuid,
) -> TestResult<Vec<Option<String>>> {
    let monitors = read_chain_monitors(pool, project).await?;
    let server = ServerSettings::default();
    let resolved = resolve_project(pool, state, &server, project, &monitors, None).await?;
    let events = &resolved.chains[0].criteria[0].events;
    Ok(events
        .iter()
        .map(|event| event.grouping_rule.as_ref().map(|rule| rule.id.clone()))
        .collect())
}

/// The rule that opened the episode a new record of the kind is in; none when it is in none.
async fn grouped_by(
    service: &PgService,
    pool: &PgPool,
    project: &HashMap<&'static str, Uuid>,
    (kind, lower): (&str, &str),
    more: Value,
) -> TestResult<Option<String>> {
    let record = add_record(service, project, kind, ("Down", ""), more).await?;
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT episode."{lower}GroupingRuleId"::text FROM "{kind}EpisodeMember" member
           JOIN "{kind}Episode" episode ON episode."_id" = member."{lower}EpisodeId"
           WHERE member."{lower}Id" = $1::uuid"#
    )))
    .bind(record)
    .fetch_optional(pool)
    .await?)
}

#[test]
fn a_setting_that_says_nothing_leaves_no_record_out_pg() -> TestResult {
    on_a_deep_stack(settings_that_say_nothing)
}

async fn settings_that_say_nothing() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    for (column, value) in SAY_NOTHING {
        let project = a_project(&pool).await?;
        let monitor = a_monitor(&pool, &project).await?;
        let mut rules = Vec::new();
        for (_, lower, table) in KINDS {
            let mut rule = json!({ "priority": 1, "isEnabled": true });
            rule[column.replace("{}", lower)] = json!(value);
            let rule = row(&pool, table, project.get("Project"), rule).await?;
            rules.push(Some(rule.to_string()));
        }
        let case = format!("{column} = {value:?}");
        assert_eq!(
            named(&pool, &state, project["Project"]).await?,
            rules,
            "Who is told, {case}"
        );
        for ((kind, lower, _), rule) in KINDS.into_iter().zip(&rules) {
            let of_monitor = match kind {
                "Incident" => json!({ "monitors": [monitor] }),
                _ => json!({ "monitorId": monitor }),
            };
            for more in [json!({}), of_monitor] {
                let case = format!("{kind} of {more}, {case}");
                let by = grouped_by(&service, &pool, &project, (kind, lower), more).await?;
                assert_eq!(&by, rule, "{case}");
            }
        }
    }
    Ok(())
}

#[test]
fn of_two_rules_at_one_number_the_older_groups_pg() -> TestResult {
    on_a_deep_stack(rules_at_one_number)
}

async fn rules_at_one_number() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    let project = a_project(&pool).await?;
    a_monitor(&pool, &project).await?;
    // The older of the two at the first number was written last and has the higher ID. The rule
    // below them is older still.
    let [older, newer, below] = [3, 2, 1].map(Uuid::from_u128);
    for (_, _, table) in KINDS {
        for (id, number, created) in [
            (newer, 1, "2026-03-01T00:00:00Z"),
            (below, 2, "2026-01-01T00:00:00Z"),
            (older, 1, "2026-02-01T00:00:00Z"),
        ] {
            let rule = json!({ "_id": id, "createdAt": created, "priority": number,
                "isEnabled": true });
            row(&pool, table, project.get("Project"), rule).await?;
        }
    }
    let older = Some(older.to_string());
    assert_eq!(
        named(&pool, &state, project["Project"]).await?,
        [older.clone(), older.clone()]
    );
    for (kind, lower, _) in KINDS {
        let by = grouped_by(&service, &pool, &project, (kind, lower), json!({})).await?;
        assert_eq!(by, older, "{kind}");
    }
    Ok(())
}

/// The API reference and the Terraform documentation are made from these.
#[test]
fn the_settings_that_no_rule_goes_by_say_so() -> TestResult {
    for (_, _, table) in KINDS {
        let rules = find_table(table).ok_or("no such table")?;
        for (column, instead) in [
            ("matchCriteria", ["criteria", "monitors"]),
            ("groupByFields", ["groupByMonitor", "groupBySeverity"]),
        ] {
            let column = rules.find_column(column).ok_or("no such column")?;
            assert_says_it_is_not_read(column.description, &instead);
        }
    }

    let rules = find_table("IncidentGroupingRule").ok_or("no such table")?;
    let roles = find_relation(rules, "episodeMemberRoles").ok_or("no such relation")?;
    assert_says_it_is_not_read(roles.description, &["episodeMemberRoleAssignments"]);
    Ok(())
}

fn assert_says_it_is_not_read(description: Option<&str>, instead: &[&str]) {
    let says = description.unwrap_or_default();
    assert!(says.contains("OneUptime does not read it"), "{says}");
    for name in instead {
        assert!(says.contains(name), "{says}");
    }
}

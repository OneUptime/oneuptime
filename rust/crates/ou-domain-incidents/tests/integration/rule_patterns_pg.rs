//! A rule's pattern is read as JavaScript reads it, the `*` wildcard too, as the forms and the docs
//! say (#17436): PostgreSQL has patterns of its own, so a rule for `\bapi\b` or for `*api*` paged
//! nobody, and one for `*security*` kept nothing private. Every kind of rule that asks for a text
//! is asked here through the service every write runs through, and Setup Health beside them.

use crate::grouping_rule_episodes_pg::{create, execute, on_a_deep_stack, seed, service};
use crate::who_is_told_pg::{monitor_steps, object_id, state_of};
use chrono::{Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::PgService;
use ou_domain_incidents::state::ManualClock;
use ou_domain_incidents::who_is_told::context::ServerSettings;
use ou_domain_incidents::who_is_told::model::Event;
use ou_domain_incidents::who_is_told::resolve::{read_chain_monitors, resolve_project};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What a rule asks of a text, a text, and whether the rule is for it. It asks with an operator and
/// a value; with no operator, the value is a pattern in the columns rules had before conditions.
const LINES: [(&str, &str, &str, bool); 10] = [
    ("MatchesPattern", r"\bapi\b", "Checkout API is down", true),
    ("", r"\bapi\b", "checkout api is down", true),
    ("MatchesPattern", "*api*", "checkout api is down", true),
    (
        "MatchesPattern",
        "*security*",
        "Security: a key leaked",
        true,
    ),
    ("DoesNotMatchPattern", "*test*", "test: db timeout", false),
    ("DoesNotMatchPattern", "*test*", "db timeout", true),
    ("MatchesPattern", r"(?<host>db\d+)", "db1 is down", true),
    // The docs' runbook rule.
    (
        "MatchesPattern",
        r"(?:^|\b)(db|database|postgres|mysql|mongo)",
        "Primary database is down",
        true,
    ),
    // `.` stops at the end of a line.
    (
        "MatchesPattern",
        "one.*timeout",
        "step one\nthen a timeout",
        false,
    ),
    ("", "one.*timeout", "step one, then a timeout", true),
];

/// A kind of record, the columns its rules ask for a title and a description in, and its rules.
type Kind = (&'static str, [&'static str; 2], &'static [&'static str]);

const KINDS: [Kind; 5] = [
    (
        "Incident",
        ["incidentTitlePattern", "incidentDescriptionPattern"],
        &[
            "Grouping", "Label", "OnCall", "Owner", "Privacy", "Runbook", "Sla",
        ],
    ),
    (
        "Alert",
        ["alertTitlePattern", "alertDescriptionPattern"],
        &[
            "Grouping", "Incident", "Label", "OnCall", "Owner", "Privacy", "Runbook",
        ],
    ),
    (
        "IncidentEpisode",
        ["episodeTitlePattern", "episodeDescriptionPattern"],
        &["Label", "OnCall", "Owner", "Privacy"],
    ),
    (
        "AlertEpisode",
        ["episodeTitlePattern", "episodeDescriptionPattern"],
        &["Label", "OnCall", "Owner", "Privacy"],
    ),
    (
        "ScheduledMaintenance",
        ["titlePattern", "descriptionPattern"],
        &["Label", "Owner", "Runbook"],
    ),
];

/// A row of `table` as an older server left it, past the hooks of a create.
pub(crate) async fn row(
    pool: &PgPool,
    table: &'static str,
    project: Option<&Uuid>,
    more: Value,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let mut columns = json!({ "_id": id, "version": 1 });
    for (column, value) in [("name", json!(table)), ("slug", json!(id))] {
        if find_table(table).is_some_and(|table| table.find_column(column).is_some()) {
            columns[column] = value;
        }
    }
    if let Some(project) = project {
        columns["projectId"] = json!(project);
    }
    for (column, value) in more.as_object().into_iter().flatten() {
        columns[column] = value.clone();
    }
    let (mut names, mut values) = (Vec::new(), Vec::new());
    for (column, value) in columns.as_object().into_iter().flatten() {
        names.push(format!(r#""{column}""#));
        let text = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_string);
        values.push(format!("'{}'", text.replace('\'', "''")));
    }
    let (names, values) = (names.join(", "), values.join(", "));
    execute(
        pool,
        &format!(r#"INSERT INTO "{table}" ({names}) VALUES ({values})"#),
    )
    .await?;
    Ok(id)
}

/// A project, and what its records start with and its rules give them, by the names of the tables.
pub(crate) async fn a_project(pool: &PgPool) -> TestResult<HashMap<&'static str, Uuid>> {
    let mut rows = HashMap::new();
    let first = json!({ "color": "#ff0000", "order": 1 });
    let starts = json!({ "color": "#ff0000", "order": 1, "isCreatedState": true });
    for (table, columns) in [
        ("Project", json!({})),
        ("Label", json!({ "color": "#ff0000" })),
        ("Team", json!({})),
        ("OnCallDutyPolicy", json!({})),
        (
            "Runbook",
            json!({ "isEnabled": true, "steps": [{ "id": "look", "type": "Manual", "order": 0 }] }),
        ),
        ("IncidentState", starts.clone()),
        ("AlertState", starts),
        (
            "ScheduledMaintenanceState",
            json!({ "color": "#ff0000", "order": 1, "isScheduledState": true }),
        ),
        ("IncidentSeverity", first.clone()),
        ("AlertSeverity", first),
        (
            "MonitorStatus",
            json!({ "color": "#ff0000", "priority": 1 }),
        ),
    ] {
        let id = row(pool, table, rows.get("Project"), columns).await?;
        rows.insert(table, id);
    }
    Ok(rows)
}

/// Every rule of these kinds of records of a project, asking the same of the title and the
/// description. The episodes they open have `text` for both.
async fn add_rules(
    service: &PgService,
    project: &HashMap<&'static str, Uuid>,
    kinds: &[Kind],
    (operator, value): (&str, &str),
    text: &str,
) -> TestResult {
    for (kind, columns, rules) in kinds {
        for rule in *rules {
            // One table holds the runbook rules of every kind.
            let (table, columns) = match *rule {
                "Runbook" => (
                    "RunbookRule".to_string(),
                    ["titlePattern", "descriptionPattern"],
                ),
                rule => (format!("{kind}{rule}Rule"), *columns),
            };
            let does = match *rule {
                "Grouping" => json!({ "priority": 1, "episodeTitleTemplate": text,
                    "episodeDescriptionTemplate": text }),
                "Incident" => {
                    json!({ "order": 1, "incidentSeverityId": project["IncidentSeverity"] })
                }
                "Label" => json!({ "labelsToAdd": [project["Label"]] }),
                "OnCall" => json!({ "onCallDutyPolicies": [project["OnCallDutyPolicy"]] }),
                "Owner" => json!({ "ownerTeams": [project["Team"]] }),
                "Runbook" => json!({ "triggerEntityType": kind, "runbooks": [project["Runbook"]] }),
                "Sla" => json!({ "order": 1, "responseTimeInMinutes": 15 }),
                _ => json!({}),
            };
            let mut data =
                json!({ "projectId": project["Project"], "name": rule, "isEnabled": true });
            for (column, value) in does.as_object().into_iter().flatten() {
                data[column] = value.clone();
            }
            if operator.is_empty() {
                for column in columns {
                    data[column] = json!(value);
                }
            } else {
                let filters = columns
                    .map(|field| json!({ "field": field, "operator": operator, "value": value }));
                data["criteria"] =
                    json!({ "schemaVersion": 1, "filterCondition": "All", "filters": filters });
            }
            create(service, &table, data).await?;
        }
    }
    Ok(())
}

async fn add_record(
    service: &PgService,
    project: &HashMap<&'static str, Uuid>,
    kind: &str,
    (title, description): (&str, &str),
) -> TestResult<String> {
    let mut data =
        json!({ "projectId": project["Project"], "title": title, "description": description });
    match kind {
        "Incident" | "IncidentEpisode" => {
            data["incidentSeverityId"] = json!(project["IncidentSeverity"]);
        }
        "Alert" | "AlertEpisode" => data["alertSeverityId"] = json!(project["AlertSeverity"]),
        _ => {
            data["startsAt"] = json!(Utc::now() + Duration::days(1));
            data["endsAt"] = json!(Utc::now() + Duration::days(2));
        }
    }
    create(service, kind, data).await
}

/// Which of `rules` did what they do with a record of `kind`.
async fn did(
    pool: &PgPool,
    (kind, rules): (&str, &[&'static str]),
    record: &str,
) -> TestResult<Vec<&'static str>> {
    let column = format!("{}{}Id", kind[..1].to_lowercase(), &kind[1..]);
    let mut did = Vec::new();
    for rule in rules {
        let (table, of_record) = match *rule {
            "Grouping" => (format!("{kind}EpisodeMember"), column.clone()),
            "Incident" => ("IncidentAlert".to_string(), column.clone()),
            "Label" => (format!("{kind}Label"), column.clone()),
            "OnCall" => (
                "OnCallDutyPolicyExecutionLog".to_string(),
                format!("triggeredBy{kind}Id"),
            ),
            "Owner" => (format!("{kind}OwnerTeam"), column.clone()),
            "Privacy" => (kind.to_string(), "_id".to_string()),
            "Runbook" => ("RunbookExecution".to_string(), column.clone()),
            _ => ("IncidentSla".to_string(), column.clone()),
        };
        let is_private = if *rule == "Privacy" {
            r#" AND "isPrivate""#
        } else {
            ""
        };
        let is_there: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT EXISTS (SELECT 1 FROM "{table}" WHERE "{of_record}" = $1::uuid{is_private})"#
        )))
        .bind(record)
        .fetch_one(pool)
        .await?;
        if is_there {
            did.push(*rule);
        }
    }
    Ok(did)
}

/// Which rules Setup Health says will do what they do with what a monitor's criteria opens.
fn said(event: &Event) -> Vec<&'static str> {
    [
        ("Grouping", event.grouping_rule.is_some()),
        ("Incident", event.declares.is_some()),
        ("OnCall", !event.policies.is_empty()),
        ("Owner", !event.owner_ids.team_ids.is_empty()),
        ("Privacy", event.is_private),
    ]
    .into_iter()
    .filter_map(|(rule, does)| does.then_some(rule))
    .collect()
}

#[test]
fn every_rule_reads_a_pattern_as_javascript_and_setup_health_says_so_pg() -> TestResult {
    on_a_deep_stack(every_rule_reads_a_pattern_as_javascript)
}

async fn every_rule_reads_a_pattern_as_javascript() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    for line in LINES {
        let (operator, value, text, is_for_it) = line;
        let project = a_project(&pool).await?;
        add_rules(&service, &project, &KINDS, (operator, value), text).await?;

        // What Setup Health says of a monitor whose criteria opens both.
        let opens = |column: &str, severity: &str| json!({ "id": severity, "title": text, "description": text, column: object_id(project[severity]) });
        let steps = monitor_steps(
            project["MonitorStatus"],
            Some(opens("incidentSeverityId", "IncidentSeverity")),
            Some(opens("alertSeverityId", "AlertSeverity")),
        );
        let monitor = json!({ "monitorType": "Website", "monitorSteps": steps,
            "currentMonitorStatusId": project["MonitorStatus"] });
        row(&pool, "Monitor", project.get("Project"), monitor).await?;
        let monitors = read_chain_monitors(&pool, project["Project"]).await?;
        let server = ServerSettings::default();
        let resolved =
            resolve_project(&pool, &state, &server, project["Project"], &monitors, None).await?;
        let events = &resolved.chains[0].criteria[0].events;
        assert_eq!(events.len(), 2, "{line:?}");

        // What the rules do.
        for (at, (kind, _, rules)) in KINDS.into_iter().enumerate() {
            let record = add_record(&service, &project, kind, (text, text)).await?;
            let mut did = did(&pool, (kind, rules), &record).await?;
            let expected = if is_for_it { rules } else { &[] };
            assert_eq!(did, expected, "{kind} {line:?}");
            if let Some(event) = events.get(at) {
                did.retain(|rule| !["Label", "Runbook", "Sla"].contains(rule));
                assert_eq!(said(event), did, "{kind} {line:?}");
                assert_eq!(
                    !event.episode_policies().is_empty(),
                    is_for_it,
                    "{kind} {line:?}"
                );
            }
        }
    }
    Ok(())
}

/// A pattern that is stopped, as one built to take longer than a pattern may, leaves a record
/// private and does nothing else: nobody is shown what its author meant to hide.
#[test]
fn a_pattern_that_is_stopped_hides_the_record_and_does_nothing_else_pg() -> TestResult {
    on_a_deep_stack(a_stopped_pattern)
}

async fn a_stopped_pattern() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let project = a_project(&pool).await?;
    let slow = ("MatchesPattern", "b(?=a)(?:a?){900}");
    let incidents = &KINDS[..1];
    add_rules(&service, &project, incidents, slow, "Checkout").await?;
    let (kind, _, rules) = incidents[0];
    let long = format!("b{}", "a".repeat(6_000));
    let hidden = add_record(&service, &project, kind, ("ba", &long)).await?;
    assert_eq!(did(&pool, (kind, rules), &hidden).await?, ["Privacy"]);
    // One it is read on to the end.
    let read = add_record(&service, &project, kind, ("ba", "ba")).await?;
    assert_eq!(did(&pool, (kind, rules), &read).await?, rules);
    Ok(())
}

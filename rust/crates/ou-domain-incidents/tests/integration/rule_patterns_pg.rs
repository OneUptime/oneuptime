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
const LINES: [(&str, &str, &str, bool); 14] = [
    ("MatchesPattern", r"\bapi\b", "Checkout API is down", true),
    ("", r"\bapi\b", "checkout api is down", true),
    ("MatchesPattern", "*api*", "checkout api is down", true),
    ("MatchesPattern", "api-*-prod", "api-7-prod", true),
    ("", "api-*-prod", "api-eu-prod", true),
    ("DoesNotMatchPattern", "api-*-prod", "api-7-prod", false),
    ("DoesNotMatchPattern", "api-*-prod", "api-7-staging", true),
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

/// A rule of a project for a kind of record, which `asks` what its columns or its conditions say.
/// The episode it opens has `text` for a title and a description.
async fn add_rule(
    service: &PgService,
    project: &HashMap<&'static str, Uuid>,
    (kind, rule): (&str, &str),
    asks: Value,
    text: &str,
) -> TestResult {
    // One table holds the runbook rules of every kind.
    let table = match rule {
        "Runbook" => "RunbookRule".to_string(),
        rule => format!("{kind}{rule}Rule"),
    };
    let does = match rule {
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
    let mut data = json!({ "projectId": project["Project"], "name": rule, "isEnabled": true });
    for more in [does, asks] {
        for (column, value) in more.as_object().into_iter().flatten() {
            data[column] = value.clone();
        }
    }
    create(service, &table, data).await?;
    Ok(())
}

/// The conditions of a rule that must all hold, each a field, an operator and a value.
fn all_of(conditions: &[(&str, &str, Value)]) -> Value {
    let filters: Vec<Value> = conditions
        .iter()
        .map(|(field, operator, value)| {
            json!({ "field": field, "operator": operator, "value": value })
        })
        .collect();
    json!({ "criteria": { "schemaVersion": 1, "filterCondition": "All", "filters": filters } })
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
            let columns = match *rule {
                "Runbook" => ["titlePattern", "descriptionPattern"],
                _ => *columns,
            };
            let asks = if operator.is_empty() {
                json!({ columns[0]: value, columns[1]: value })
            } else {
                all_of(&columns.map(|column| (column, operator, json!(value))))
            };
            add_rule(service, project, (kind, rule), asks, text).await?;
        }
    }
    Ok(())
}

pub(crate) async fn add_record(
    service: &PgService,
    project: &HashMap<&'static str, Uuid>,
    kind: &str,
    (title, description): (&str, &str),
    more: Value,
) -> TestResult<String> {
    let mut data =
        json!({ "projectId": project["Project"], "title": title, "description": description });
    for (column, value) in more.as_object().into_iter().flatten() {
        data[column] = value.clone();
    }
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
            let record = add_record(&service, &project, kind, (text, text), json!({})).await?;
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
/// private and does nothing else: nobody is shown what its author meant to hide. The record's feed
/// says why.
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
    let hidden = add_record(&service, &project, kind, ("ba", &long), json!({})).await?;
    assert_eq!(did(&pool, (kind, rules), &hidden).await?, ["Privacy"]);
    let told: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1::uuid AND "incidentFeedEventType" = 'PrivacyRuleExecuted'"#,
    )
    .bind(&hidden)
    .fetch_one(&pool)
    .await?;
    let why = "🔒 **Incident Privacy Rule not checked in full:** **Privacy**. Its patterns needed";
    assert!(told.starts_with(why), "{told}");
    // One it is read on to the end.
    let read = add_record(&service, &project, kind, ("ba", "ba"), json!({})).await?;
    assert_eq!(did(&pool, (kind, rules), &read).await?, rules);
    Ok(())
}

/// A rule for an API in production is for a record of one monitor that is both, not for one of an
/// API and of something else in production (#17648), and so is one that names the monitor (#20723):
/// each kind of rule that reads a record's monitors is asked here in both forms, and none did
/// anything for the wrong one.
#[test]
fn what_a_rule_asks_of_a_monitor_is_asked_of_one_monitor_pg() -> TestResult {
    on_a_deep_stack(rules_about_one_monitor)
}

async fn rules_about_one_monitor() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    for form in ["says what it is", "names it", "names it by its settings"] {
        let project = a_project(&pool).await?;
        let of_project = project.get("Project");
        let color = json!({ "color": "#00ff00" });
        let production = row(&pool, "Label", of_project, color.clone()).await?;
        let payments = row(&pool, "Label", of_project, color).await?;
        let mut monitors = Vec::new();
        for (name, labels) in [
            ("api-staging", vec![payments]),
            ("web", vec![production]),
            ("api", vec![production, payments]),
        ] {
            let monitor = json!({ "name": name, "monitorType": "Website",
                "currentMonitorStatusId": project["MonitorStatus"] });
            let monitor = row(&pool, "Monitor", of_project, monitor).await?;
            for label in labels {
                execute(
                    &pool,
                    &format!(
                        r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ('{monitor}', '{label}')"#
                    ),
                )
                .await?;
            }
            monitors.push(monitor);
        }
        let named = json!([monitors[0], monitors[2]]);

        for (kind, _, rules) in [KINDS[0], KINDS[4]] {
            for rule in rules {
                let in_production = ("monitorLabels", "HasAnyOf", json!([production]));
                let asks = match (form, *rule) {
                    ("names it", _) => {
                        all_of(&[("monitors", "HasAnyOf", named.clone()), in_production])
                    }
                    ("names it by its settings", _) => {
                        json!({ "monitors": named, "monitorLabels": [production] })
                    }
                    // An SLA rule asks nothing of a monitor but its labels.
                    (_, "Sla") => {
                        all_of(&[("monitorLabels", "HasAllOf", json!([production, payments]))])
                    }
                    _ => all_of(&[
                        ("monitorNamePattern", "Contains", json!("api")),
                        in_production,
                    ]),
                };
                add_rule(&service, &project, (kind, rule), asks, "Checkout").await?;
            }
            for (of, applies) in [(&monitors[..2], false), (&monitors[1..], true)] {
                let more = json!({ "monitors": of });
                let record = add_record(&service, &project, kind, ("Down", "Down"), more).await?;
                let expected = if applies { rules } else { &[] };
                assert_eq!(
                    did(&pool, (kind, rules), &record).await?,
                    expected,
                    "{kind}, a rule that {form}"
                );
            }
        }
    }
    Ok(())
}

/// A label, an owner or a privacy rule for one type of monitor is for what the monitors of that
/// type open and nothing else, by a condition and by its setting, and Setup Health says the same:
/// here an on-call rule is for the records the label rule labels, since a label is what a rule
/// after it, and a state, can be for. A rule that names no type is for them all.
#[test]
fn a_rule_is_for_one_type_of_monitor_pg() -> TestResult {
    on_a_deep_stack(rules_about_the_type_of_a_monitor)
}

async fn rules_about_the_type_of_a_monitor() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    let does = ["Label", "OnCall", "Owner", "Privacy"];
    for (asks, is_for_all) in [
        (
            all_of(&[("monitorType", "Equals", json!("SSL Certificate"))]),
            false,
        ),
        (
            all_of(&[("monitorType", "NotEquals", json!("Website"))]),
            false,
        ),
        (json!({ "monitorType": "SSL Certificate" }), false),
        (json!({}), true),
    ] {
        let project = a_project(&pool).await?;
        let certificates = json!([project["Label"]]);
        for (kind, labels) in [("Incident", "incidentLabels"), ("Alert", "alertLabels")] {
            for rule in ["Label", "Owner", "Privacy"] {
                add_rule(&service, &project, (kind, rule), asks.clone(), "").await?;
            }
            let labelled = all_of(&[(labels, "HasAnyOf", certificates.clone())]);
            add_rule(&service, &project, (kind, "OnCall"), labelled, "").await?;
        }
        let opens = |column: &str, severity: &str| json!({ "id": severity, "title": "Expires", "description": "Expires", column: object_id(project[severity]) });
        for monitor_type in ["SSL Certificate", "Website"] {
            let steps = monitor_steps(
                project["MonitorStatus"],
                Some(opens("incidentSeverityId", "IncidentSeverity")),
                Some(opens("alertSeverityId", "AlertSeverity")),
            );
            let monitor = json!({ "monitorType": monitor_type, "monitorSteps": steps,
                "currentMonitorStatusId": project["MonitorStatus"] });
            row(&pool, "Monitor", project.get("Project"), monitor).await?;
        }

        let monitors = read_chain_monitors(&pool, project["Project"]).await?;
        assert_eq!(monitors.len(), 2);
        let server = ServerSettings::default();
        let resolved =
            resolve_project(&pool, &state, &server, project["Project"], &monitors, None).await?;
        for (monitor, chain) in monitors.iter().zip(&resolved.chains) {
            let applies = is_for_all || monitor.monitor_type == "SSL Certificate";
            let events = &chain.criteria[0].events;
            assert_eq!(events.len(), 2);
            for event in events {
                // It says nothing of the labels of a record.
                let expected = if applies { &does[1..] } else { &[] };
                assert_eq!(said(event), expected, "{asks} {}", monitor.monitor_type);
            }
            for (kind, about) in [
                ("Incident", json!({ "monitors": [monitor.id] })),
                ("Alert", json!({ "monitorId": monitor.id })),
            ] {
                let texts = ("Expires", "Expires");
                let record = add_record(&service, &project, kind, texts, about).await?;
                let expected = if applies { does.as_slice() } else { &[] };
                assert_eq!(
                    did(&pool, (kind, &does), &record).await?,
                    expected,
                    "{kind} {asks} {}",
                    monitor.monitor_type
                );
            }
        }
    }
    Ok(())
}

/// A rule for maintenance events that asks for the event's labels reads them (#17656).
#[test]
fn a_maintenance_rule_reads_the_labels_of_the_event_pg() -> TestResult {
    on_a_deep_stack(rules_about_the_labels_of_an_event)
}

async fn rules_about_the_labels_of_an_event() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    for (operator, applies_with_it) in [("HasAnyOf", true), ("HasNoneOf", false)] {
        let project = a_project(&pool).await?;
        let color = json!({ "color": "#00ff00" });
        let asked = row(&pool, "Label", project.get("Project"), color).await?;
        let kind = "ScheduledMaintenance";
        for rule in ["Label", "Owner"] {
            let asks = all_of(&[("scheduledMaintenanceLabels", operator, json!([asked]))]);
            add_rule(&service, &project, (kind, rule), asks, "").await?;
        }
        for (labels, applies) in [(vec![asked], applies_with_it), (vec![], !applies_with_it)] {
            let more = json!({ "labels": labels });
            let event = add_record(&service, &project, kind, ("Upgrade", "Upgrade"), more).await?;
            let (is_labelled, is_owned): (bool, bool) = sqlx::query_as(
                r#"SELECT EXISTS (SELECT 1 FROM "ScheduledMaintenanceLabel"
                                  WHERE "scheduledMaintenanceId" = $1::uuid AND "labelId" = $2),
                          EXISTS (SELECT 1 FROM "ScheduledMaintenanceOwnerTeam"
                                  WHERE "scheduledMaintenanceId" = $1::uuid AND "teamId" = $3)"#,
            )
            .bind(&event)
            .bind(project["Label"])
            .bind(project["Team"])
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                (is_labelled, is_owned),
                (applies, applies),
                "{operator} {labels:?}"
            );
        }
    }
    Ok(())
}

/// The owner rules run before the label rules, as the guides say: a label that a rule adds makes no
/// owner rule match, and one the record was created with does.
#[test]
fn a_label_that_a_rule_adds_makes_nobody_an_owner_pg() -> TestResult {
    on_a_deep_stack(owner_rules_before_label_rules)
}

async fn owner_rules_before_label_rules() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let project = a_project(&pool).await?;
    let label = json!([project["Label"]]);
    for (kind, field) in [
        ("Incident", "incidentLabels"),
        ("Alert", "alertLabels"),
        ("IncidentEpisode", "episodeLabels"),
        ("AlertEpisode", "episodeLabels"),
        ("ScheduledMaintenance", "scheduledMaintenanceLabels"),
    ] {
        add_rule(&service, &project, (kind, "Label"), json!({}), "").await?;
        let asks = all_of(&[(field, "HasAnyOf", label.clone())]);
        add_rule(&service, &project, (kind, "Owner"), asks, "").await?;
        for (labels, expected) in [
            (json!([]), ["Label"].as_slice()),
            (label.clone(), &["Label", "Owner"]),
        ] {
            let more = json!({ "labels": labels });
            let record = add_record(&service, &project, kind, ("Down", "Down"), more).await?;
            let did = did(&pool, (kind, &["Label", "Owner"]), &record).await?;
            assert_eq!(did, expected, "{kind}");
        }
    }
    Ok(())
}

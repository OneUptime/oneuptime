//! What an incident and an alert say when OneUptime resolved them because their monitor is not
//! checked any more, or lost the criteria that opened them, on PostgreSQL with the hooks the
//! server has (Node's `MonitorTurnedOff` and `MonitorCriteriaReplaced`).

use crate::gone_connections::{connections, monitor, Retail, READ_AGE};
use crate::support::{keyless, TestResult};
use ou_db_pg::{InteractionProps, UpdateBy, UserType};
use ou_domain_core::monitors_parity::{
    resolve_monitor_records_with_causes, AutoResolveTemplateIds,
};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::PgConnection;
use std::collections::HashMap;
use uuid::Uuid;

/// A name that would be bold text and a link where it is placed as it is, and how it is shown.
const NAME: &str = "**x** [y](https://example.com)";
const SHOWN: &str = r"**\*\*x\*\* \[y\](https://example.com)**";

/// Steps with one criteria, which opened the alert and the incident `itself` and now has
/// neither, or with none.
fn steps(is_criteria_kept: bool) -> Value {
    let kept = json!({ "_type": "MonitorCriteriaInstance", "value": {
        "id": "itself", "filterCondition": "All", "filters": [], "alerts": [], "incidents": [],
    } });
    let criteria: Vec<Value> = is_criteria_kept.then_some(kept).into_iter().collect();
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": {
            "id": "step",
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": criteria,
            } },
        } },
    ] } })
}

/// Turning a monitor's monitoring off, archiving it, and taking the criteria off it or the alert
/// and the incident out of its criteria each resolve what the monitor had open and would have
/// resolved itself. The timeline and the feed of the alert and of the incident say what was
/// done, by whom where a person did it, and that nothing checked whether the problem is over.
#[tokio::test]
async fn what_a_monitor_left_open_says_who_did_it_and_that_nobody_checked() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;
    let mut conn = keyless(&db).await?;
    let olive = format!(
        "[Olive](http://localhost/dashboard/{}/users/{})",
        retail.project, retail.olive
    );
    let api_key = || InteractionProps {
        user_id: None,
        user_type: UserType::Api,
        ..retail.olive()
    };
    let one_uptime = || InteractionProps {
        tenant_id: Some(retail.project.to_string()),
        ..InteractionProps::root()
    };
    let unchecked = "nothing checks the monitor while";
    let no_criteria = "nothing can resolve it now that";
    let opens_again = "while the problem is still there, a new {noun} is opened.";
    let checks_again = "If the problem is still there and the monitor's criteria still check for it, they open a new {noun}.";
    let cases = [
        (
            json!({ "disableActiveMonitoring": true }),
            format!("{olive} turned off monitoring for the monitor {SHOWN}."),
            format!("Monitoring was turned off for the monitor {SHOWN}."),
            format!("{unchecked} its monitoring is off"),
            format!("If monitoring is turned back on {opens_again}"),
        ),
        (
            json!({ "isArchived": true }),
            format!("{olive} archived the monitor {SHOWN}."),
            format!("The monitor {SHOWN} was archived."),
            format!("{unchecked} it is archived"),
            format!("If the monitor is unarchived {opens_again}"),
        ),
        (
            json!({ "monitorSteps": steps(false) }),
            format!("{olive} changed the criteria of the monitor {SHOWN} and removed the ones that opened this {{noun}}."),
            format!("The criteria of the monitor {SHOWN} were changed, and the ones that opened this {{noun}} were removed."),
            format!("{no_criteria} those criteria are gone"),
            checks_again.to_string(),
        ),
        (
            json!({ "monitorSteps": steps(true) }),
            format!("{olive} changed the criteria of the monitor {SHOWN} and took this {{noun}} out of the criteria that opened it."),
            format!("The criteria of the monitor {SHOWN} were changed, and this {{noun}} was taken out of the criteria that opened it."),
            format!("{no_criteria} its criteria no longer has it"),
            checks_again.to_string(),
        ),
    ];
    for (change, by_olive, by_nobody, why, next) in &cases {
        for (who, what) in [
            (retail.olive(), by_olive),
            (api_key(), by_nobody),
            (one_uptime(), by_nobody),
        ] {
            let watching = monitor(&mut conn, retail.project, READ_AGE, &[retail.kiosks]).await?;
            sqlx::query(
                r#"UPDATE "Monitor" SET "name" = $2, "monitorType" = 'Manual' WHERE "_id" = $1"#,
            )
            .bind(watching.monitor)
            .bind(NAME)
            .execute(&mut conn)
            .await?;
            let change = change.as_object().cloned().ok_or("a change")?;
            let update = UpdateBy::by_id(watching.monitor, change, who);
            retail
                .service
                .update_by(connections("Monitor")?, update)
                .await?;

            for (table, record) in [("Alert", watching.alert), ("Incident", watching.incident)] {
                let noun = table.to_lowercase();
                let says = format!("{what} This {noun} was set to resolve on its own once the monitor recovered, and {why}, so it was resolved now. {next}")
                    .replace("{noun}", &noun);
                assert_eq!(
                    retail.resolved(table, record).await?,
                    std::slice::from_ref(&says)
                );
                let feed: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "moreInformationInMarkdown" FROM "{table}Feed"
                       WHERE "{noun}Id" = $1 AND "moreInformationInMarkdown" IS NOT NULL"#
                )))
                .bind(record)
                .fetch_all(&mut conn)
                .await?;
                assert_eq!(feed, [format!("**Cause:**\n\n{says}")]);
            }
            assert!(retail
                .resolved("Alert", watching.kept_alert)
                .await?
                .is_empty());
        }
    }
    Ok(())
}

/// Makes `how_many` more incidents like `incident` for `monitor`, of a criteria and one of its
/// templates.
async fn more_incidents(
    conn: &mut PgConnection,
    (incident, monitor): (Uuid, Uuid),
    criteria: Option<&str>,
    template: Option<&str>,
    how_many: i32,
) -> TestResult {
    sqlx::query(
        r#"WITH "made" AS (
             INSERT INTO "Incident" ("projectId", "title", "slug", "createdCriteriaId",
               "createdIncidentTemplateId", "currentIncidentStateId", "incidentSeverityId",
               "version")
             SELECT "projectId", "title", gen_random_uuid(), $3, $4, "currentIncidentStateId",
               "incidentSeverityId", 1
             FROM "Incident", generate_series(1, $5) WHERE "_id" = $1
             RETURNING "_id")
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") SELECT "_id", $2 FROM "made""#,
    )
    .bind(incident)
    .bind(monitor)
    .bind(criteria)
    .bind(template)
    .bind(how_many)
    .execute(conn)
    .await?;
    Ok(())
}

/// The same of an alert, which names no template.
async fn more_alerts(
    conn: &mut PgConnection,
    alert: Uuid,
    criteria: Option<&str>,
    how_many: i32,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Alert" ("projectId", "title", "monitorId", "createdCriteriaId",
             "currentAlertStateId", "alertSeverityId", "version")
           SELECT "projectId", "title", "monitorId", $2, "currentAlertStateId", "alertSeverityId", 1
           FROM "Alert", generate_series(1, $3) WHERE "_id" = $1"#,
    )
    .bind(alert)
    .bind(criteria)
    .bind(how_many)
    .execute(conn)
    .await?;
    Ok(())
}

/// A monitor that is turned off leaves nothing open that it would have resolved itself, however
/// much of it there is and however much of what waits for a person, which still does.
#[tokio::test]
async fn a_monitor_turned_off_resolves_all_that_it_would_have_resolved() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;
    let mut conn = keyless(&db).await?;
    let conn = &mut conn;
    let of = monitor(conn, retail.project, READ_AGE, &[retail.kiosks]).await?;
    for (criteria, how_many) in [("person", 1_050), ("itself", 120)] {
        let template = format!("{criteria}-incident");
        let (criteria, template) = (Some(criteria), Some(template.as_str()));
        more_incidents(
            conn,
            (of.incident, of.monitor),
            criteria,
            template,
            how_many,
        )
        .await?;
        more_alerts(conn, of.alert, criteria, how_many).await?;
    }

    let off = Map::from_iter([("disableActiveMonitoring".to_string(), json!(true))]);
    retail
        .service
        .update_by(
            connections("Monitor")?,
            UpdateBy::by_id(of.monitor, off, retail.olive()),
        )
        .await?;

    let left: Vec<(String, String, bool, i64)> = sqlx::query_as(
        r#"SELECT 'Alert', a."createdCriteriaId"::text, s."isResolvedState", count(*)
           FROM "Alert" a JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
           WHERE a."monitorId" = $1 GROUP BY 2, 3
           UNION ALL
           SELECT 'Incident', i."createdCriteriaId"::text, s."isResolvedState", count(*)
           FROM "Incident" i JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
           JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
           WHERE im."monitorId" = $1 GROUP BY 2, 3
           ORDER BY 1, 2, 3"#,
    )
    .bind(of.monitor)
    .fetch_all(conn)
    .await?;
    let left: Vec<(&str, &str, bool, i64)> = left
        .iter()
        .map(|(kind, criteria, is_resolved, count)| {
            (kind.as_str(), criteria.as_str(), *is_resolved, *count)
        })
        .collect();
    assert_eq!(
        left,
        [
            ("Alert", "itself", true, 121),
            ("Alert", "person", false, 1_051),
            ("Incident", "itself", true, 121),
            ("Incident", "person", false, 1_050),
        ]
    );
    Ok(())
}

/// Which records are resolved is asked in the query, and is what the criteria and templates say
/// of each: an incident goes by its template, and one that names none by its criteria.
#[tokio::test]
async fn the_records_that_are_resolved_are_the_ones_the_templates_are_for() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool.clone()).await?;
    let mut conn = keyless(&db).await?;
    let conn = &mut conn;
    let named = |entries: &[(&str, &[&str])]| -> HashMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(criteria, ids)| {
                let ids = ids.iter().map(ToString::to_string).collect();
                (criteria.to_string(), ids)
            })
            .collect()
    };
    let criteria = [Some("one"), Some("two"), Some("none"), Some("other"), None];
    let templates_named = [Some("a"), Some("B"), Some("c"), Some(""), None];
    for incidents_naming_no_template in [None, Some(named(&[("two", &["b"]), ("none", &[])]))] {
        let templates = AutoResolveTemplateIds {
            incidents: named(&[("one", &["A", ""]), ("two", &["b", "c"]), ("none", &[])]),
            alerts: named(&[("one", &["a"]), ("two", &[""]), ("none", &[])]),
            incidents_naming_no_template,
        };
        let of = monitor(conn, retail.project, READ_AGE, &[retail.kiosks]).await?;
        for criteria in criteria {
            more_alerts(conn, of.alert, criteria, 1).await?;
            for template in templates_named {
                more_incidents(conn, (of.incident, of.monitor), criteria, template, 1).await?;
            }
        }

        let resolved = resolve_monitor_records_with_causes(
            &pool,
            &retail.service,
            retail.project,
            of.monitor,
            &templates,
            "why",
            "why",
        )
        .await;

        let alerts: Vec<(Option<String>, bool)> = sqlx::query_as(
            r#"SELECT a."createdCriteriaId"::text, s."isResolvedState" FROM "Alert" a
               JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" WHERE a."monitorId" = $1"#,
        )
        .bind(of.monitor)
        .fetch_all(&mut *conn)
        .await?;
        assert_eq!(alerts.len(), 7);
        for (criteria, is_resolved) in &alerts {
            let expected = templates.matches_alert(criteria.as_deref());
            assert_eq!(*is_resolved, expected, "an alert of {criteria:?}");
        }
        let incidents: Vec<(Option<String>, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT i."createdCriteriaId"::text, i."createdIncidentTemplateId"::text,
                 s."isResolvedState"
               FROM "Incident" i JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               JOIN "IncidentMonitor" im ON im."incidentId" = i."_id" WHERE im."monitorId" = $1"#,
        )
        .bind(of.monitor)
        .fetch_all(&mut *conn)
        .await?;
        assert_eq!(incidents.len(), 26);
        for (criteria, template, is_resolved) in &incidents {
            let expected = templates.matches_incident(criteria.as_deref(), template.as_deref());
            assert_eq!(*is_resolved, expected, "one of {criteria:?}, {template:?}");
        }
        let count = |resolved: usize| u64::try_from(resolved);
        assert_eq!(
            (resolved.alerts, resolved.incidents),
            (
                count(
                    alerts
                        .iter()
                        .filter(|(_, is_resolved)| *is_resolved)
                        .count()
                )?,
                count(
                    incidents
                        .iter()
                        .filter(|(_, _, is_resolved)| *is_resolved)
                        .count()
                )?,
            )
        );
        assert!(resolved.alerts > 0 && resolved.incidents > 0);
    }
    Ok(())
}

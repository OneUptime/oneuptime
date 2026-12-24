//! What an incident and an alert say when OneUptime resolved them because their monitor is not
//! checked any more, or lost the criteria that opened them, on PostgreSQL with the hooks the
//! server has (Node's `MonitorTurnedOff` and `MonitorCriteriaReplaced`).

use crate::gone_connections::{connections, monitor, Retail, Watching, READ_AGE};
use crate::support::{keyless, AnyError, TestResult};
use ou_db_pg::testing::Outage;
use ou_db_pg::{InteractionProps, StepsLeft, UpdateBy, UserType};
use ou_domain_core::monitors_parity::{AutoResolveTemplateIds, OpenRecords, RESOLVE_LEFT_OPEN_JOB};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::PgConnection;
use std::collections::HashMap;
use uuid::Uuid;

/// Where it is written that an alert or an incident is resolved.
const TIMELINES: [&str; 2] = ["AlertStateTimeline", "IncidentStateTimeline"];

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

/// A change after which a monitor can no longer resolve what it opened itself, and what the
/// alerts and incidents say that are resolved then.
struct Change {
    writes: Map<String, Value>,
    by_olive: String,
    by_nobody: String,
    why: String,
    next: String,
}

impl Change {
    /// Its monitoring is turned off, it is archived, its criteria go, or the alert and the
    /// incident go out of its criteria.
    fn all(retail: &Retail) -> [Self; 4] {
        let olive = format!(
            "[Olive](http://localhost/dashboard/{}/users/{})",
            retail.project, retail.olive
        );
        let unchecked = "nothing checks the monitor while";
        let no_criteria = "nothing can resolve it now that";
        let opens_again = "while the problem is still there, a new {noun} is opened.";
        let checks_again = "If the problem is still there and the monitor's criteria still check for it, they open a new {noun}.";
        let writes = |column: &str, value: Value| Map::from_iter([(column.to_string(), value)]);
        [
            Self {
                writes: writes("disableActiveMonitoring", json!(true)),
                by_olive: format!("{olive} turned off monitoring for the monitor {SHOWN}."),
                by_nobody: format!("Monitoring was turned off for the monitor {SHOWN}."),
                why: format!("{unchecked} its monitoring is off"),
                next: format!("If monitoring is turned back on {opens_again}"),
            },
            Self {
                writes: writes("isArchived", json!(true)),
                by_olive: format!("{olive} archived the monitor {SHOWN}."),
                by_nobody: format!("The monitor {SHOWN} was archived."),
                why: format!("{unchecked} it is archived"),
                next: format!("If the monitor is unarchived {opens_again}"),
            },
            Self {
                writes: writes("monitorSteps", steps(false)),
                by_olive: format!("{olive} changed the criteria of the monitor {SHOWN} and removed the ones that opened this {{noun}}."),
                by_nobody: format!("The criteria of the monitor {SHOWN} were changed, and the ones that opened this {{noun}} were removed."),
                why: format!("{no_criteria} those criteria are gone"),
                next: checks_again.to_string(),
            },
            Self {
                writes: writes("monitorSteps", steps(true)),
                by_olive: format!("{olive} changed the criteria of the monitor {SHOWN} and took this {{noun}} out of the criteria that opened it."),
                by_nobody: format!("The criteria of the monitor {SHOWN} were changed, and this {{noun}} was taken out of the criteria that opened it."),
                why: format!("{no_criteria} its criteria no longer has it"),
                next: checks_again.to_string(),
            },
        ]
    }

    /// What the alert or incident, `noun`, says once it is resolved; `what` is the change.
    fn says(&self, what: &str, noun: &str) -> String {
        let Self { why, next, .. } = self;
        format!("{what} This {noun} was set to resolve on its own once the monitor recovered, and {why}, so it was resolved now. {next}")
            .replace("{noun}", noun)
    }

    /// `who` makes the change.
    async fn make(&self, retail: &Retail, of: Watching, who: InteractionProps) -> TestResult {
        write(retail, of, self.writes.clone(), who).await
    }
}

/// `who` writes `columns` of a monitor.
async fn write(
    retail: &Retail,
    of: Watching,
    columns: Map<String, Value>,
    who: InteractionProps,
) -> TestResult {
    let update = UpdateBy::by_id(of.monitor, columns, who);
    let written = retail.service.update_by(connections("Monitor")?, update);
    assert_eq!(written.await?, 1);
    Ok(())
}

/// A monitor named [`NAME`], and what it has open.
async fn named_monitor(retail: &Retail, conn: &mut PgConnection) -> Result<Watching, AnyError> {
    let watching = monitor(conn, retail.project, READ_AGE, &[retail.kiosks]).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "name" = $2, "monitorType" = 'Manual' WHERE "_id" = $1"#)
        .bind(watching.monitor)
        .bind(NAME)
        .execute(conn)
        .await?;
    Ok(watching)
}

/// The alert and the incident a monitor would have resolved itself are resolved, once, and say
/// `what` changed; the alert that waits for a person still does.
async fn assert_says(retail: &Retail, of: Watching, change: &Change, what: &str) -> TestResult {
    for (table, record) in [("Alert", of.alert), ("Incident", of.incident)] {
        assert_eq!(
            retail.resolved(table, record).await?,
            [change.says(what, &table.to_lowercase())]
        );
    }
    assert!(retail.resolved("Alert", of.kept_alert).await?.is_empty());
    Ok(())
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
    let api_key = || InteractionProps {
        user_id: None,
        user_type: UserType::Api,
        ..retail.olive()
    };
    let one_uptime = || InteractionProps {
        tenant_id: Some(retail.project.to_string()),
        ..InteractionProps::root()
    };
    for change in Change::all(&retail) {
        for (who, what) in [
            (retail.olive(), &change.by_olive),
            (api_key(), &change.by_nobody),
            (one_uptime(), &change.by_nobody),
        ] {
            let watching = named_monitor(&retail, &mut conn).await?;
            change.make(&retail, watching, who).await?;

            assert_says(&retail, watching, &change, what).await?;
            for (table, record) in [("Alert", watching.alert), ("Incident", watching.incident)] {
                let noun = table.to_lowercase();
                let feed: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "moreInformationInMarkdown" FROM "{table}Feed"
                       WHERE "{noun}Id" = $1 AND "moreInformationInMarkdown" IS NOT NULL"#
                )))
                .bind(record)
                .fetch_all(&mut conn)
                .await?;
                assert_eq!(feed, [format!("**Cause:**\n{}", change.says(what, &noun))]);
            }
        }
    }
    // All of it was done at once.
    assert_eq!(retail.run_waiting(RESOLVE_LEFT_OPEN_JOB).await?, 0);
    Ok(())
}

/// Whoever changed a monitor while the database failed sees that it worked, and what the monitor
/// had open is resolved once the database answers again, with the words it has when it is resolved
/// at once.
#[tokio::test]
async fn what_a_monitor_left_open_is_resolved_once_the_database_answers() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;
    let mut conn = keyless(&db).await?;
    for change in Change::all(&retail) {
        for do_reads_fail in [true, false] {
            let watching = named_monitor(&retail, &mut conn).await?;
            let outage = if do_reads_fail {
                let states = ["AlertState", "IncidentState"];
                Outage::of_reads(&retail.pool, "Monitor", &states).await?
            } else {
                Outage::of_writes(&retail.pool, &TIMELINES).await?
            };
            change.make(&retail, watching, retail.olive()).await?;
            outage.end(&retail.pool).await?;
            retail.assert_open(watching).await?;

            assert_eq!(retail.run_waiting(RESOLVE_LEFT_OPEN_JOB).await?, 1);
            assert_says(&retail, watching, &change, &change.by_olive).await?;
        }
    }
    assert_eq!(retail.run_waiting(RESOLVE_LEFT_OPEN_JOB).await?, 0);
    Ok(())
}

/// What the job finds changed since is left as it is: what the monitor resolves itself again, for
/// its criteria are back or it is checked again, an alert that somebody opened again, and an
/// incident that somebody resolved.
#[tokio::test]
async fn what_became_of_a_monitor_s_alerts_meanwhile_stays() -> TestResult {
    let (db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let retail = Retail::on(&db, pool).await?;
    let mut conn = keyless(&db).await?;
    for change in Change::all(&retail) {
        let watching = named_monitor(&retail, &mut conn).await?;
        let steps: Value =
            sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
                .bind(watching.monitor)
                .fetch_one(&mut conn)
                .await?;
        let mut undone = Map::from_iter([
            ("disableActiveMonitoring".to_string(), json!(false)),
            ("isArchived".to_string(), json!(false)),
            ("monitorSteps".to_string(), steps),
        ]);
        undone.retain(|column, _| change.writes.contains_key(column));

        let outage = Outage::of_writes(&retail.pool, &TIMELINES).await?;
        change.make(&retail, watching, retail.olive()).await?;
        write(&retail, watching, undone, retail.olive()).await?;
        outage.end(&retail.pool).await?;
        assert_eq!(retail.run_waiting(RESOLVE_LEFT_OPEN_JOB).await?, 1);
        retail.assert_open(watching).await?;

        let watching = named_monitor(&retail, &mut conn).await?;
        let outage = Outage::of_writes(&retail.pool, &TIMELINES).await?;
        change.make(&retail, watching, retail.olive()).await?;
        outage.end(&retail.pool).await?;
        retail.olive_handles(watching).await?;
        assert_eq!(retail.run_waiting(RESOLVE_LEFT_OPEN_JOB).await?, 1);
        retail.assert_left_to_olive(watching).await?;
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

/// Which records are resolved is what the criteria and templates say of each: an incident goes by
/// its template, and one that names none by its criteria.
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

        let open = OpenRecords {
            project_id: retail.project,
            monitor_id: of.monitor,
            of: &templates,
            own: None,
            not_resolved_since: None,
        };
        let left = StepsLeft::default();
        let resolved = open
            .resolve(&pool, &retail.service, ("why", "why"), &left)
            .await;
        assert!(!left.are_any());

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

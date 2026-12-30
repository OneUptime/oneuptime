//! What an AI step of a runbook is told of what its run was started for, and of the steps before
//! it (#17045): in Node's words, a record's number and an incident's remediation notes added.

use super::*;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use serde_json::json;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x1000);
const ROBIN: Uuid = Uuid::from_u128(0x1001);
const SAM: Uuid = Uuid::from_u128(0x1002);
const INCIDENT: Uuid = Uuid::from_u128(0x2000);
const ALERT: Uuid = Uuid::from_u128(0x3000);
const MAINTENANCE: Uuid = Uuid::from_u128(0x4000);

/// A project with an incident, an alert and a maintenance event, each a few states old.
struct Shop {
    _database: TestPgDatabase,
    pool: PgPool,
    service: PgService,
}

impl Shop {
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let shop = Self {
            _database: database,
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            ),
            pool,
        };
        let [severity, created, acknowledged, monitor, status] =
            [0x5001, 0x5002, 0x5003, 0x5004, 0x5005].map(Uuid::from_u128);
        shop.sql(&format!(
            r##"INSERT INTO "Project" ("_id", version, name, slug) VALUES ('{PROJECT}', 1, 'Shop', 'shop');
                INSERT INTO "User" ("_id", version, name, email, slug)
                VALUES ('{ROBIN}', 1, 'Robin Example', 'robin@example.com', 'robin'),
                       ('{SAM}', 1, NULL, 'sam@example.com', 'sam');
                INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority)
                VALUES ('{status}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', 1);
                INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
                VALUES ('{monitor}', 1, '{PROJECT}', 'Checkout API', 'checkout-api', 'Manual', '{status}');"##
        ))
        .await?;
        for (kind, first, second) in [
            ("Incident", "Created", "Acknowledged"),
            ("Alert", "Created", "Acknowledged"),
            ("ScheduledMaintenance", "Scheduled", "Ongoing"),
        ] {
            // An alert's state has no slug.
            let slug = |value: &str| match kind {
                "Alert" => String::new(),
                _ => format!(", {value}"),
            };
            let (column, one, two) = (slug("slug"), slug("'first'"), slug("'second'"));
            shop.sql(&format!(
                r##"INSERT INTO "{kind}State" ("_id", version, "projectId", name, color, "order"{column})
                    VALUES ('{created}', 1, '{PROJECT}', '{first}', '#ff0000', 1{one}),
                           ('{acknowledged}', 1, '{PROJECT}', '{second}', '#ffaa00', 2{two});"##
            ))
            .await?;
        }
        for kind in ["Incident", "Alert"] {
            shop.sql(&format!(
                r##"INSERT INTO "{kind}Severity" ("_id", version, "projectId", name, slug, color, "order")
                    VALUES ('{severity}', 1, '{PROJECT}', 'Critical', 'critical', '#ff0000', 1);"##
            ))
            .await?;
        }
        shop.sql(&format!(
            r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "rootCause", "remediationNotes", "incidentSeverityId", "currentIncidentStateId", "incidentNumberWithPrefix", "createdAt")
               VALUES ('{INCIDENT}', 1, '{PROJECT}', 'Checkout is down', 'incident', 'Card payments fail', 'The pool is exhausted', 'Raised the pool size', '{severity}', '{acknowledged}', 'INC-42', '2026-03-05 05:10:00+00');
               INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{INCIDENT}', '{monitor}');
               INSERT INTO "IncidentStateTimeline" (version, "projectId", "incidentId", "incidentStateId", "startsAt", "createdByUserId", "rootCause")
               VALUES (1, '{PROJECT}', '{INCIDENT}', '{acknowledged}', '2026-03-05 05:14:00+00', '{ROBIN}', 'Every connection is taken'),
                      (1, '{PROJECT}', '{INCIDENT}', '{created}', '2026-03-05 05:10:00+00', NULL, NULL);
               INSERT INTO "IncidentPublicNote" (version, "projectId", "incidentId", note, "createdAt", "postedAt", "createdByUserId", "isPublished")
               VALUES (1, '{PROJECT}', '{INCIDENT}', 'A fix is on its way', '2026-03-05 05:40:00+00', NULL, '{SAM}', TRUE),
                      (1, '{PROJECT}', '{INCIDENT}', 'We are looking into it', '2026-03-05 05:26:00+00', '2026-03-05 05:25:00+00', '{ROBIN}', TRUE),
                      (1, '{PROJECT}', '{INCIDENT}', 'Not approved yet', '2026-03-05 05:50:00+00', NULL, '{SAM}', FALSE);
               INSERT INTO "IncidentInternalNote" (version, "projectId", "incidentId", note)
               VALUES (1, '{PROJECT}', '{INCIDENT}', 'Only for responders');
               INSERT INTO "Alert" ("_id", version, "projectId", title, "remediationNotes", "alertSeverityId", "currentAlertStateId", "alertNumberWithPrefix", "monitorId", "createdAt")
               VALUES ('{ALERT}', 1, '{PROJECT}', 'The queue is full', 'Restart the consumer', '{severity}', '{acknowledged}', 'ALT-7', '{monitor}', '2026-03-05 06:00:00+00');
               INSERT INTO "AlertStateTimeline" (version, "projectId", "alertId", "alertStateId", "startsAt", "createdByUserId")
               VALUES (1, '{PROJECT}', '{ALERT}', '{created}', '2026-03-05 06:00:00+00', NULL),
                      (1, '{PROJECT}', '{ALERT}', '{acknowledged}', '2026-03-05 06:03:00+00', '{SAM}');
               INSERT INTO "AlertInternalNote" (version, "projectId", "alertId", note)
               VALUES (1, '{PROJECT}', '{ALERT}', 'Only for responders');
               INSERT INTO "ScheduledMaintenance" ("_id", version, "projectId", title, slug, description, "startsAt", "endsAt", "currentScheduledMaintenanceStateId", "scheduledMaintenanceNumberWithPrefix", "createdAt")
               VALUES ('{MAINTENANCE}', 1, '{PROJECT}', 'Move the database', 'maintenance', 'A short interruption', '2026-03-06 01:00:00+00', '2026-03-06 02:00:00+00', '{acknowledged}', 'SM-3', '2026-03-05 07:00:00+00');
               INSERT INTO "ScheduledMaintenanceStateTimeline" (version, "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId", "startsAt", "createdByUserId")
               VALUES (1, '{PROJECT}', '{MAINTENANCE}', '{created}', '2026-03-05 07:00:00+00', '{ROBIN}'),
                      (1, '{PROJECT}', '{MAINTENANCE}', '{acknowledged}', '2026-03-06 01:00:00+00', NULL);
               INSERT INTO "ScheduledMaintenancePublicNote" (version, "projectId", "scheduledMaintenanceId", note, "postedAt", "createdByUserId")
               VALUES (1, '{PROJECT}', '{MAINTENANCE}', 'We have begun', '2026-03-06 01:02:00+00', '{ROBIN}');
               INSERT INTO "ScheduledMaintenanceInternalNote" (version, "projectId", "scheduledMaintenanceId", note)
               VALUES (1, '{PROJECT}', '{MAINTENANCE}', 'Only for responders');"#
        ))
        .await?;
        Ok(Some(shop))
    }

    async fn sql(&self, sql: &str) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What a step of a run of `project` linked to `linked` is told, started by `person`.
    async fn told(&self, project: Uuid, linked: Linked, person: Option<Uuid>) -> String {
        let mut run = AiStepExecutionContext {
            project_id: project,
            runbook_id: Uuid::new_v4(),
            execution_id: Uuid::new_v4(),
            runbook_name: "Restart checkout",
            incident_id: None,
            alert_id: None,
            scheduled_maintenance_id: None,
            triggered_by_user_id: person,
            previous_steps: &[],
        };
        match linked {
            Linked::Incident(id) => run.incident_id = Some(id),
            Linked::Alert(id) => run.alert_id = Some(id),
            Linked::Maintenance(id) => run.scheduled_maintenance_id = Some(id),
        }
        let stores = Some((&self.pool, &self.service));
        build_trigger_context(stores, &run, None, None, &Map::new()).await
    }
}

/// How long it has been acknowledged and what was said since: a step is told its states, with
/// when and by whom, and the notes that were published, with when and by whom. What only
/// responders read is left out.
#[tokio::test]
async fn a_step_is_told_the_history_of_the_record_its_run_is_linked_to() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let incident = "This execution is linked to an incident, INC-42:

# Incident Information

**Title:** Checkout is down

**Description:** Card payments fail

**Severity:** Critical

**Current State:** Acknowledged

**Created At:** Mar 5, 2026, 05:10 UTC

**Affected Monitors:** Checkout API

**Root Cause:** The pool is exhausted

**Remediation Notes:** Raised the pool size

# State Timeline

- **Mar 5, 2026, 05:10 UTC**: State changed to **Created** by System
- **Mar 5, 2026, 05:14 UTC**: State changed to **Acknowledged** by Robin Example
  - Root cause noted: Every connection is taken

# Public Notes

**[Mar 5, 2026, 05:25 UTC] Robin Example:**
We are looking into it

**[Mar 5, 2026, 05:40 UTC] sam@example.com:**
A fix is on its way";
    let alert = "This execution is linked to an alert, ALT-7:

# Alert Information

**Title:** The queue is full

**Description:** N/A

**Severity:** Critical

**Current State:** Acknowledged

**Created At:** Mar 5, 2026, 06:00 UTC

**Monitor:** Checkout API

**Remediation Notes:** Restart the consumer

# State Timeline

- **Mar 5, 2026, 06:00 UTC**: State changed to **Created** by System
- **Mar 5, 2026, 06:03 UTC**: State changed to **Acknowledged** by sam@example.com";
    let maintenance = "This execution is linked to a maintenance event, SM-3:

# Scheduled Maintenance Information

**Title:** Move the database

**Description:** A short interruption

**Current State:** Ongoing

**Scheduled Start:** Mar 6, 2026, 01:00 UTC

**Scheduled End:** Mar 6, 2026, 02:00 UTC

**Created At:** Mar 5, 2026, 07:00 UTC

# State Timeline

- **Mar 5, 2026, 07:00 UTC**: State changed to **Scheduled** by Robin Example
- **Mar 6, 2026, 01:00 UTC**: State changed to **Ongoing** by System

# Public Notes

**[Mar 6, 2026, 01:02 UTC] Robin Example:**
We have begun";
    for (linked, expected) in [
        (Linked::Incident(INCIDENT), incident),
        (Linked::Alert(ALERT), alert),
        (Linked::Maintenance(MAINTENANCE), maintenance),
    ] {
        assert_eq!(shop.told(PROJECT, linked, None).await, expected);
    }
    Ok(())
}

/// The runbook's runs are read by more people than a private record: a step is told nothing of
/// one, and nothing of a record of another project, whatever a run says it is linked to.
#[tokio::test]
async fn a_step_is_told_nothing_of_a_private_record_or_of_another_projects() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let linked = [
        (Linked::Incident(INCIDENT), "incident"),
        (Linked::Alert(ALERT), "alert"),
        (Linked::Maintenance(MAINTENANCE), "maintenance event"),
    ];
    for (linked, kind) in linked {
        assert_eq!(
            shop.told(Uuid::from_u128(0x6000), linked, None).await,
            format!("(The linked {kind} could not be loaded for this project.)")
        );
    }
    shop.sql(r#"UPDATE "Incident" SET "isPrivate" = TRUE; UPDATE "Alert" SET "isPrivate" = TRUE;"#)
        .await?;
    for (linked, kind) in linked.into_iter().take(2) {
        assert_eq!(
            shop.told(PROJECT, linked, None).await,
            format!(
                "(The linked {kind} is private, so its details were withheld from this runbook step.)"
            )
        );
    }
    Ok(())
}

/// Of a long incident a step is told what it is, its newest notes, and who started the run.
#[tokio::test]
async fn a_step_is_told_the_newest_of_a_long_record() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    shop.sql(&format!(
        r#"INSERT INTO "IncidentPublicNote" (version, "projectId", "incidentId", note, "createdAt")
           SELECT 1, '{PROJECT}', '{INCIDENT}', 'Note ' || n || ': ' || repeat('still down ', 60),
                  '2026-03-06 00:00:00+00'::timestamptz + make_interval(mins => n)
           FROM generate_series(1, 120) n"#
    ))
    .await?;
    let told = shop
        .told(PROJECT, Linked::Incident(INCIDENT), Some(ROBIN))
        .await;
    assert!(
        told.chars().count() <= MAX_TRIGGER_CONTEXT_CHARS,
        "{}",
        told.len()
    );
    assert!(told.starts_with("This execution is linked to an incident, INC-42:"));
    assert!(told.contains(MIDDLE_LEFT_OUT) && told.contains("# State Timeline"));
    assert!(told.contains("Note 120: still down") && told.contains("Note 110: still down"));
    // Of 120 the newest 100 are read.
    assert!(!told.contains("Note 20: ") && !told.contains("We are looking into it"));
    assert!(told
        .ends_with("\n\nThis runbook was started manually by Robin Example (robin@example.com)."));
    Ok(())
}

#[test]
fn a_step_is_told_what_each_earlier_step_was_and_when_it_ran() -> TestResult {
    let before: Vec<RunbookStepExecutionState> = serde_json::from_value(json!([
        {
            "step": { "id": "a", "title": "Check the disk", "type": "Bash",
                      "description": "How full is it?", "config": { "script": "df" } },
            "status": "Failed",
            "startedAt": "2026-03-05T05:20:00.000Z",
            "completedAt": "2026-03-05T05:20:04.500Z",
            "errorMessage": "exit code 1",
            "notes": "Ran it twice",
            "output": "97% full"
        },
        {
            "step": { "id": "b", "title": "Ask the owner", "type": "Manual", "config": {} },
            "status": "Skipped"
        }
    ]))?;
    assert_eq!(
        build_previous_steps_context(&before),
        "## Step 1: Check the disk
Type: Bash
Status: Failed
Description: How full is it?
Started at: 2026-03-05T05:20:00.000Z
Finished at: 2026-03-05T05:20:04.500Z
Error: exit code 1
Responder notes: Ran it twice
Output:
97% full

## Step 2: Ask the owner
Type: Manual
Status: Skipped"
    );
    Ok(())
}

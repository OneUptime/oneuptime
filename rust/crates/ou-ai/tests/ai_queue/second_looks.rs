//! An incident investigated once more when an alert opens on its infrastructure (#17972): for
//! which alerts, which incidents, and what holds it back.

use chrono::Duration;
use ou_ai::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::{check_incidents_again, QueueingSkip};
use sqlx::Row;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::support::{fixture, Failure, Fixture, TestResult};

/// A project whose incidents and alerts are on its hosts.
struct Hosts {
    fixture: Fixture,
    alert_state: Uuid,
    alert_severity: Uuid,
}

impl Hosts {
    async fn new() -> Result<Option<Self>, Failure> {
        let Some(fixture) = fixture().await? else {
            return Ok(None);
        };
        let alert_state = sqlx::query_scalar(
            r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState")
               VALUES (1, $1, 'Firing', '#ef4444', 1, TRUE) RETURNING "_id""#,
        )
        .bind(fixture.project)
        .fetch_one(&fixture.pool)
        .await?;
        let alert_severity = sqlx::query_scalar(
            r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'High', 'high', '#ef4444', 1) RETURNING "_id""#,
        )
        .bind(fixture.project)
        .fetch_one(&fixture.pool)
        .await?;
        Ok(Some(Self {
            fixture,
            alert_state,
            alert_severity,
        }))
    }

    async fn host(&self, name: &str) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
               VALUES (1, $1, $2, $2, $2) RETURNING "_id""#,
        )
        .bind(self.fixture.project)
        .bind(name)
        .fetch_one(&self.fixture.pool)
        .await?)
    }

    /// An incident on `host`, declared so many minutes ago, which OneUptime AI looked into at
    /// once and was done with a minute later.
    async fn incident(&self, host: Uuid, minutes_ago: i64) -> Result<Uuid, Failure> {
        let incident = self.fixture.incident("Checkout is down").await?;
        sqlx::query(
            r#"WITH incident AS (
                   UPDATE "Incident" SET "createdAt" = now() - $3 WHERE "_id" = $1
                   RETURNING "_id", "projectId", "createdAt"),
               on_host AS (
                   INSERT INTO "IncidentHost" ("incidentId", "hostId") SELECT "_id", $2 FROM incident)
               INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId",
                      "createdAt", "startedAt", "completedAt")
               SELECT 1, "projectId", 'Investigation', 'Completed', "_id",
                      "createdAt", "createdAt", "createdAt" + interval '1 minute' FROM incident"#,
        )
        .bind(incident)
        .bind(host)
        .bind(Duration::minutes(minutes_ago))
        .execute(&self.fixture.pool)
        .await?;
        Ok(incident)
    }

    /// An alert that opens on `host` now.
    async fn alert(&self, host: Uuid) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"WITH alert AS (
                   INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId", "alertSeverityId")
                   VALUES (1, $1, 'High CPU', $2, $3) RETURNING "_id")
               INSERT INTO "AlertHost" ("alertId", "hostId") SELECT "_id", $4 FROM alert
               RETURNING "alertId""#,
        )
        .bind(self.fixture.project)
        .bind(self.alert_state)
        .bind(self.alert_severity)
        .bind(host)
        .fetch_one(&self.fixture.pool)
        .await?)
    }

    /// The investigations that the alert queues.
    async fn checked_again(&self, alert: Uuid) -> Result<Vec<Uuid>, Failure> {
        let Fixture {
            pool, project, ai, ..
        } = &self.fixture;
        Ok(check_incidents_again(pool, Some(ai), *project, alert).await?)
    }

    async fn change(&self, sql: &'static str, id: Uuid) -> TestResult {
        sqlx::query(sql)
            .bind(id)
            .execute(&self.fixture.pool)
            .await?;
        Ok(())
    }

    /// Has the incident's investigation run on an LLM provider that a rule picked, for a monitor.
    async fn has_picks(&self, incident: Uuid) -> Result<(Uuid, Uuid), Failure> {
        let picks = sqlx::query_as(
            r#"WITH provider AS (
                   INSERT INTO "LlmProvider" (version, name, slug, "llmType", "projectId")
                   VALUES (1, 'Own', 'own', 'OpenAI', $1) RETURNING "_id"),
               status AS (
                   INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority)
                   VALUES (1, $1, 'Up', 'up', '#22c55e', 1) RETURNING "_id"),
               monitor AS (
                   INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
                   SELECT 1, $1, 'Checkout', 'checkout', 'Website', "_id" FROM status RETURNING "_id")
               SELECT provider."_id", monitor."_id" FROM provider, monitor"#,
        )
        .bind(self.fixture.project)
        .fetch_one(&self.fixture.pool)
        .await?;
        let (provider, monitor): (Uuid, Uuid) = picks;
        sqlx::query(
            r#"UPDATE "AIRun" SET "llmProviderId" = $2, "monitorId" = $3
                WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .bind(provider)
        .bind(monitor)
        .execute(&self.fixture.pool)
        .await?;
        Ok((provider, monitor))
    }
}

#[tokio::test]
async fn an_alert_on_an_incidents_host_has_it_investigated_once_more() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let host = hosts.host("web-1").await?;
    let incident = hosts.incident(host, 10).await?;
    let (provider, monitor) = hosts.has_picks(incident).await?;
    // Another host's incident is none of the alert's.
    hosts.incident(hosts.host("web-2").await?, 10).await?;

    let alert = hosts.alert(host).await?;
    let queued = hosts.checked_again(alert).await?;
    let [run] = queued[..] else {
        return Err(format!("not one investigation: {queued:?}").into());
    };
    let row = sqlx::query(r#"SELECT * FROM "AIRun" WHERE "_id" = $1"#)
        .bind(run)
        .fetch_one(&hosts.fixture.pool)
        .await?;
    let id = |column: &str| row.try_get::<Option<Uuid>, _>(column);
    assert_eq!(row.try_get::<String, _>("runType")?, "Investigation");
    assert_eq!(row.try_get::<String, _>("status")?, "Queued");
    assert_eq!(id("triggeredByIncidentId")?, Some(incident));
    assert_eq!(id("followUpForAlertId")?, Some(alert));
    assert_eq!(id("triggeredByAlertId")?, None);
    // On the first one's LLM provider and for its monitor, whose wait does not hold it.
    assert_eq!(id("llmProviderId")?, Some(provider));
    assert_eq!(id("monitorId")?, Some(monitor));
    assert_eq!(hosts.fixture.sent().await?, [run.to_string()]);

    // Once: not for the same alert, nor for another one, also when the second look is over.
    assert!(hosts.checked_again(alert).await?.is_empty());
    for status in ["Queued", "Completed", "Error"] {
        sqlx::query(
            r#"UPDATE "AIRun" SET status = $2, "startedAt" = "createdAt" WHERE "_id" = $1"#,
        )
        .bind(run)
        .bind(status)
        .execute(&hosts.fixture.pool)
        .await?;
        let another = hosts.alert(host).await?;
        assert!(hosts.checked_again(another).await?.is_empty(), "{status}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn alerts_at_the_same_moment_start_one_second_look() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let host = hosts.host("web-1").await?;
    hosts.incident(host, 10).await?;
    let mut servers = JoinSet::new();
    for _ in 0..8 {
        let alert = hosts.alert(host).await?;
        let (pool, project) = (hosts.fixture.pool.clone(), hosts.fixture.project);
        servers.spawn(async move { check_incidents_again(&pool, None, project, alert).await });
    }
    let mut queued = Vec::new();
    while let Some(checked) = servers.join_next().await {
        queued.extend(checked??);
    }
    assert_eq!(queued.len(), 1, "{queued:?}");
    Ok(())
}

#[tokio::test]
async fn only_an_open_incident_whose_analysis_missed_the_alert_is_checked_again() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let cases = [
        ("", true),
        (
            r#"UPDATE "Incident" SET "createdAt" = now() - interval '29 minutes' WHERE "_id" = $1"#,
            true,
        ),
        (
            r#"UPDATE "Incident" SET "createdAt" = now() - interval '31 minutes' WHERE "_id" = $1"#,
            false,
        ),
        // Declared from the alert, or after it.
        (
            r#"UPDATE "Incident" SET "createdAt" = now() + interval '1 minute' WHERE "_id" = $1"#,
            false,
        ),
        (
            r#"UPDATE "Incident" SET "deletedAt" = now() WHERE "_id" = $1"#,
            false,
        ),
        (
            r#"UPDATE "Incident" SET "currentIncidentStateId" = (
                   SELECT "_id" FROM "IncidentState" WHERE "isResolvedState") WHERE "_id" = $1"#,
            false,
        ),
        // A state after Resolved is over as well.
        (
            r#"WITH reviewed AS (
                   INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order")
                   SELECT 1, "projectId", 'Reviewed', 'reviewed', '#22c55e', 3 FROM "Incident" WHERE "_id" = $1
                   RETURNING "_id")
               UPDATE "Incident" SET "currentIncidentStateId" = (SELECT "_id" FROM reviewed) WHERE "_id" = $1"#,
            false,
        ),
        // It read the alert; it reads still; it waits for its turn; it found nothing out.
        (
            r#"UPDATE "AIRun" SET "startedAt" = now() + interval '1 minute' WHERE "triggeredByIncidentId" = $1"#,
            false,
        ),
        (
            r#"UPDATE "AIRun" SET status = 'Running' WHERE "triggeredByIncidentId" = $1"#,
            false,
        ),
        (
            r#"UPDATE "AIRun" SET status = 'Queued', "startedAt" = NULL WHERE "triggeredByIncidentId" = $1"#,
            false,
        ),
        (
            r#"UPDATE "AIRun" SET status = 'Error' WHERE "triggeredByIncidentId" = $1"#,
            false,
        ),
        // Nobody had it investigated.
        (
            r#"DELETE FROM "AIRun" WHERE "triggeredByIncidentId" = $1"#,
            false,
        ),
    ];
    for (number, (change, is_checked_again)) in cases.into_iter().enumerate() {
        let host = hosts.host(&format!("web-{number}")).await?;
        let incident = hosts.incident(host, 10).await?;
        if !change.is_empty() {
            hosts.change(change, incident).await?;
        }
        let queued = hosts.checked_again(hosts.alert(host).await?).await?;
        assert_eq!(!queued.is_empty(), is_checked_again, "{change}");
    }
    Ok(())
}

#[tokio::test]
async fn after_a_rules_wait_the_half_hour_counts_from_the_end_of_the_investigation() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    // Declared 45 minutes ago, and its investigation done some minutes ago.
    for (number, (wait, minutes_ago, is_checked_again)) in [
        (Some(30), 14, true),
        (Some(30), 31, false),
        (Some(0), 14, false),
        (None, 14, false),
    ]
    .into_iter()
    .enumerate()
    {
        let host = hosts.host(&format!("web-{number}")).await?;
        let incident = hosts.incident(host, 45).await?;
        sqlx::query(
            r#"UPDATE "AIRun" SET "ruleWaitMinutes" = $2, "startedAt" = now() - $3 - interval '1 minute',
                      "completedAt" = now() - $3
                WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .bind(wait)
        .bind(Duration::minutes(minutes_ago))
        .execute(&hosts.fixture.pool)
        .await?;
        let queued = hosts.checked_again(hosts.alert(host).await?).await?;
        assert_eq!(
            !queued.is_empty(),
            is_checked_again,
            "{wait:?} {minutes_ago}"
        );
        // Once here too.
        let queued = hosts.checked_again(hosts.alert(host).await?).await?;
        assert!(queued.is_empty(), "{wait:?} {minutes_ago}");
    }
    Ok(())
}

#[tokio::test]
async fn the_switches_and_limits_of_a_first_investigation_hold_a_second_one_back() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let host = hosts.host("web-1").await?;
    let incident = hosts.incident(host, 10).await?;
    let alert = hosts.alert(host).await?;
    let project = hosts.fixture.project;
    for [off, on] in [
        [
            r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#,
            r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#,
        ],
        [
            r#"UPDATE "Project" SET "enableAutomaticIncidentInvestigation" = FALSE WHERE "_id" = $1"#,
            r#"UPDATE "Project" SET "enableAutomaticIncidentInvestigation" = TRUE WHERE "_id" = $1"#,
        ],
    ] {
        hosts.change(off, project).await?;
        assert!(hosts.checked_again(alert).await?.is_empty(), "{off}");
        hosts.change(on, project).await?;
    }
    let ai = &hosts.fixture.ai;
    *ai.skip.lock() = Some(QueueingSkip {
        code: PROJECT_DAILY_LIMIT_REACHED,
        reason: "The project's daily limit is reached.".to_string(),
        budget: None,
    });
    assert!(hosts.checked_again(alert).await?.is_empty());
    *ai.skip.lock() = None;

    // Without an LLM provider of the project's, or credits for it, a second look goes on where a
    // rule picked another one for the first. Whatever else stops OneUptime AI stops it.
    for stopped in [PROVIDER_MISSING, INSUFFICIENT_AI_BALANCE] {
        *ai.blocker.lock() = Some(stopped);
        *ai.blocker_of_a_pick.lock() = Some(None);
        assert!(hosts.checked_again(alert).await?.is_empty(), "{stopped}");
    }
    hosts.has_picks(incident).await?;
    *ai.blocker_of_a_pick.lock() = Some(Some(PROVIDER_MISSING));
    assert!(hosts.checked_again(alert).await?.is_empty());
    *ai.blocker_of_a_pick.lock() = Some(None);
    *ai.blocker.lock() = Some(PROJECT_DAILY_LIMIT_REACHED);
    assert!(hosts.checked_again(alert).await?.is_empty());

    // The incident was investigated: it says nothing of a second look that did not start.
    let decision: Option<serde_json::Value> =
        sqlx::query_scalar(r#"SELECT "aiInvestigationDecision" FROM "Incident" WHERE "_id" = $1"#)
            .bind(incident)
            .fetch_one(&hosts.fixture.pool)
            .await?;
    assert_eq!(decision, None);
    *ai.blocker.lock() = Some(PROVIDER_MISSING);
    assert_eq!(hosts.checked_again(alert).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_alert_that_a_reader_of_the_incident_may_not_see_checks_nothing_again() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let host = hosts.host("web-1").await?;
    hosts.incident(host, 10).await?;
    let private = hosts.alert(host).await?;
    hosts
        .change(
            r#"UPDATE "Alert" SET "isPrivate" = TRUE WHERE "_id" = $1"#,
            private,
        )
        .await?;
    assert!(hosts.checked_again(private).await?.is_empty());

    // One team reads only the alerts it owns, and this one is another's.
    let set_apart = hosts.alert(host).await?;
    hosts
        .change(
            r#"WITH team AS (
                   INSERT INTO "Team" (version, "projectId", name, slug)
                   SELECT 1, "projectId", name, lower(name)
                     FROM "Alert", (VALUES ('Restricted'), ('Payroll')) names (name)
                    WHERE "_id" = $1
                   RETURNING "_id", "projectId", name),
               reads AS (
                   INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, scope, "isBlockPermission")
                   SELECT 1, "projectId", "_id", 'ReadAlert', 'Owned', FALSE FROM team WHERE name = 'Restricted')
               INSERT INTO "AlertOwnerTeam" (version, "projectId", "teamId", "alertId")
               SELECT 1, "projectId", "_id", $1 FROM team WHERE name = 'Payroll'"#,
            set_apart,
        )
        .await?;
    assert!(hosts.checked_again(set_apart).await?.is_empty());

    // One that nobody set apart is everybody's.
    let public = hosts.alert(host).await?;
    assert_eq!(hosts.checked_again(public).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn one_alert_has_the_five_newest_incidents_checked_again() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let host = hosts.host("web-1").await?;
    let mut incidents = Vec::new();
    for minutes_ago in [20, 5, 10, 25, 15, 12, 2] {
        incidents.push((minutes_ago, hosts.incident(host, minutes_ago).await?));
    }
    // The newest one had its second look: it takes nobody's place.
    let first = hosts.alert(host).await?;
    let spent = r#"UPDATE "AIRun" SET "followUpForAlertId" = $1
                    WHERE "createdAt" > now() - interval '3 minutes'"#;
    hosts.change(spent, first).await?;

    let queued = hosts.checked_again(hosts.alert(host).await?).await?;
    let looked_at: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "triggeredByIncidentId" FROM "AIRun" WHERE "_id" = ANY($1)"#)
            .bind(&queued)
            .fetch_all(&hosts.fixture.pool)
            .await?;
    let mut minutes_ago: Vec<i64> = incidents
        .iter()
        .filter(|(_, incident)| looked_at.contains(incident))
        .map(|(minutes_ago, _)| *minutes_ago)
        .collect();
    minutes_ago.sort_unstable();
    assert_eq!(minutes_ago, [5, 10, 12, 15, 20]);
    Ok(())
}

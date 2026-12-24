//! A private incident or alert is named by its number alone where people read of it who may not
//! open it, and an update brings the rows stored earlier to that form (#18807).

use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What the update runs.
const MIGRATION: &str =
    include_str!("../../migrations/1809357705000-NamePrivateRecordsByTheirNumber.sql");

const TITLE: &str = "Card data of (some) customers was read";
const ROOT_CAUSE: &str = "An access key was left in a\npublic repository";

/// A project with a monitor, and one incident and one alert that are private or not.
struct Project {
    pool: PgPool,
    id: Uuid,
    down: Uuid,
    monitor: Uuid,
    incident: Uuid,
    alert: Uuid,
}

impl Project {
    async fn new(pool: &PgPool, is_private: bool) -> TestResult<Self> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(id)
        .bind(format!("acme-{id}"))
        .execute(pool)
        .await?;
        let mut first = Vec::new();
        for (list, order, has_slug) in [
            ("MonitorStatus", "priority", true),
            ("IncidentState", "order", true),
            ("IncidentSeverity", "order", true),
            ("AlertState", "order", false),
            ("AlertSeverity", "order", true),
        ] {
            let slug = if has_slug {
                (r#", "slug""#, ", 'first'")
            } else {
                ("", "")
            };
            let entry: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{list}" ("version", "projectId", "name", "color", "{order}"{})
                   VALUES (1, $1, 'First', '#ef4444', 1{}) RETURNING "_id""#,
                slug.0, slug.1
            )))
            .bind(id)
            .fetch_one(pool)
            .await?;
            first.push(entry);
        }
        let [down, incident_state, incident_severity, alert_state, alert_severity] = first[..]
        else {
            return Err("a list is missing".into());
        };
        let monitor: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType",
                   "currentMonitorStatusId")
               VALUES (1, $1, 'API', $2, 'Manual', $3) RETURNING "_id""#,
        )
        .bind(id)
        .bind(format!("api-{id}"))
        .bind(down)
        .fetch_one(pool)
        .await?;
        let incident: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" ("version", "projectId", "title", "slug", "rootCause",
                   "currentIncidentStateId", "incidentSeverityId", "changeMonitorStatusToId",
                   "incidentNumber", "incidentNumberWithPrefix", "isPrivate", "declaredAt")
               VALUES (1, $1, $2, $3, $4, $5, $6, $7, 7, 'INC-7', $8, '2026-12-01T10:00:00Z')
               RETURNING "_id""#,
        )
        .bind(id)
        .bind(TITLE)
        .bind(format!("incident-{id}"))
        .bind(ROOT_CAUSE)
        .bind(incident_state)
        .bind(incident_severity)
        .bind(down)
        .bind(is_private)
        .fetch_one(pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(incident)
            .bind(monitor)
            .execute(pool)
            .await?;
        let alert: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Alert" ("version", "projectId", "title", "currentAlertStateId",
                   "alertSeverityId", "alertNumber", "isPrivate")
               VALUES (1, $1, $2, $3, $4, 8, $5) RETURNING "_id""#,
        )
        .bind(id)
        .bind(TITLE)
        .bind(alert_state)
        .bind(alert_severity)
        .bind(is_private)
        .fetch_one(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            id,
            down,
            monitor,
            incident,
            alert,
        })
    }

    /// The monitor goes down with `cause` at `at`, and its feed says so.
    async fn goes_down(&self, cause: &str, at: &str) -> TestResult<Uuid> {
        sqlx::query(
            r#"INSERT INTO "MonitorFeed" ("version", "projectId", "monitorId",
                   "feedInfoInMarkdown", "moreInformationInMarkdown", "monitorFeedEventType",
                   "displayColor")
               VALUES (1, $1, $2, 'Down', $3, 'MonitorStatusChanged', '#ef4444')"#,
        )
        .bind(self.id)
        .bind(self.monitor)
        .bind(format!("**Cause:**\n    {cause}"))
        .execute(&self.pool)
        .await?;
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatusTimeline" ("version", "projectId", "monitorId",
                   "monitorStatusId", "rootCause", "statusChangeLog", "startsAt")
               VALUES (1, $1, $2, $3, $4, '{"reason": "found"}', $5::timestamptz)
               RETURNING "_id""#,
        )
        .bind(self.id)
        .bind(self.monitor)
        .bind(self.down)
        .bind(cause)
        .bind(at)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Why the monitor went down, by its event `id`, and whether the check that found it is kept.
    async fn event(&self, id: Uuid) -> TestResult<(String, bool)> {
        Ok(sqlx::query_as(
            r#"SELECT "rootCause", "statusChangeLog" IS NOT NULL
               FROM "MonitorStatusTimeline" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The causes the monitor's feed says, sorted.
    async fn causes_in_feed(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "moreInformationInMarkdown" FROM "MonitorFeed" WHERE "monitorId" = $1
               ORDER BY 1"#,
        )
        .bind(self.monitor)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The runbook `name` that a fix of the incident or the alert was saved as, which ran since.
    async fn saved_fix(&self, name: &str, of_alert: bool, description: &str) -> TestResult<Uuid> {
        let runbook: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Runbook" ("version", "projectId", "name", "slug", "description")
               VALUES (1, $1, $2, $3, $4) RETURNING "_id""#,
        )
        .bind(self.id)
        .bind(name)
        .bind(format!("fix-card-data-{}", Uuid::new_v4().simple()))
        .bind(description)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("version", "projectId", "incidentId",
                   "alertId", "status", "executionMode", "savedAsRunbookId", "createdAt")
               SELECT 1, $1, $2, $3, 'Approved', 'Suggest', $4, now() + count(*) * interval '1 s'
               FROM "AutoRemediationSuggestion""#,
        )
        .bind(self.id)
        .bind((!of_alert).then_some(self.incident))
        .bind(of_alert.then_some(self.alert))
        .bind(runbook)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "RunbookExecution" ("version", "projectId", "runbookId",
                   "runbookNameSnapshot", "status")
               VALUES (1, $1, $2, $3, 'Completed')"#,
        )
        .bind(self.id)
        .bind(runbook)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(runbook)
    }

    /// The runbook's name, its slug and its description, and the name its run says.
    async fn runbook(&self, id: Uuid) -> TestResult<[String; 4]> {
        let (name, slug, description, run) = sqlx::query_as(
            r#"SELECT "runbook"."name", "runbook"."slug", "runbook"."description",
                      "run"."runbookNameSnapshot"
               FROM "Runbook" "runbook"
               JOIN "RunbookExecution" "run" ON "run"."runbookId" = "runbook"."_id"
               WHERE "runbook"."_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok([name, slug, description, run])
    }

    /// The incident's feed says `reason`, and the alert's as well.
    async fn is_told(&self, reason: &str) -> TestResult {
        for (feed, record, id) in [
            ("IncidentFeed", "incident", self.incident),
            ("AlertFeed", "alert", self.alert),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{feed}" ("version", "projectId", "{record}Id",
                       "feedInfoInMarkdown", "{record}FeedEventType", "displayColor")
                   VALUES (1, $1, $2, $3, 'AutoRemediation', '#6366f1')"#
            )))
            .bind(self.id)
            .bind(id)
            .bind(reason)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Keeps `check` with what the monitor's checks did besides: an incident and an alert that all
    /// who read the monitor may read, the changes of their states, and one of its status.
    async fn keep(&self, check: &Value) -> TestResult {
        let status = self
            .goes_down("The check failed", "2026-12-02T10:00:00Z")
            .await?;
        sqlx::query(
            r#"WITH "seen" AS (
                   UPDATE "Alert" SET "monitorId" = $3 WHERE "_id" = $2 RETURNING *
               ), "alert" AS (
                   INSERT INTO "Alert" ("version", "projectId", "title", "currentAlertStateId",
                       "alertSeverityId", "monitorId", "createdStateLog")
                   SELECT 1, "projectId", 'Slow', "currentAlertStateId", "alertSeverityId", $3, $4
                   FROM "seen" RETURNING *
               ), "of alert" AS (
                   INSERT INTO "AlertStateTimeline" ("version", "projectId", "alertId",
                       "alertStateId", "stateChangeLog")
                   SELECT 1, "projectId", "_id", "currentAlertStateId", $4 FROM "alert"
               ), "incident" AS (
                   INSERT INTO "Incident" ("version", "projectId", "title", "slug",
                       "currentIncidentStateId", "incidentSeverityId", "createdStateLog")
                   SELECT 1, "projectId", 'Slow', 'slow-' || "_id", "currentIncidentStateId",
                          "incidentSeverityId", $4
                   FROM "Incident" WHERE "_id" = $1 RETURNING *
               ), "of incident" AS (
                   INSERT INTO "IncidentStateTimeline" ("version", "projectId", "incidentId",
                       "incidentStateId", "stateChangeLog")
                   SELECT 1, "projectId", "_id", "currentIncidentStateId", $4 FROM "incident"
               ), "held" AS (
                   INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
                   SELECT "_id", $3 FROM "incident"
               )
               UPDATE "MonitorStatusTimeline" SET "statusChangeLog" = $4 WHERE "_id" = $5"#,
        )
        .bind(self.incident)
        .bind(self.alert)
        .bind(self.monitor)
        .bind(check)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The checks that are kept with the project's records and changes.
    async fn kept(&self) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "createdStateLog" FROM "Alert"
               WHERE "projectId" = $1 AND "createdStateLog" IS NOT NULL
               UNION ALL
               SELECT "stateChangeLog" FROM "AlertStateTimeline" WHERE "projectId" = $1
               UNION ALL
               SELECT "createdStateLog" FROM "Incident"
               WHERE "projectId" = $1 AND "createdStateLog" IS NOT NULL
               UNION ALL
               SELECT "stateChangeLog" FROM "IncidentStateTimeline" WHERE "projectId" = $1
               UNION ALL
               SELECT "statusChangeLog" FROM "MonitorStatusTimeline" WHERE "projectId" = $1"#,
        )
        .bind(self.id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// A check that opened the incident and found the alert open: by which names, and by which
    /// value of its sentence it says that of the incident.
    fn check(&self, incident: &str, in_sentence: &Value, alert: &str) -> Value {
        json!({ "isOnline": false, "evaluationSummary": { "events": [
            { "type": "criteria-met", "title": "Criteria met: Answer: none" },
            {
                "type": "incident-created", "relatedIncidentId": self.incident,
                "title": format!("Incident created: {incident}"),
                "titleSentence": {
                    "template": "Incident created: {{title}}", "values": { "title": in_sentence },
                },
            },
            {
                "type": "alert-skipped", "relatedAlertId": self.alert,
                "title": format!("Alert already active: {alert}"),
            },
        ] } })
    }

    /// What the feeds of the incident and the alert say, each once.
    async fn feeds(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "projectId" = $1
               UNION SELECT "feedInfoInMarkdown" FROM "AlertFeed" WHERE "projectId" = $1
               ORDER BY 1"#,
        )
        .bind(self.id)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn described(subject: &str) -> String {
    format!("Written from the fix OneUptime AI ran for {subject}, which was verified when it recovered. Turned off until someone reviews each step and turns it on.")
}

/// An event says the incident's root cause, or starts when it was declared: the root cause may
/// have been edited since. The rest of the monitor's history stays.
#[tokio::test]
async fn the_status_of_its_monitors_says_the_number_of_a_private_incident() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (private, open) = (
        Project::new(&pool, true).await?,
        Project::new(&pool, false).await?,
    );
    let mut events = Vec::new();
    for project in [&private, &open] {
        events.push([
            project
                .goes_down(ROOT_CAUSE, "2026-12-01T10:00:03Z")
                .await?,
            project
                .goes_down("What was thought at first", "2026-12-01T10:00:00Z")
                .await?,
            project
                .goes_down("The check failed", "2026-12-02T10:00:00Z")
                .await?,
        ]);
    }
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&pool).await?;
    }
    let number = "Status was changed because Incident INC-7 was created.";
    let [said, declared, another] = events[0];
    assert_eq!(private.event(said).await?, (number.to_string(), false));
    assert_eq!(private.event(declared).await?, (number.to_string(), false));
    let failed = "The check failed".to_string();
    assert_eq!(private.event(another).await?, (failed.clone(), true));
    let cause = |text: &str| format!("**Cause:**\n    {text}");
    assert_eq!(
        private.causes_in_feed().await?,
        [cause(number), cause(number), cause(&failed)]
    );
    let [said, declared, _] = events[1];
    assert_eq!(open.event(said).await?, (ROOT_CAUSE.to_string(), true));
    let first = "What was thought at first".to_string();
    assert_eq!(open.event(declared).await?, (first, true));
    let causes = open.causes_in_feed().await?;
    assert!(!causes.contains(&cause(number)), "{causes:?}");
    Ok(())
}

#[tokio::test]
async fn a_runbook_saved_from_a_private_records_fix_is_named_by_its_number() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (private, open) = (
        Project::new(&pool, true).await?,
        Project::new(&pool, false).await?,
    );
    let (name, again) = (format!("Fix: {TITLE}"), format!("Fix: {TITLE} (2)"));
    let of_incident = described(&format!("incident INC-7 ({TITLE})"));
    let of_alert = described(&format!("alert #8 ({TITLE})"));
    let first = private.saved_fix(&name, false, &of_incident).await?;
    let second = private.saved_fix(&again, false, &of_incident).await?;
    let alerts = private.saved_fix(&name, true, &of_alert).await?;
    let renamed = private
        .saved_fix("Restart the shop", false, "Restarts the shop.")
        .await?;
    let kept = open.saved_fix(&name, false, &of_incident).await?;
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&pool).await?;
    }
    for (runbook, name, subject) in [
        (
            first,
            "Fix: private incident INC-7",
            "private incident INC-7",
        ),
        (
            second,
            "Fix: private incident INC-7 (2)",
            "private incident INC-7",
        ),
        (alerts, "Fix: private alert #8", "private alert #8"),
    ] {
        assert_eq!(
            private.runbook(runbook).await?,
            [
                name.to_string(),
                format!("fix-{runbook}"),
                described(subject),
                name.to_string(),
            ]
        );
    }
    let [name_now, slug, description, run] = private.runbook(renamed).await?;
    assert_eq!(name_now, "Restart the shop");
    assert_eq!(slug, format!("fix-{renamed}"));
    assert_eq!(description, "Restarts the shop.");
    assert_eq!(run, "Restart the shop");
    let [name_now, slug, description, run] = open.runbook(kept).await?;
    assert_eq!([name_now, run], [name.clone(), name]);
    assert!(slug.starts_with("fix-card-data-"), "{slug}");
    assert_eq!(description, of_incident);
    Ok(())
}

#[tokio::test]
async fn why_a_fix_was_held_back_names_no_incident_where_one_is_private() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (private, open) = (
        Project::new(&pool, true).await?,
        Project::new(&pool, false).await?,
    );
    let freeze = "Action blocked during active critical incident freeze";
    let escaped = TITLE.replace('(', "\\(").replace(')', "\\)");
    let blocked =
        |reason: &str| format!("⚡ **Policy gateway blocked AI remediation on x.** {reason}");
    let asks = |reason: &str| {
        format!("⚡ **OneUptime AI is composing a fix for x**. This round asks first because {reason}: nothing runs until you approve the plan, which will appear here shortly.")
    };
    let plan = |reason: &str| {
        json!({ "calls": [
            { "toolName": "restart", "errorMessage": reason },
            { "toolName": "scale", "errorMessage": "Not made \"yet\" (see above)." },
        ] })
    };
    let quoted = r#"The "card" \ service (EU)"#;
    let mut fixes = Vec::new();
    for project in [&private, &open] {
        project
            .is_told(&blocked(&format!("{freeze} \\({escaped}\\).")))
            .await?;
        project
            .is_told(&asks(&format!("{freeze} ({TITLE}).")))
            .await?;
        let fix: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" ("version", "projectId", "incidentId",
                   "status", "executionMode", "mcpToolCallPlan")
               VALUES (1, $1, $2, 'Approved', 'Suggest', $3) RETURNING "_id""#,
        )
        .bind(project.id)
        .bind(project.incident)
        .bind(plan(&format!("{freeze} ({quoted}).")))
        .fetch_one(&pool)
        .await?;
        fixes.push(fix);
    }
    let untouched = open.feeds().await?;
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&pool).await?;
    }
    let reason = format!("{freeze}.");
    let mut said = [blocked(&reason), asks(&reason)];
    said.sort();
    let mut feeds = private.feeds().await?;
    feeds.sort();
    assert_eq!(feeds, said);
    assert_eq!(open.feeds().await?, untouched);
    let plan_of = |fix: Uuid| {
        sqlx::query_scalar::<_, Value>(
            r#"SELECT "mcpToolCallPlan" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(fix)
        .fetch_one(&pool)
    };
    assert_eq!(plan_of(fixes[0]).await?, plan(&reason));
    let whole = plan(&format!("{freeze} ({quoted})."));
    assert_eq!(plan_of(fixes[1]).await?, whole);
    Ok(())
}

#[tokio::test]
async fn a_check_that_is_kept_names_private_records_by_their_numbers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let title = format!("{TITLE}: all of it");
    let mut projects = Vec::new();
    for is_private in [true, false] {
        let project = Project::new(&pool, is_private).await?;
        let stored = project.check(&title, &json!(title), &title);
        project.keep(&stored).await?;
        let expected = if is_private {
            let number = json!({ "template": "{{what}} {{number}}", "values": {
                "what": { "term": "Private Incident", "inSentence": true }, "number": "INC-7",
            } });
            project.check("private incident INC-7", &number, "private alert #8")
        } else {
            stored
        };
        projects.push((project, expected));
    }
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&pool).await?;
    }
    for (project, expected) in projects {
        assert_eq!(project.kept().await?, vec![expected; 5]);
    }
    Ok(())
}

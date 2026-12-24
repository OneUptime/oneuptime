//! The incident and the alert of an Exceptions monitor say which exceptions they are about
//! (#17328): the texts are those of Node's `ExceptionsMonitorTemplateRendering.test.ts`.

use crate::anomalies::Project;
use crate::checks_at_once::clickhouse_that_notes;
use crate::complete_monitoring::{
    build_evaluator_and_store, ids_of_project, seed_monitor, seed_project_fixture,
};
use crate::exceptions::{keep, State};
use chrono::Duration as ChronoDuration;
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::Evaluation;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const STACK_TRACE: &str = "TypeError: Cannot read properties of undefined (reading 'id')
    at Cart.total (/app/src/cart.js:42:17)
    at async Checkout.submit (/app/src/checkout.js:88:5)";

/// The words of a record: its title, its description and its remediation notes.
type Words = (String, String, Option<String>);

/// What a team writes for an incident about new exceptions.
fn about_new_exceptions() -> Value {
    json!({
        "title": "New {{exceptions[0].type}} in {{exceptions[0].serviceName}}: {{exceptions[0].message}}",
        "description": "{{monitorName}} counted {{exceptionCount}} exceptions.\n{{#each exceptions}}\n- **{{type}}** in {{serviceName}} ({{environment}}), {{occurrenceCount}} times: {{message}} [Open]({{url}})\n{{/each}}",
        "remediationNotes": "Start from the stack trace:\n\n```\n{{exceptions[0].stackTrace}}\n```",
    })
}

/// A check of the last five minutes, and a criteria that opens an incident and an alert when one
/// of the conditions counts anything.
fn steps(conditions: &[&str], incident: &Value, alert: &Value) -> Value {
    let filters: Vec<Value> = conditions
        .iter()
        .map(|check_on| json!({ "checkOn": check_on, "filterType": "Greater Than", "value": 0 }))
        .collect();
    let (mut incident, mut alert) = (incident.clone(), alert.clone());
    incident["id"] = json!("incident");
    incident["incidentSeverityId"] = json!("33333333-3333-4333-8333-333333333333");
    alert["id"] = json!("alert");
    alert["alertSeverityId"] = json!("44444444-4444-4444-8444-444444444444");
    json!({ "_type": "MonitorSteps", "value": {
        "defaultMonitorStatusId": "11111111-1111-4111-8111-111111111111",
        "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "step",
            "exceptionMonitor": { "lastXSecondsOfExceptions": 300 },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [{ "_type": "MonitorCriteriaInstance", "value": {
                    "id": "exceptions", "name": "Exceptions", "filterCondition": "Any",
                    "filters": filters,
                    "createIncidents": true, "incidents": [incident],
                    "createAlerts": true, "alerts": [alert],
                } }],
            } },
        } }],
    } })
}

/// The words of what a check opened, the incident's and the alert's, without the marks that keep
/// a reported text from being read as Markdown.
async fn words_of(pool: &PgPool, opened: &Evaluation) -> TestResult<[Words; 2]> {
    let mut words = Vec::new();
    for (table, ids) in [
        ("Incident", &opened.incidents_opened),
        ("Alert", &opened.alerts_opened),
    ] {
        let statement = format!(
            r#"SELECT "title", replace("description", U&'\2060', ''),
                      replace("remediationNotes", U&'\2060', '')
               FROM "{table}" WHERE "_id" = ANY($1)"#
        );
        let of_kind: Words = sqlx::query_as(sqlx::AssertSqlSafe(statement))
            .bind(ids)
            .fetch_one(pool)
            .await?;
        words.push(of_kind);
    }
    words
        .try_into()
        .map_err(|_| "one incident and one alert".into())
}

/// An exception as the pages show it.
async fn describe(
    project: &Project,
    id: Uuid,
    [kind, message, stack_trace, environment]: [&str; 4],
) -> TestResult {
    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "exceptionType" = $2, "message" = $3, "stackTrace" = $4, "environment" = $5
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(kind)
    .bind(message)
    .bind(stack_trace)
    .bind(environment)
    .execute(&project.pool)
    .await?;
    Ok(())
}

/// `times` in the last minutes, the last of them in `environment` and the others in "staging".
fn happened(
    project: &Project,
    (of_project, service, fingerprint): (Uuid, Uuid, &str),
    times: i64,
    environment: &str,
) -> Vec<Value> {
    let happened = |number: i64| {
        let at = project.now - ChronoDuration::minutes(2) - ChronoDuration::seconds(number);
        let environment = if number == 0 { environment } else { "staging" };
        let fields = json!({
            "projectId": of_project.to_string(), "fingerprint": fingerprint,
            "exceptionType": "TypeError", "environment": environment,
        });
        project.row(service, "time", at, fields)
    };
    (0..times).map(happened).collect()
}

/// A project whose checkout has a new exception, an old one that happens more often, one that is
/// resolved and happens most, and one merged into the old one. Another project has the new
/// exception's fingerprint.
struct Checkout {
    project: Project,
    new: Uuid,
    old: Uuid,
}

impl Checkout {
    async fn open() -> TestResult<Option<Self>> {
        let Some(project) = Project::open().await? else {
            return Ok(None);
        };
        let (of_us, checkout) = (project.seeded.project_id, Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'checkout-api', 'checkout-api')"#,
        )
        .bind(checkout)
        .bind(of_us)
        .execute(&project.pool)
        .await?;
        let is_new = State {
            is_new: true,
            ..State::default()
        };
        let is_resolved = State {
            is_resolved: true,
            ..State::default()
        };
        let new = keep(&project, (checkout, "type-error"), is_new, None).await?;
        let of_new = "Cannot read properties of undefined (reading 'id')";
        describe(&project, new, ["TypeError", of_new, STACK_TRACE, ""]).await?;
        let old = keep(&project, (checkout, "timeout"), State::default(), None).await?;
        let of_old = ["TimeoutError", "upstream timed out", "", "production"];
        describe(&project, old, of_old).await?;
        keep(&project, (checkout, "merged"), State::default(), Some(old)).await?;
        keep(&project, (checkout, "resolved"), is_resolved, None).await?;

        // The same fingerprint in another project, where it is another exception.
        let of_others = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Others', 'others')"#,
        )
        .bind(of_others)
        .execute(&project.pool)
        .await?;
        let theirs = keep(&project, (Uuid::new_v4(), "type-error"), is_new, None).await?;
        sqlx::query(
            r#"UPDATE "TelemetryException"
               SET "projectId" = $2, "message" = 'of the others' WHERE "_id" = $1"#,
        )
        .bind(theirs)
        .bind(of_others)
        .execute(&project.pool)
        .await?;

        let mut rows = Vec::new();
        for (of_project, fingerprint, times, environment) in [
            (of_us, "type-error", 3, "production"),
            (of_us, "timeout", 5, ""),
            (of_us, "merged", 2, ""),
            (of_us, "resolved", 9, "production"),
            (of_others, "type-error", 20, "production"),
        ] {
            let of = (of_project, checkout, fingerprint);
            rows.extend(happened(&project, of, times, environment));
        }
        project.insert("ExceptionItemV3", &rows).await?;
        Ok(Some(Self { project, new, old }))
    }

    /// The words of what a new monitor opens, the incident's and the alert's.
    async fn words(
        &self,
        conditions: &[&str],
        incident: &Value,
        alert: &Value,
    ) -> TestResult<[Words; 2]> {
        let project = &self.project;
        let steps = ids_of_project(&project.seeded, &steps(conditions, incident, alert))?;
        let monitor = project.monitor_with_steps(monitor_type::EXCEPTIONS, steps);
        let opened = project.judge(monitor.await?, project.now).await?;
        words_of(&project.pool, &opened).await
    }

    fn page_of(&self, exception: Uuid) -> String {
        let project = self.project.seeded.project_id;
        format!("http://localhost/dashboard/{project}/exceptions/{exception}")
    }
}

#[tokio::test]
async fn an_incident_and_an_alert_say_which_exception_is_new() -> TestResult {
    let Some(checkout) = Checkout::open().await? else {
        return Ok(());
    };
    let alert = json!({
        "title": "{{exceptions[0].type}}: {{exceptions[0].message}}",
        "description": "{{exceptions[0].url}}",
    });
    // Also when the criteria counts the old ones too.
    for conditions in [
        &["New Exceptions"][..],
        &["Exception Count", "New Exceptions"],
    ] {
        let [incident, alert] = checkout
            .words(conditions, &about_new_exceptions(), &alert)
            .await?;
        let (title, description, notes) = incident;
        assert_eq!(
            title,
            "New TypeError in checkout-api: Cannot read properties of undefined (reading 'id')"
        );
        let page = checkout.page_of(checkout.new);
        assert_eq!(
            description,
            format!(
                "Mon Exceptions counted 10 exceptions.\n\n- **TypeError** in checkout-api (production), 3 times: Cannot read properties of undefined (reading 'id') [Open]({page})\n"
            )
        );
        let notes = notes.ok_or("the notes")?;
        assert_eq!(
            notes,
            format!("Start from the stack trace:\n\n```\n{STACK_TRACE}\n```")
        );
        let (title, description, notes) = alert;
        assert_eq!(
            title,
            "TypeError: Cannot read properties of undefined (reading 'id')"
        );
        assert_eq!((description, notes), (page, None));
    }
    Ok(())
}

/// What the monitor counted, the most frequent first. What was merged into an exception counts
/// for it, and one that is resolved is not listed, however often it happens.
#[tokio::test]
async fn a_criteria_on_the_count_lists_what_happens_most() -> TestResult {
    let Some(checkout) = Checkout::open().await? else {
        return Ok(());
    };
    let incident = json!({
        "title": "{{exceptionCount}} exceptions, most of all {{exceptions[0].type}}",
        "description": "{{#each exceptions}}{{occurrenceCount}}× {{type}} ({{environment}}): {{message}}\n{{/each}}",
        "remediationNotes": "{{exceptions[1].url}}{{exceptions[2].url}}",
    });
    let alert = json!({ "title": "{{exceptions[1].type}}", "description": "{{exceptions}}" });
    // Nothing came back, so a criteria on that too was met by the count alone.
    for conditions in [
        &["Exception Count"][..],
        &["Exception Count", "Regressed Exceptions"],
    ] {
        let [incident, alert] = checkout.words(conditions, &incident, &alert).await?;
        let (title, description, notes) = incident;
        assert_eq!(title, "10 exceptions, most of all TimeoutError");
        // The last time they happened said no environment: the exception's own is told.
        assert_eq!(
            description,
            "7× TimeoutError (production): upstream timed out\n3× TypeError (production): Cannot read properties of undefined (reading 'id')\n"
        );
        let page = checkout.page_of(checkout.new);
        assert_eq!(notes, Some(format!("{page}{{{{exceptions[2].url}}}}")));
        let (title, all, _) = alert;
        assert_eq!(title, "TypeError");
        let all: Vec<Value> = serde_json::from_str(&all)?;
        let pages: Vec<&Value> = all.iter().map(|exception| &exception["url"]).collect();
        assert_eq!(pages, [&checkout.page_of(checkout.old), &page]);
    }
    Ok(())
}

/// The exceptions are read when a record opens whose texts name them, once for all the records of
/// a check, and an outage of ClickHouse in that moment keeps no record from opening.
#[tokio::test]
async fn the_exceptions_are_read_only_for_a_record_that_names_them() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let named = about_new_exceptions();
    let unnamed = json!({
        "title": "{{exceptionCount}} exceptions", "description": "exceptions[0].type",
    });
    let (ok, down) = ("200 OK", "500 Internal Server Error");
    for (status, incident, alert, title, reads) in [
        (ok, &unnamed, &unnamed, "3 exceptions", 0),
        (ok, &named, &named, "New {{exceptions[0].type}} in {{exceptions[0].serviceName}}: {{exceptions[0].message}}", 1),
        (ok, &unnamed, &named, "3 exceptions", 1),
        (down, &named, &unnamed, "New {{exceptions[0].type}} in {{exceptions[0].serviceName}}: {{exceptions[0].message}}", 1),
    ] {
        // It knows of no exception any more.
        let (clickhouse, asked) =
            clickhouse_that_notes(Duration::from_millis(50), status, "").await?;
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
        let evaluator = evaluator.with_clickhouse(clickhouse.writing_behind());
        let steps = ids_of_project(&seeded, &steps(&["Exception Count"], incident, alert))?;
        let kind = monitor_type::EXCEPTIONS;
        let monitor = seed_monitor(&pool, &store, &seeded, kind, steps, None, true).await?;
        let check = json!({ "monitorId": monitor, "exceptionCount": 3 });
        let reads_of_exceptions = || {
            let asked = asked.lock();
            let of_exceptions = |asked: &&String| asked.contains("FROM ExceptionItemV3");
            asked.iter().filter(of_exceptions).count()
        };
        let now = chrono::Utc::now();
        let evaluated = evaluator.evaluate_telemetry_response(monitor, Some("step"), &check, now);
        let [of_incident, _] = words_of(&pool, &evaluated.await?).await?;
        assert_eq!(of_incident.0, title);
        assert_eq!(reads_of_exceptions(), reads, "{status}: {title}");
        if status == down {
            // A loop over none writes nothing, and a place in the list stays as it was written.
            assert_eq!(of_incident.1, "Mon Exceptions counted 3 exceptions.\n");
        }

        // Its records are open already: the next check reads nothing more.
        let next = now + ChronoDuration::minutes(1);
        let evaluated = evaluator.evaluate_telemetry_response(monitor, Some("step"), &check, next);
        assert!(evaluated.await?.incidents_opened.is_empty());
        assert_eq!(reads_of_exceptions(), reads, "{status}: {title}, again");
    }
    Ok(())
}

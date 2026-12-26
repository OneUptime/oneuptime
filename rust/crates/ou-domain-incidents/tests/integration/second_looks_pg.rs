//! A new alert on the host of an open incident (#17972), over a real PostgreSQL: from its create
//! to the investigation that looks at the incident once more.

use crate::grouping_rule_episodes_pg::{
    create, execute, on_a_deep_stack, seed, service, ALERT_SEVERITY, INCIDENT_SEVERITY, PROJECT,
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[test]
fn a_new_alert_has_the_incident_on_its_host_looked_at_again() -> TestResult {
    on_a_deep_stack(an_alert_on_the_host_of_an_incident)
}

async fn an_alert_on_the_host_of_an_incident() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let project = Uuid::parse_str(PROJECT)?;
    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = TRUE, "enableAutomaticIncidentInvestigation" = TRUE
            WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let mut hosts = Vec::new();
    for name in ["web-1", "db-1"] {
        let host: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
               VALUES (1, $1, $2, $2, $2) RETURNING "_id""#,
        )
        .bind(project)
        .bind(name)
        .fetch_one(&pool)
        .await?;
        hosts.push(host.to_string());
    }
    let [web, db] = [&hosts[0], &hosts[1]];
    let service = service(&pool, &Arc::default(), &Arc::default())?;

    // An incident on the web host, which OneUptime AI has looked into.
    let incident = json!({
        "projectId": PROJECT,
        "title": "Login is slow",
        "incidentSeverityId": INCIDENT_SEVERITY,
        "hosts": [web],
    });
    let incident = Uuid::parse_str(&create(&service, "Incident", incident).await?)?;
    execute(
        &pool,
        r#"UPDATE "AIRun" SET status = 'Completed', "createdAt" = now() - interval '5 minutes',
                  "startedAt" = now() - interval '5 minutes',
                  "completedAt" = now() - interval '4 minutes'"#,
    )
    .await?;
    execute(
        &pool,
        r#"UPDATE "Incident" SET "createdAt" = now() - interval '5 minutes'"#,
    )
    .await?;

    for (title, host, looks) in [
        ("Disk is full", db, vec![("Completed", None)]),
        (
            "High CPU",
            web,
            vec![("Completed", None), ("Queued", Some("High CPU"))],
        ),
    ] {
        let alert = json!({
            "projectId": PROJECT,
            "title": title,
            "alertSeverityId": ALERT_SEVERITY,
            "hosts": [host],
        });
        create(&service, "Alert", alert).await?;
        let taken: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT run.status, alert.title FROM "AIRun" run
               LEFT JOIN "Alert" alert ON alert."_id" = run."followUpForAlertId"
               WHERE run."triggeredByIncidentId" = $1 ORDER BY run."createdAt""#,
        )
        .bind(incident)
        .fetch_all(&pool)
        .await?;
        let taken: Vec<(&str, Option<&str>)> = taken
            .iter()
            .map(|(status, alert)| (status.as_str(), alert.as_deref()))
            .collect();
        assert_eq!(taken, looks, "{title}");
    }
    Ok(())
}

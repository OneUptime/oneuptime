//! `oneuptime deploy` against the real telemetry ingest (#14472, finding 2): the deploy is
//! filed under the service it names, found or created as Node's ingest found it, and kept;
//! a change that names no service is the project's.

use crate::support::{RealIngest, RealServer, TestResult, INGESTION_KEY, PROJECT_ID};
use chrono::{Duration, Utc};
use ou_cli::{CliExitCode, CliRuntime};
use ou_config::EnvSource;
use serde_json::Value;

/// The change events of the project ClickHouse holds, oldest first, once there are `count`.
async fn change_events(ingest: &RealIngest, count: usize) -> TestResult<Vec<Value>> {
    let sql = format!(
        "SELECT eventType, title, description, primaryEntityType, primaryEntityId, attributes, \
         toUnixTimestamp(retentionDate) - toUnixTimestamp(now()) AS keptForSeconds, \
         formatDateTime(time, '%Y-%m-%dT%H:%i:%SZ', 'UTC') AS at \
         FROM ChangeEventV1 WHERE projectId = '{PROJECT_ID}' ORDER BY time"
    );
    for _ in 0..50 {
        let rows: Vec<Value> = ingest.clickhouse.query_json_rows(&sql).await?;
        if rows.len() >= count {
            return Ok(rows);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err(format!("ClickHouse holds fewer than {count} change events").into())
}

#[tokio::test]
async fn a_deploy_is_recorded_on_the_service_it_names() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let Some(ingest) = server.start_ingest().await? else {
        return Ok(());
    };
    let runtime = CliRuntime::from_process(
        EnvSource::from_pairs([
            ("HOME".to_string(), server.home.path().display().to_string()),
            (
                "ONEUPTIME_TELEMETRY_INGESTION_KEY".to_string(),
                INGESTION_KEY.to_string(),
            ),
        ]),
        false,
    );

    let deploy = server
        .cli_with(
            &[
                "deploy",
                "--service",
                "checkout",
                "--service-version",
                "2.3.1",
                "--commit",
                "abc1234",
                "--environment",
                "production",
                "--url",
                &ingest.url,
            ],
            &runtime,
        )
        .await;
    assert_eq!(deploy.exit_code, CliExitCode::Success, "{deploy:?}");
    assert_eq!(deploy.stdout, "Recorded the deploy of checkout 2.3.1.");

    // A project-wide change an hour ago, given in the machine's own words for the time.
    let an_hour_ago = (Utc::now() - Duration::hours(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let change = server
        .cli_with(
            &[
                "deploy",
                "--type",
                "Config",
                "--title",
                "Raise the pool size",
                "--description",
                "From 10 to 20.",
                "--time",
                &an_hour_ago,
                "--url",
                &ingest.url,
            ],
            &runtime,
        )
        .await;
    assert_eq!(change.exit_code, CliExitCode::Success, "{change:?}");
    assert_eq!(
        change.stdout,
        "Recorded the Config change \"Raise the pool size\"."
    );

    // The service the deploy named is the project's, created by the ingest as Node's was.
    let services = server
        .texts(
            r#"SELECT "_id"::text FROM "Service" WHERE "projectId" = $1::uuid AND "name" = 'checkout'"#,
            PROJECT_ID,
        )
        .await?;
    assert_eq!(services.len(), 1, "{services:?}");

    let rows = change_events(&ingest, 2).await?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let (config, deploy) = (&rows[0], &rows[1]);

    assert_eq!(config["eventType"], "config");
    assert_eq!(config["title"], "Raise the pool size");
    assert_eq!(config["description"], "From 10 to 20.");
    assert_eq!(config["primaryEntityId"], Value::Null);
    assert_eq!(config["at"], Value::String(an_hour_ago));
    // A project-wide marker is kept a year.
    let kept = config["keptForSeconds"].as_i64().ok_or("keptForSeconds")?;
    assert!(kept > 364 * 86_400, "{kept}");

    assert_eq!(deploy["eventType"], "deployment");
    assert_eq!(deploy["title"], "Deploy 2.3.1");
    assert_eq!(deploy["primaryEntityType"], "Service");
    assert_eq!(
        deploy["primaryEntityId"],
        Value::String(services[0].clone())
    );
    assert_eq!(deploy["attributes"]["service.version"], "2.3.1");
    assert_eq!(deploy["attributes"]["vcs.ref.head.revision"], "abc1234");
    assert_eq!(
        deploy["attributes"]["deployment.environment.name"],
        "production"
    );
    assert_eq!(deploy["attributes"]["oneuptime.change.source"], "api");
    // Kept as long as the service's metrics: the project's default, past today.
    let kept = deploy["keptForSeconds"].as_i64().ok_or("keptForSeconds")?;
    assert!(kept > 86_400, "{kept}");
    Ok(())
}

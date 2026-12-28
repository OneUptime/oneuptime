//! A fix for an incident or alert that is about no monitor is judged by the services and SLOs
//! it names: their spans and exceptions in ClickHouse, and what the SLO's evaluation wrote,
//! before the fix and since.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_ai::auto_remediation::verifier::{verify_remediations, VerificationReport};
use ou_ai::{evaluate_rules_for_alert, HttpClickHouseQueryClient};
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_ch::ClickHouseClient;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{TestResult, World};

/// The telemetry store, on a ClickHouse database of the test's own.
pub(crate) struct Telemetry {
    // Dropped with the test, and its database with it.
    _database: TestClickHouseDatabase,
    client: ClickHouseClient,
}

impl Telemetry {
    /// The store `world`'s fixes are judged by, or none where the test has no ClickHouse.
    pub(crate) async fn of(world: &mut World) -> TestResult<Option<Self>> {
        let Some((database, client)) = fresh_clickhouse().await? else {
            return Ok(None);
        };
        let server = database.server();
        let reader = HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            database.database(),
        )?;
        world.services = world
            .services
            .clone()
            .with_clickhouse(Some(Arc::new(reader)));
        Ok(Some(Self {
            _database: database,
            client,
        }))
    }

    pub(crate) async fn insert(&self, table: &str, rows: &[Value]) -> TestResult {
        let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
        self.client
            .insert_json_each_row_bytes(table, lines.as_bytes())
            .await?;
        Ok(())
    }

    /// `count` spans of `service` in `project`, over the minute that starts at `at`: the first
    /// `errors` of them failed.
    pub(crate) async fn spans(
        &self,
        (project, service): (Uuid, Uuid),
        at: DateTime<Utc>,
        count: i64,
        errors: i64,
    ) -> TestResult {
        let rows: Vec<Value> = (0..count)
            .map(|index| {
                let start = at + Duration::milliseconds(index * 500);
                let end = start + Duration::milliseconds(40);
                let nanos = |at: DateTime<Utc>| at.timestamp_nanos_opt().unwrap_or_default();
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": project.to_string(),
                    "primaryEntityId": service.to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "startTime": precise(start),
                    "endTime": precise(end),
                    "startTimeUnixNano": nanos(start),
                    "endTimeUnixNano": nanos(end),
                    "durationUnixNano": 40_000_000,
                    "traceId": Uuid::new_v4().simple().to_string(),
                    "spanId": format!("{index:016x}"),
                    "statusCode": if index < errors { 2 } else { 1 },
                    "name": "POST /checkout",
                    "kind": "SPAN_KIND_SERVER",
                    "isRootSpan": true,
                    "attributes": {},
                    "retentionDate": to_the_second(start + Duration::days(15)),
                    "createdAt": to_the_second(start)
                })
            })
            .collect();
        self.insert("SpanItemV3Local", &rows).await
    }
}

fn precise(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

pub(crate) fn to_the_second(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

async fn sweep(world: &World, now: DateTime<Utc>) -> TestResult<VerificationReport> {
    Ok(verify_remediations(&world.services, now, &|| true).await?)
}

/// The service the alert names.
async fn service_of_the_alert(world: &World) -> TestResult<Uuid> {
    let service_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug)
           VALUES (1, $1, 'checkout', 'checkout') RETURNING "_id""#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    sqlx::query(r#"INSERT INTO "AlertService" ("alertId", "serviceId") VALUES ($1, $2)"#)
        .bind(world.alert_id)
        .bind(service_id)
        .execute(&world.pool)
        .await?;
    Ok(service_id)
}

/// The alert's fix: a runbook its rule ran without asking, that ended at `ended` after 30
/// seconds. The alert is resolved once it helped.
async fn fixed(world: &World, ended: DateTime<Utc>) -> TestResult<Uuid> {
    let runbook = world.runbook("Restart checkout").await?;
    world
        .runbook_rule("Alert", "Checkout errors", runbook, true)
        .await?;
    let made = evaluate_rules_for_alert(&world.pool, world.project_id, world.alert_id).await?;
    let [fix_id] = made.suggestion_ids[..] else {
        return Err(format!("one fix was expected: {made:?}").into());
    };
    world.end_runbook(fix_id, "Completed", ended).await?;
    Ok(fix_id)
}

/// What the verification of the fix `id` found: its status and its note.
async fn found(world: &World, id: Uuid) -> TestResult<(Value, String)> {
    let mut fix = world.fix(id).await?;
    let note = fix["verificationNote"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    Ok((fix["verificationStatus"].take(), note))
}

#[tokio::test]
async fn a_service_that_stopped_failing_after_the_fix_resolves_its_alert() -> TestResult {
    let mut world = ou_testkit::or_skip!(World::new().await?);
    let telemetry = ou_testkit::or_skip!(Telemetry::of(&mut world).await?);
    let service = (world.project_id, service_of_the_alert(&world).await?);
    let now = Utc::now();
    let ended = now - Duration::minutes(6);
    let fix_id = fixed(&world, ended).await?;
    telemetry
        .spans(service, ended - Duration::minutes(8), 60, 30)
        .await?;

    // Too little was seen of it since: nothing is said, and the fix is still watched.
    telemetry
        .spans(service, ended + Duration::minutes(1), 5, 0)
        .await?;
    assert_eq!(sweep(&world, now).await?.waiting, 1);

    telemetry
        .spans(service, ended + Duration::minutes(3), 60, 0)
        .await?;
    // Another project's service of the same id fails: it is none of this one's.
    telemetry
        .spans(
            (Uuid::new_v4(), service.1),
            ended + Duration::minutes(3),
            60,
            60,
        )
        .await?;
    assert_eq!(sweep(&world, now).await?.verified, 1);

    assert_eq!(
        found(&world, fix_id).await?,
        (
            json!("Verified"),
            "Runbook \"Restart checkout\" completed and recovery was verified within the verification window. Service telemetry recovered: service \"checkout\" (span error rate dropped from 50.0% to 0.0%).".to_string()
        )
    );
    let root_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT t."rootCause" FROM "AlertStateTimeline" t
           INNER JOIN "AlertState" s ON s."_id" = t."alertStateId"
           WHERE t."alertId" = $1 AND s."isResolvedState""#,
    )
    .bind(world.alert_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(
        root_cause.as_deref(),
        Some("Auto-resolved by auto-remediation: runbook \"Restart checkout\" (rule \"Checkout errors\") completed and the service telemetry recovered within the verification window.")
    );
    Ok(())
}

#[tokio::test]
async fn a_service_that_still_fails_when_the_window_ends_was_not_fixed() -> TestResult {
    let mut world = ou_testkit::or_skip!(World::new().await?);
    let telemetry = ou_testkit::or_skip!(Telemetry::of(&mut world).await?);
    let service = (world.project_id, service_of_the_alert(&world).await?);
    let now = Utc::now();
    let ended = now - Duration::minutes(6);
    let fix_id = fixed(&world, ended).await?;
    telemetry
        .spans(service, ended - Duration::minutes(8), 60, 30)
        .await?;
    telemetry
        .spans(service, ended + Duration::minutes(3), 60, 24)
        .await?;

    assert_eq!(sweep(&world, now).await?.waiting, 1);
    assert_eq!(sweep(&world, now + Duration::minutes(21)).await?.failed, 1);
    assert_eq!(
        found(&world, fix_id).await?,
        (
            json!("Failed"),
            "Runbook \"Restart checkout\" completed but the service did not recover within the verification window — Service telemetry has not recovered: service \"checkout\" span error rate remains 40.0% (baseline 50.0%). Escalation continues as normal.".to_string()
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_fix_of_commands_keeps_how_the_service_was_before_it() -> TestResult {
    let mut world = ou_testkit::or_skip!(World::new().await?);
    let telemetry = ou_testkit::or_skip!(Telemetry::of(&mut world).await?);
    let service = (world.project_id, service_of_the_alert(&world).await?);
    let now = Utc::now();
    let started = now - Duration::minutes(5);
    telemetry
        .spans(service, started - Duration::minutes(8), 60, 30)
        .await?;
    let fix_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "alertId", "status",
               "executionMode", "suggestionType", "commandPlan", "verificationStatus",
               "verificationWindowMinutes", "verificationDeadlineAt")
           VALUES (1, $1, $2, 'AutoExecuted', 'FullAuto', 'CommandPlan', $3, 'Pending', 20,
                   now() + interval '15 minutes')
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.alert_id)
    .bind(json!({
        "executionStatus": "Completed",
        "executionStartedAt": started.to_rfc3339(),
        "executionCompletedAt": (started + Duration::seconds(20)).to_rfc3339(),
        "commands": [{
            "sequence": 1,
            "stepType": "Bash",
            "runnerId": "8f0f2c55-3c22-4a5e-8f0e-6a5a1f2b3c4d",
            "command": "systemctl restart checkout",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true
        }]
    }))
    .fetch_one(&world.pool)
    .await?;

    assert_eq!(sweep(&world, now).await?.waiting, 1);
    let kept = world.fix(fix_id).await?["commandPlan"]["telemetryVerificationBaseline"].take();
    assert_eq!(kept["preWindowMinutes"], json!(15.0));
    assert_eq!(kept["services"][0]["serviceName"], json!("checkout"));
    assert_eq!(kept["services"][0]["spanCount"], json!(60));
    assert_eq!(kept["services"][0]["errorSpanCount"], json!(30));

    // What arrives late from before the fix does not change what it is compared with.
    telemetry
        .spans(service, started - Duration::minutes(4), 100, 0)
        .await?;
    telemetry
        .spans(service, started + Duration::minutes(2), 60, 0)
        .await?;
    assert_eq!(sweep(&world, now).await?.verified, 1);
    assert_eq!(
        found(&world, fix_id).await?.1,
        "The AI command remediation completed and recovery was verified within the verification window. Service telemetry recovered: service \"checkout\" (span error rate dropped from 50.0% to 0.0%)."
    );
    Ok(())
}

#[tokio::test]
async fn an_slo_that_stopped_burning_after_the_fix_says_it_helped() -> TestResult {
    let mut world = ou_testkit::or_skip!(World::new().await?);
    let telemetry = ou_testkit::or_skip!(Telemetry::of(&mut world).await?);
    let now = Utc::now();
    let ended = now - Duration::minutes(6);
    // As the SLO's evaluation left it a minute ago: its rule raised an alert before the fix, and
    // resolved it since.
    let slo_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ServiceLevelObjective" (version, "projectId", name, slug,
               "targetPercentage", "isEnabled", "sloStatus", "currentBurnRate",
               "currentSliPercentage", "lastEvaluatedAt")
           VALUES (1, $1, 'Checkout availability', 'checkout-availability', 99.9, TRUE,
                   'Healthy', 0.4, 99.95, $2)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(now - Duration::minutes(1))
    .fetch_one(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" (version, "projectId",
               "serviceLevelObjectiveId", name, "burnRateThreshold", "longWindowInMinutes",
               "shortWindowInMinutes", "isEnabled", "lastAlertCreatedAt", "lastAlertResolvedAt")
           VALUES (1, $1, $2, 'Fast burn', 6, 60, 5, TRUE, $3, $4)"#,
    )
    .bind(world.project_id)
    .bind(slo_id)
    .bind(ended - Duration::minutes(10))
    .bind(ended + Duration::minutes(3))
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertServiceLevelObjective" ("alertId", "serviceLevelObjectiveId")
           VALUES ($1, $2)"#,
    )
    .bind(world.alert_id)
    .bind(slo_id)
    .execute(&world.pool)
    .await?;
    let reading = |at: DateTime<Utc>, rate: f64| {
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": world.project_id.to_string(),
            "sloId": slo_id.to_string(),
            "metricName": "burn.rate",
            "bucketStart": to_the_second(at),
            "value": rate,
            "version": at.timestamp_millis(),
            "createdAt": to_the_second(at)
        })
    };
    telemetry
        .insert(
            "SloHistoryLocal",
            &[
                reading(ended - Duration::minutes(9), 11.0),
                reading(ended - Duration::minutes(4), 14.0),
                reading(ended + Duration::minutes(4), 0.4),
            ],
        )
        .await?;
    let fix_id = fixed(&world, ended).await?;

    assert_eq!(sweep(&world, now).await?.verified, 1);
    assert_eq!(
        found(&world, fix_id).await?.1,
        "Runbook \"Restart checkout\" completed and recovery was verified within the verification window. SLO recovered: SLO \"Checkout availability\" burn rate dropped from 14.0x to 0.4x (threshold 6.0x)."
    );
    Ok(())
}

#[tokio::test]
async fn nothing_to_judge_by_is_never_taken_for_a_recovery() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let now = Utc::now();
    let fix_id = fixed(&world, now - Duration::minutes(6)).await?;
    // The alert names a service, and this server has no telemetry store to ask.
    service_of_the_alert(&world).await?;
    assert_eq!(sweep(&world, now).await?.waiting, 1);
    let said = world.alert_feed().await?.len();
    assert_eq!(sweep(&world, now + Duration::minutes(21)).await?.skipped, 1);
    assert_eq!(
        found(&world, fix_id).await?,
        (
            json!("Skipped"),
            "Could not read telemetry or SLO signals to verify recovery yet.".to_string()
        )
    );

    // It names nothing at all: there is nothing to wait for.
    sqlx::query(r#"DELETE FROM "AlertService""#)
        .execute(&world.pool)
        .await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "verificationStatus" = 'Pending' WHERE "_id" = $1"#,
    )
    .bind(fix_id)
    .execute(&world.pool)
    .await?;
    assert_eq!(sweep(&world, now).await?.skipped, 1);
    assert_eq!(
        found(&world, fix_id).await?.1,
        "There are no monitors, linked services, or SLOs to verify recovery against."
    );
    // Neither is said on the feed.
    assert_eq!(world.alert_feed().await?.len(), said);
    Ok(())
}

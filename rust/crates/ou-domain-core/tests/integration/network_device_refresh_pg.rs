//! Refresh on a network device's page: who is asked to read the device again, and what the page is
//! told (#17613).

use super::network_pages_pg::{ask, server, TestResult, ASKED_AT_MS, PROJECT};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::live_clients::NETWORK_CONTROLLER_READ_QUEUE;
use ou_jobs::PgJobQueue;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A project with a probe and two Meraki connections. Devices are described by the second.
struct World {
    pool: PgPool,
    app: Router,
    token: String,
    probe: Uuid,
    connection: Uuid,
    now: DateTime<Utc>,
}

impl World {
    async fn start(pool: PgPool) -> TestResult<Self> {
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let (app, token) = server(&pool)?;
        let now = DateTime::from_timestamp_millis(i64::try_from(ASKED_AT_MS)?).ok_or("a time")?;
        let [probe, other, connection] = [(); 3].map(|()| Uuid::new_v4());
        let project = Uuid::parse_str(PROJECT)?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', 'acme')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key",
                   "probeVersion")
               VALUES ($1, 1, $2, 'Branch probe', 'branch-probe', 'a-made-up-key', '1.0.0')"#,
        )
        .bind(probe)
        .bind(project)
        .execute(&pool)
        .await?;
        for (id, name, age) in [(other, "Other", 2), (connection, "Acme Retail", 1)] {
            sqlx::query(
                r#"INSERT INTO "NetworkControllerConnection" ("_id", "version", "projectId",
                       "name", "provider", "secrets", "isEnabled", "createdAt")
                   VALUES ($1, 1, $2, $3, 'meraki', '{}', TRUE, now() - $4 * interval '1 day')"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(age)
            .execute(&pool)
            .await?;
        }
        Ok(Self {
            pool,
            app,
            token,
            probe,
            connection,
            now,
        })
    }

    /// A device that its probe polls, last four minutes ago; `but` says what else is so of it.
    async fn device(&self, is_described: bool, but: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let details = is_described.then(|| {
            json!({ "controller": {
                "provider": "meraki",
                "readBy": {
                    "type": "networkController",
                    "id": self.connection,
                    "name": "Acme Retail"
                },
                "readAt": "2026-12-01T11:55:00.000Z",
                "values": { "model": "MS225-48LP" }
            } })
        });
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug",
                   "hostname", "probeId", "discoveredDetails", "lastPolledAt", "nextPollAt")
               VALUES ($1, 1, $2, $3, $3, '10.0.0.2', $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(Uuid::parse_str(PROJECT)?)
        .bind(id.to_string())
        .bind(self.probe)
        .bind(details)
        .bind(self.now - Duration::minutes(4))
        .bind(self.now + Duration::minutes(1))
        .execute(&self.pool)
        .await?;
        if !but.is_empty() {
            self.change(id, but).await?;
        }
        Ok(id)
    }

    async fn change(&self, device: Uuid, change: &str) -> TestResult {
        let update = format!(r#"UPDATE "NetworkDevice" SET {change} WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(update))
            .bind(device)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn refresh(&self, device: Uuid) -> TestResult<(u16, Value)> {
        let route = format!("/network-device/{device}/refresh");
        ask(&self.app, &self.token, &route, &json!({})).await
    }

    /// The connections whose reading was asked for since the last look.
    async fn readings_asked(&self) -> TestResult<Vec<Uuid>> {
        let asked: Vec<String> = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1
               RETURNING "payload" -> 'data' ->> 'connectionId'"#,
        )
        .bind(NETWORK_CONTROLLER_READ_QUEUE)
        .fetch_all(&self.pool)
        .await?;
        asked.iter().map(|id| Ok(Uuid::parse_str(id)?)).collect()
    }

    /// When the device was last asked for, and when its probe takes it next.
    async fn kept(&self, device: Uuid) -> TestResult<(Option<DateTime<Utc>>, DateTime<Utc>)> {
        Ok(sqlx::query_as(
            r#"SELECT "refreshRequestedAt", "nextPollAt" FROM "NetworkDevice" WHERE "_id" = $1"#,
        )
        .bind(device)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// `at`, as an answer says it.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[tokio::test]
async fn a_refresh_reads_the_connection_that_describes_the_device() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = World::start(pool).await?;
    let first_in_line = DateTime::<Utc>::UNIX_EPOCH;
    let described = w.device(true, "").await?;
    let (status, answer) = w.refresh(described).await?;
    let asked_at = iso(w.now);
    assert_eq!(
        (status, answer),
        (
            200,
            json!({
                "requestedAt": asked_at, "isProbeReading": true, "probeName": "Branch probe",
                "isControllerReading": true, "controllerName": "Acme Retail",
                "wasAlreadyRequested": false
            })
        )
    );
    assert_eq!(w.readings_asked().await?, [w.connection]);
    assert_eq!(w.kept(described).await?, (Some(w.now), first_in_line));

    // Its serial number does not say that a connection knows the device.
    let unknown = w
        .device(false, r#""serialNumber" = 'Q2XX-0000-0001'"#)
        .await?;
    let (status, answer) = w.refresh(unknown).await?;
    assert_eq!(
        (status, answer),
        (
            200,
            json!({
                "requestedAt": asked_at, "isProbeReading": true, "probeName": "Branch probe",
                "isControllerReading": false, "wasAlreadyRequested": false
            })
        )
    );
    assert!(w.readings_asked().await?.is_empty());
    assert_eq!(w.kept(unknown).await?, (Some(w.now), first_in_line));
    Ok(())
}

#[tokio::test]
async fn a_device_that_a_monitor_watches_is_read_by_its_connection() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = World::start(pool).await?;
    let watched = w.device(true, r#""monitoringMethod" = 'Monitor'"#).await?;
    let (_, next_poll) = w.kept(watched).await?;
    let (status, answer) = w.refresh(watched).await?;
    assert_eq!(
        (status, answer),
        (
            200,
            json!({
                "requestedAt": iso(w.now), "isProbeReading": false,
                "isControllerReading": true, "controllerName": "Acme Retail",
                "wasAlreadyRequested": false
            })
        )
    );
    assert_eq!(w.readings_asked().await?, [w.connection]);
    // No place in a probe's queue: no probe polls it.
    assert_eq!(w.kept(watched).await?, (Some(w.now), next_poll));
    Ok(())
}

#[tokio::test]
async fn a_second_click_is_the_first_until_the_device_was_read() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = World::start(pool).await?;
    let before = w.now - Duration::seconds(40);
    let asked = format!(r#""refreshRequestedAt" = '{}'"#, iso(before));
    let device = w.device(true, &asked).await?;
    let (status, answer) = w.refresh(device).await?;
    assert_eq!(
        (status, answer),
        (
            200,
            json!({
                "requestedAt": iso(before), "isProbeReading": true,
                "probeName": "Branch probe", "isControllerReading": true,
                "controllerName": "Acme Retail", "wasAlreadyRequested": true
            })
        )
    );
    assert!(w.readings_asked().await?.is_empty());

    let polled = iso(w.now - Duration::seconds(10));
    w.change(device, &format!(r#""lastPolledAt" = '{polled}'"#))
        .await?;
    let (_, answer) = w.refresh(device).await?;
    assert_eq!(answer["wasAlreadyRequested"], false);
    assert_eq!(answer["requestedAt"], iso(w.now));
    assert_eq!(w.readings_asked().await?, [w.connection]);
    Ok(())
}

#[tokio::test]
async fn a_device_that_nothing_reads_is_refused_with_the_reason() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = World::start(pool).await?;
    let by_monitor = r#""monitoringMethod" = 'Monitor'"#;
    let not_polled = r#""isPollingEnabled" = FALSE"#;
    let without_probe = r#""probeId" = NULL"#;
    let refused = async |is_described: bool, but: &str, reason: &str| -> TestResult {
        let device = w.device(is_described, but).await?;
        let (status, answer) = w.refresh(device).await?;
        let said = answer["message"].as_str().unwrap_or_default();
        assert!(
            status == 400 && said.starts_with(reason),
            "{but}: {status} {answer}"
        );
        assert_eq!(w.kept(device).await?.0, None, "{but}");
        assert!(w.readings_asked().await?.is_empty(), "{but}");
        Ok(())
    };
    refused(false, by_monitor, "This device is checked by its monitor").await?;
    refused(false, not_polled, "Polling is turned off for this device.").await?;
    refused(false, without_probe, "No probe polls this device yet.").await?;
    // The page offered Refresh for the connection's reading: its being off is the reason.
    sqlx::query(r#"UPDATE "NetworkControllerConnection" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(w.connection)
        .execute(&w.pool)
        .await?;
    let off = "The Meraki connection that reads this device is turned off.";
    for but in [by_monitor, not_polled, without_probe] {
        refused(true, but, off).await?;
    }
    // Its probe reads a device without the connection.
    let (_, answer) = w.refresh(w.device(true, "").await?).await?;
    assert_eq!(answer["isProbeReading"], true);
    assert_eq!(answer["isControllerReading"], false);
    Ok(())
}

#[tokio::test]
async fn a_reading_that_cannot_be_asked_for_is_not_promised() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = World::start(pool).await?;
    sqlx::query(r#"DROP TABLE "ou_jobs" CASCADE"#)
        .execute(&w.pool)
        .await?;
    let (status, answer) = w.refresh(w.device(true, "").await?).await?;
    assert_eq!(
        (status, &answer["isControllerReading"]),
        (200, &json!(false))
    );
    assert_eq!(answer["controllerName"], Value::Null);
    let watched = w.device(true, r#""monitoringMethod" = 'Monitor'"#).await?;
    let (status, answer) = w.refresh(watched).await?;
    assert_eq!(
        (status, &answer["message"]),
        (
            400,
            &json!("The Meraki dashboard could not be asked to read this device again just now. Try again in a minute.")
        )
    );
    Ok(())
}

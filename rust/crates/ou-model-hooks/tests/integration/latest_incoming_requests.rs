//! The latest request of an Incoming Request monitor, as the monitor's readers see it, follows the
//! monitor's Keep request content at once, and not from the next request on (Node's
//! `MonitorService.rewriteLatestIncomingRequestForReaders`, #20606).

use ou_db_pg::testing::until_a_statement_waits;
use ou_db_pg::DbError;
use serde_json::{json, Value};
use sqlx::PgConnection;
#[cfg(target_os = "linux")]
use std::sync::Arc;
use uuid::Uuid;

use super::support::{TestResult, World};

const MONITOR: &str = "Monitor";

/// A request as it came: only the server reads it.
fn request(status: &str) -> Value {
    json!({
        "requestMethod": "POST",
        "incomingRequestReceivedAt": "2026-12-01T10:00:00.000Z",
        "requestHeaders": {"content-type": "application/json", "authorization": "Bearer abc.def.ghi"},
        "requestBody": {"status": status, "access_token": "tok_live_1234567890"},
        "requestBodyText": format!(r#"{{"status":"{status}","access_token":"tok_live_1234567890"}}"#),
    })
}

/// What the monitor's evaluation said of it.
fn evaluation(status: &str) -> Value {
    json!({"criteriaResults": [{"criteriaName": "Backup", "message": format!("It is {status}")}]})
}

/// The request as the monitor's readers see it.
fn seen(status: &str, keeps_content: bool) -> Value {
    let mut seen = json!({
        "requestMethod": "POST",
        "incomingRequestReceivedAt": "2026-12-01T10:00:00.000Z",
        "evaluationSummary": evaluation(status),
    });
    if keeps_content {
        seen["requestHeaders"] =
            json!({"content-type": "application/json", "authorization": "[REDACTED]"});
        seen["requestBody"] = json!({"status": status, "access_token": "[REDACTED]"});
    } else {
        seen["isResponseContentOmitted"] = json!(true);
    }
    seen
}

/// Keeps a request as the latest of a monitor that keeps the content, as a request that comes is.
async fn keep(
    connection: &mut PgConnection,
    monitor: Uuid,
    status: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "Monitor"
           SET "incomingMonitorRequest" = $2, "incomingMonitorRequestAsReceived" = $3
           WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .bind(seen(status, true))
    .bind(request(status))
    .execute(connection)
    .await?;
    Ok(())
}

fn keeps_content(keeps: bool) -> Value {
    json!({"keepResponseContent": keeps})
}

impl World {
    /// An Incoming Request monitor that was sent a request.
    async fn add_requested_monitor(&self, sent: &str) -> TestResult<Uuid> {
        let slug = Uuid::new_v4().to_string();
        let status = json!({"name": slug, "slug": slug, "color": "#22c55e", "priority": 1});
        let status = self.insert("MonitorStatus", status).await?;
        let monitor = json!({
            "name": slug, "slug": slug, "monitorType": "Incoming Request",
            "currentMonitorStatusId": status,
        });
        let monitor = self.insert(MONITOR, monitor).await?;
        let mut connection = self.pool.acquire().await?;
        keep(&mut connection, monitor, sent).await?;
        Ok(monitor)
    }

    /// The latest requests of `monitors`, as their readers see them.
    async fn latest(&self, monitors: &[Uuid]) -> TestResult<Vec<Value>> {
        self.stored(MONITOR, "incomingMonitorRequest", monitors)
            .await
    }

    /// The same, as they came.
    async fn as_received(&self, monitors: &[Uuid]) -> TestResult<Vec<Value>> {
        self.stored(MONITOR, "incomingMonitorRequestAsReceived", monitors)
            .await
    }
}

/// Without the content once it is turned off, and with it, its secrets masked, once it is turned on
/// again: of one monitor, and of two in one save.
#[tokio::test]
async fn the_latest_request_follows_keep_request_content() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitors = [
        world.add_requested_monitor("down").await?,
        world.add_requested_monitor("up").await?,
    ];
    let (one, owner, key) = (&monitors[..1], world.as_owner(), world.as_api_key());

    let off = keeps_content(false);
    world.update(MONITOR, &monitors, off, &owner).await?;
    let without = [seen("down", false), seen("up", false)];
    assert_eq!(world.latest(&monitors).await?, without);

    world
        .update(MONITOR, one, keeps_content(true), &key)
        .await?;
    let one_with = [seen("down", true), seen("up", false)];
    assert_eq!(world.latest(&monitors).await?, one_with);

    world
        .update(MONITOR, &monitors, keeps_content(true), &key)
        .await?;
    let with = [seen("down", true), seen("up", true)];
    assert_eq!(world.latest(&monitors).await?, with);

    world
        .update(MONITOR, one, keeps_content(false), &owner)
        .await?;
    let one_without = [seen("down", false), seen("up", true)];
    assert_eq!(world.latest(&monitors).await?, one_without);

    // The server judges the request as it came, whatever its readers see.
    let came = [request("down"), request("up")];
    assert_eq!(world.as_received(&monitors).await?, came);
    Ok(())
}

/// A save that leaves the switch as it stands writes no request, whether it sends the switch or not.
#[tokio::test]
async fn a_save_that_does_not_change_the_switch_writes_no_request() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.add_requested_monitor("up").await?;
    let written_before = [json!({"requestMethod": "PUT"})];
    sqlx::query(r#"UPDATE "Monitor" SET "incomingMonitorRequest" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(&written_before[0])
        .execute(&world.pool)
        .await?;
    for save in [
        keeps_content(true),
        json!({"description": "The nightly backup"}),
    ] {
        world
            .update(MONITOR, &[monitor], save.clone(), &world.as_owner())
            .await?;
        let latest = world.latest(&[monitor]).await?;
        assert_eq!(latest, written_before, "{save}");
    }
    Ok(())
}

/// Where the request cannot be written again the save is refused, and the monitor keeps its switch:
/// it never says that the content is left out while its readers still see it.
#[tokio::test]
async fn a_request_that_cannot_be_written_again_refuses_the_save() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitors = [world.add_requested_monitor("up").await?];
    sqlx::raw_sql(
        r#"CREATE FUNCTION "refuse"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'the disk is full' USING ERRCODE = 'disk_full'; END $$;
           CREATE TRIGGER "refuses" BEFORE UPDATE OF "incomingMonitorRequest" ON "Monitor"
             FOR EACH ROW EXECUTE FUNCTION "refuse"();"#,
    )
    .execute(&world.pool)
    .await?;
    let saved = world
        .update(MONITOR, &monitors, keeps_content(false), &world.as_owner())
        .await;
    assert!(
        matches!(&saved, Err(DbError::ServiceUnavailable(why)) if why.contains("Nothing was changed")),
        "{saved:?}"
    );
    let switch = world.stored(MONITOR, "keepResponseContent", &monitors);
    assert_eq!(switch.await?, [json!(true)]);
    assert_eq!(world.latest(&monitors).await?, [seen("up", true)]);
    Ok(())
}

/// A request that comes while the switch is saved is the one that is shown, and not the one
/// before it.
#[tokio::test]
async fn a_request_that_comes_during_the_save_is_the_latest() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitors = [world.add_requested_monitor("up").await?];
    let mut arrival = world.pool.begin().await?;
    keep(&mut arrival, monitors[0], "down").await?;
    let arrives = async {
        until_a_statement_waits(&world.pool).await?;
        arrival.commit().await?;
        TestResult::Ok(())
    };
    let owner = world.as_owner();
    let save = world.update(MONITOR, &monitors, keeps_content(false), &owner);
    let (saved, arrived) = tokio::join!(save, arrives);
    arrived?;
    assert_eq!(saved?, 1);
    assert_eq!(world.latest(&monitors).await?, [seen("down", false)]);
    assert_eq!(world.as_received(&monitors).await?, [request("down")]);
    Ok(())
}

/// A request may be 50 MB, and is held several times while it is masked. Saves at the same moment
/// do that for one of them, and the others are asked to try again.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn large_requests_are_not_written_again_all_at_once() -> TestResult {
    const MONITORS: usize = 8;
    let world = Arc::new(ou_testkit::or_skip!(World::new().await?));
    for (mebibytes, most) in [(0, usize::MAX), (16, 150)] {
        let mut monitors = Vec::new();
        for _ in 0..MONITORS {
            monitors.push(world.add_requested_monitor("up").await?);
        }
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" =
                   "incomingMonitorRequestAsReceived" ||
                   jsonb_build_object('requestBody', repeat('x', $2))
               WHERE "_id" = ANY($1)"#,
        )
        .bind(&monitors)
        .bind(mebibytes * 1024 * 1024)
        .execute(&world.pool)
        .await?;
        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        let saves = monitors.into_iter().map(|monitor| {
            let world = Arc::clone(&world);
            tokio::spawn(async move {
                let (off, owner) = (keeps_content(false), world.as_owner());
                world.update(MONITOR, &[monitor], off, &owner).await
            })
        });
        let mut saved = 0;
        for save in saves.collect::<Vec<_>>() {
            match save.await? {
                Ok(_) => saved += 1,
                Err(DbError::ServiceUnavailable(why)) => {
                    assert!(why.contains("try again"), "{why}")
                }
                Err(error) => return Err(error.into()),
            }
        }
        let grown = usize::try_from(ou_testkit::most_memory_kb()? - before)? / 1024;
        assert!(grown < most, "{grown} MiB");
        assert!(saved > 0 && (mebibytes > 0 || saved == MONITORS), "{saved}");
    }
    Ok(())
}

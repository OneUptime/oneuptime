//! Which cloud resources nothing is seen of `Cloud:CleanupStaleResources` archives (#18849): those
//! that are gone, and none of an account nobody could read.

use crate::common::{deps, AnyError, TestResult};
use crate::database_cleanup;
use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::resource_rules::testing;
use ou_telemetry::discovery::cloud_account_reads::{put_account_reads, AccountReads};
use serde_json::{json, Map};
use sqlx::PgPool;
use uuid::Uuid;
use Known::{ByMetrics, Listed};

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const WEB: &str = "aaaaaaaa-1111-4222-8333-444444444444";
const DATA: &str = "bbbbbbbb-1111-4222-8333-444444444444";

/// How a resource is known.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Known {
    /// A listing had it when it was last seen.
    Listed,
    /// Only its metrics tell of it.
    ByMetrics,
}

struct Scene<'a> {
    pool: &'a PgPool,
    now: DateTime<Utc>,
}

impl<'a> Scene<'a> {
    async fn new(pool: &'a PgPool) -> Result<Self, AnyError> {
        let sql = format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{PROJECT}', 1, 'Acme', 'acme')"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await?;
        let now = Utc::now();
        Ok(Self { pool, now })
    }

    fn ago(&self, days: i64) -> DateTime<Utc> {
        self.now - Duration::days(days)
    }

    /// What is known of an account whose metrics are read since `since` days ago, and which was
    /// last read, and listed, `last` days ago.
    fn read(&self, since: i64, last: i64) -> AccountReads {
        AccountReads {
            read_since: Some(self.ago(since)),
            read_at: Some(self.ago(last)),
            listed_at: Some(self.ago(last)),
            ..AccountReads::default()
        }
    }

    /// A connection with what its reads can tell of its accounts, last changed `changed` days ago.
    async fn connection(
        &self,
        (is_enabled, changed): (bool, i64),
        accounts: &[(&str, AccountReads)],
    ) -> Result<String, AnyError> {
        let accounts = accounts
            .iter()
            .map(|(account, reads)| (account.to_string(), reads.clone()))
            .collect();
        let mut state = Map::new();
        put_account_reads(&mut state, &accounts)?;
        let row = json!({
            "name": format!("Azure {}", Uuid::new_v4()), "provider": "azure", "secrets": "{}",
            "isEnabled": is_enabled,
            "pullState": state, "updatedAt": self.ago(changed),
        });
        Ok(testing::seed(self.pool, PROJECT, "CloudConnection", row).await?)
    }

    /// The account's own row: found by `connection`, last reached and changed on these days.
    async fn account(
        &self,
        account: &str,
        connection: Option<&str>,
        (reached, changed): (i64, i64),
    ) -> TestResult {
        let row = json!({
            "name": account, "provider": "azure", "accountId": account.to_uppercase(),
            "cloudConnectionId": connection, "lastSeenAt": self.ago(reached),
            "createdAt": self.ago(60), "updatedAt": self.ago(changed),
        });
        testing::seed(self.pool, PROJECT, "CloudAccount", row).await?;
        Ok(())
    }

    /// A resource of `account`, on the rows of `connection`, last seen `seen` days ago.
    async fn resource(
        &self,
        name: &str,
        (connection, account): (Option<&str>, &str),
        (known, seen): (Known, i64),
    ) -> TestResult {
        let seen_at = self.ago(seen);
        let row = json!({
            "name": name, "resourceIdentifier": name, "cloudResourceKind": "resource",
            "cloudProvider": "azure", "cloudAccountId": account, "cloudConnectionId": connection,
            "cloudResourceType": "microsoft.storage/storageaccounts",
            "otelCollectorStatus": "connected", "lastSeenAt": seen_at, "createdAt": self.ago(60),
            "inventoriedAt": (known == Listed).then_some(seen_at),
        });
        testing::seed(self.pool, PROJECT, "CloudResource", row).await?;
        Ok(())
    }

    /// What is archived once the clean-up has run. What it leaves of the silent does not report.
    async fn archived(&self) -> Result<Vec<String>, AnyError> {
        database_cleanup::run(&deps(self.pool), "Cloud:CleanupStaleResources").await?;
        let silent: Vec<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT "otelCollectorStatus" FROM "CloudResource" WHERE "lastSeenAt" < $1"#,
        )
        .bind(self.ago(1))
        .fetch_all(self.pool)
        .await?;
        assert_eq!(silent, ["disconnected"]);
        Ok(sqlx::query_scalar(
            r#"SELECT "name"::text FROM "CloudResource" WHERE "isArchived" ORDER BY "name""#,
        )
        .fetch_all(self.pool)
        .await?)
    }
}

#[tokio::test]
async fn the_resources_of_an_account_that_cannot_be_read_stay() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::new(&pool).await?;
    // Its reads have failed for eight days, as its secret ran out.
    let failing = scene
        .connection((true, 8), &[(WEB, scene.read(40, 8))])
        .await?;
    let web = (Some(failing.as_str()), WEB);
    scene.resource("web-bucket", web, (Listed, 8)).await?;
    scene.resource("web-queue", web, (ByMetrics, 8)).await?;
    // One that has failed since before what its reads can tell was kept.
    let older = scene.connection((true, 30), &[]).await?;
    let older = (Some(older.as_str()), "cccccccc-1111-4222-8333-444444444444");
    scene.resource("older-bucket", older, (Listed, 9)).await?;
    scene.resource("older-queue", older, (ByMetrics, 9)).await?;
    assert_eq!(scene.archived().await?, [""; 0]);

    // One that reads its subscriptions but one, which its app may no longer read.
    let reads = [(WEB, scene.read(40, 0)), (DATA, scene.read(40, 8))];
    let reading = scene.connection((true, 40), &reads).await?;
    let of = |account| (Some(reading.as_str()), account);
    scene.resource("left-bucket", of(DATA), (Listed, 8)).await?;
    scene
        .resource("left-queue", of(DATA), (ByMetrics, 8))
        .await?;
    scene.resource("gone-bucket", of(WEB), (Listed, 8)).await?;
    scene
        .resource("gone-queue", of(WEB), (ByMetrics, 8))
        .await?;
    scene.resource("new-bucket", of(WEB), (Listed, 0)).await?;
    assert_eq!(scene.archived().await?, ["gone-bucket", "gone-queue"]);
    Ok(())
}

#[tokio::test]
async fn a_listed_resource_goes_once_a_listing_does_not_have_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::new(&pool).await?;
    // The account's metrics are read, but it was last listed when the bucket was, or that
    // listing got no answer for its type.
    let not_listed = AccountReads {
        listed_at: Some(scene.ago(8)),
        ..scene.read(40, 0)
    };
    let refused_type = AccountReads {
        types_not_listed: vec!["microsoft.storage/storageaccounts".to_string()],
        ..scene.read(40, 0)
    };
    for (name, reads) in [("not-listed", not_listed), ("refused-type", refused_type)] {
        let connection = scene.connection((true, 40), &[(DATA, reads)]).await?;
        let place = (Some(connection.as_str()), DATA);
        scene.resource(name, place, (Listed, 8)).await?;
        let queue = format!("{name}-queue");
        scene.resource(&queue, place, (ByMetrics, 8)).await?;
    }
    let only_metrics_know = ["not-listed-queue", "refused-type-queue"];
    assert_eq!(scene.archived().await?, only_metrics_know);
    Ok(())
}

#[tokio::test]
async fn what_only_metrics_know_goes_after_the_days_its_account_was_read_or_its_collector_sent(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::new(&pool).await?;
    // Read again for three days, after a pause: four more to go.
    let read = |since| [(WEB, scene.read(since, 0))];
    let again = scene.connection((true, 40), &read(3)).await?;
    let again = (Some(again.as_str()), WEB);
    scene
        .resource("again-queue", again, (ByMetrics, 12))
        .await?;
    let always = scene.connection((true, 40), &read(12)).await?;
    let always = (Some(always.as_str()), WEB);
    scene
        .resource("always-queue", always, (ByMetrics, 12))
        .await?;
    assert_eq!(scene.archived().await?, ["always-queue"]);

    // A collector that stopped with everything it sent, and one that still sends.
    let (stopped, sending) = ((None, DATA), (None, WEB));
    for name in ["stopped-vm", "stopped-queue"] {
        scene.resource(name, stopped, (ByMetrics, 12)).await?;
    }
    scene
        .resource("sent-queue", sending, (ByMetrics, 12))
        .await?;
    scene.resource("sent-vm", sending, (ByMetrics, 0)).await?;
    assert_eq!(scene.archived().await?, ["always-queue", "sent-queue"]);

    // A connection was made for the account of the one that stopped, and reads it since.
    let reads = [(DATA, scene.read(8, 0))];
    let connection = scene.connection((true, 8), &reads).await?;
    scene.account(DATA, Some(&connection), (0, 60)).await?;
    let all = ["always-queue", "sent-queue", "stopped-queue", "stopped-vm"];
    assert_eq!(scene.archived().await?, all);
    Ok(())
}

#[tokio::test]
async fn a_server_that_was_off_archives_nothing_before_it_has_read_the_accounts() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::new(&pool).await?;
    let connection = scene
        .connection((true, 40), &[(WEB, scene.read(40, 12))])
        .await?;
    let web = (Some(connection.as_str()), WEB);
    scene.resource("bucket", web, (Listed, 12)).await?;
    scene.resource("queue", web, (ByMetrics, 12)).await?;
    scene.resource("vm", (None, DATA), (ByMetrics, 12)).await?;
    assert_eq!(scene.archived().await?, [""; 0]);

    // Nor when it has kept when it was off.
    for (from, to) in [(40, 12), (0, 0)] {
        sqlx::query(
            r#"INSERT INTO "InstanceReceivingPeriod" ("version", "startedAt", "lastReceivingAt")
               VALUES (1, $1, $2)"#,
        )
        .bind(scene.ago(from) - Duration::minutes(5))
        .bind(scene.ago(to))
        .execute(&pool)
        .await?;
    }
    assert_eq!(scene.archived().await?, [""; 0]);
    Ok(())
}

#[tokio::test]
async fn the_resources_of_a_connection_that_is_gone_or_off_are_archived_after_the_days(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::new(&pool).await?;
    let account = |number: i64| format!("{number:08}-1111-4222-8333-444444444444");
    // Turned off, or deleted, eight days ago and two days ago; nothing was seen for eight days.
    let mut number = 0;
    for changed in [8, 2] {
        for is_deleted in [false, true] {
            number += 1;
            let account = account(number);
            let reads = [(account.as_str(), scene.read(40, 8))];
            let connection = if is_deleted {
                None
            } else {
                Some(scene.connection((false, changed), &reads).await?)
            };
            scene.account(&account, None, (8, changed)).await?;
            let place = (connection.as_deref(), account.as_str());
            let name = |known: &str| {
                let what = if is_deleted { "deleted" } else { "off" };
                format!("{what}-{changed}-{known}")
            };
            scene.resource(&name("bucket"), place, (Listed, 8)).await?;
            scene
                .resource(&name("queue"), place, (ByMetrics, 8))
                .await?;
        }
    }
    // An account taken out of a connection that reads its others.
    let taken_out = |days| AccountReads {
        left_at: Some(scene.ago(days)),
        ..scene.read(40, 8)
    };
    let reads = [(WEB, taken_out(8)), (DATA, taken_out(2))];
    let connection = scene.connection((true, 2), &reads).await?;
    for (name, account) in [("out-8", WEB), ("out-2", DATA)] {
        let place = (Some(connection.as_str()), account);
        scene.resource(name, place, (Listed, 8)).await?;
    }
    let gone = [
        "deleted-8-bucket",
        "deleted-8-queue",
        "off-8-bucket",
        "off-8-queue",
        "out-8",
    ];
    assert_eq!(scene.archived().await?, gone);
    Ok(())
}

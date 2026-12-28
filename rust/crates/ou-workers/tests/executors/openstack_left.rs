//! What `OpenStack:CleanupStaleResources` takes away of a service that left its cloud and of a
//! machine that is no longer watched. What the cloud's agent sends is written as the ingest
//! writes it, and the job runs on those rows.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_telemetry::inventory::openstack::{CloudSnapshot, OpenStackInventory};
use ou_telemetry::inventory::snapshot::Reading;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

const ONE: &str = "RegionOne";
const TWO: &str = "RegionTwo";
const DAY: i64 = 24 * 60;

/// A metric, its value and its labels.
type Series<'a> = (&'a str, f64, &'a [(&'a str, &'a str)]);

/// A cloud with one agent, which reads two regions.
struct Agent {
    pool: PgPool,
    project: Uuid,
    cloud: Uuid,
    now: DateTime<Utc>,
}

impl Agent {
    async fn of_a_new_cloud(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Clouds', $1) RETURNING _id"#,
        )
        .bind(Uuid::new_v4().to_string())
        .fetch_one(pool)
        .await?;
        let cloud: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "OpenStackCloud"
               (version, "projectId", name, slug, "otelCollectorStatus", "lastSeenAt")
               VALUES (1, $1, 'lab', $2, 'connected', now()) RETURNING _id"#,
        )
        .bind(project)
        .bind(Uuid::new_v4().to_string())
        .fetch_one(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            project,
            cloud,
            now: Utc::now(),
        })
    }

    /// What it read in `region` so many minutes ago.
    async fn says(&self, minutes_ago: i64, region: &str, series: &[Series<'_>]) {
        let mut snapshot = CloudSnapshot::default();
        for (metric, value, labels) in series {
            let labels: Vec<KeyValue> = labels
                .iter()
                .chain(&[("openstack.region.name", region)])
                .map(|(key, value)| KeyValue {
                    key: (*key).to_string(),
                    value: AnyValue::String((*value).to_string()),
                })
                .collect();
            snapshot.observe(&Reading {
                scope: "",
                metric,
                value: *value,
                observed_at: self.now - Duration::minutes(minutes_ago),
                is_stale: false,
                labels: &labels,
            });
        }
        let clouds = BTreeMap::from([(self.cloud.to_string(), snapshot)]);
        OpenStackInventory { clouds }
            .flush(&self.pool, &self.project.to_string())
            .await;
    }

    /// Nova answers, with one instance.
    async fn nova(&self, minutes_ago: i64, region: &str) {
        let instance = format!("instance-{region}");
        let up = ("openstack_nova_up", 1.0, &[][..]);
        let labels = [("uuid", instance.as_str()), ("status", "ACTIVE")];
        let status = ("openstack_nova_server_status", 0.0, &labels[..]);
        self.says(minutes_ago, region, &[up, status]).await;
    }

    /// Keystone answers.
    async fn keystone(&self, minutes_ago: i64, region: &str) {
        self.says(minutes_ago, region, &[("openstack_identity_up", 1.0, &[])])
            .await;
    }

    /// Heat answers, with one stack and one engine.
    async fn heat(&self, minutes_ago: i64, region: &str) {
        let stack = format!("stack-{region}");
        let scrape = [("openstack_service", "orchestration")];
        self.says(
            minutes_ago,
            region,
            &[
                ("up", 1.0, &scrape),
                ("scrape_samples_scraped", 40.0, &scrape),
                ("openstack_heat_up", 1.0, &[]),
                (
                    "openstack_heat_stack_status",
                    5.0,
                    &[("id", &stack), ("status", "CREATE_COMPLETE")],
                ),
                (
                    "openstack_heat_agent_state",
                    1.0,
                    &[("hostname", "ctl1"), ("service", "heat-engine")],
                ),
            ],
        )
        .await;
    }

    /// The exporter answers with nothing of Heat: Keystone's catalog has none, or Keystone
    /// can't be logged in to.
    async fn nothing_of_heat(&self, minutes_ago: i64, region: &str) {
        let scrape = [("openstack_service", "orchestration")];
        self.says(
            minutes_ago,
            region,
            &[
                ("up", 1.0, &scrape),
                ("scrape_samples_scraped", 0.0, &scrape),
            ],
        )
        .await;
    }

    /// Ironic answers, with one node and one conductor.
    async fn ironic(&self, minutes_ago: i64, region: &str) {
        let node = format!("node-{region}");
        self.says(
            minutes_ago,
            region,
            &[
                ("openstack_ironic_up", 1.0, &[]),
                (
                    "openstack_ironic_node",
                    1.0,
                    &[("id", &node), ("provision_state", "active")],
                ),
                (
                    "openstack_ironic_agent_state",
                    1.0,
                    &[("hostname", "ctl1"), ("service", "ironic-conductor")],
                ),
            ],
        )
        .await;
    }

    /// Whether the RabbitMQ of `host` answers its exporter.
    async fn rabbitmq(&self, minutes_ago: i64, host: &str, is_up: bool) {
        let labels = [
            ("openstack_dependency", "rabbitmq"),
            ("openstack_exporter_host", host),
        ];
        let up = ("up", f64::from(u8::from(is_up)), &labels[..]);
        self.says(minutes_ago, ONE, &[up]).await;
    }

    /// What the cloud's pages list in `region` once the job has run.
    async fn listed_after_a_sweep(
        &self,
        region: &str,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let (deps, _cache) = deps(&self.pool, Vec::new());
        run_job(
            &deps,
            "OpenStack:CleanupStaleResources",
            JobDeadline::none(),
        )
        .await?;
        let mut listed: Vec<String> = sqlx::query_scalar(
            r#"SELECT "kind" || ' ' || COALESCE("name", "externalId") FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "regionName" = $2"#,
        )
        .bind(self.cloud)
        .bind(region)
        .fetch_all(&self.pool)
        .await?;
        listed.sort();
        Ok(listed)
    }
}

/// A region with Nova and Heat, as the pages list it.
fn with_heat(region: &str) -> Vec<String> {
    let mut listed = without_heat(region);
    listed.extend([
        "Api orchestration".to_string(),
        "Service heat-engine".to_string(),
        format!("Stack stack-{region}"),
    ]);
    listed.sort();
    listed
}

fn without_heat(region: &str) -> Vec<String> {
    vec![
        "Api compute".to_string(),
        format!("Instance instance-{region}"),
    ]
}

#[tokio::test]
async fn a_service_that_left_one_region_goes_with_all_it_had_there() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let agent = Agent::of_a_new_cloud(&pool).await?;
    for region in [ONE, TWO] {
        agent.nova(40, region).await;
        agent.heat(40, region).await;
    }
    for at in [35, 30, 25] {
        agent.nothing_of_heat(at, ONE).await;
        agent.heat(at, TWO).await;
        for region in [ONE, TWO] {
            agent.nova(at - 2, region).await;
        }
    }
    assert_eq!(
        agent.listed_after_a_sweep(ONE).await?,
        with_heat(ONE),
        "an answer that was empty for less than 15 minutes may be a Keystone that restarts"
    );

    agent.nova(19, ONE).await;
    agent.nothing_of_heat(18, ONE).await;
    assert_eq!(agent.listed_after_a_sweep(ONE).await?, without_heat(ONE));
    assert_eq!(agent.listed_after_a_sweep(TWO).await?, with_heat(TWO));

    agent.heat(13, ONE).await;
    agent.nova(12, ONE).await;
    assert_eq!(
        agent.listed_after_a_sweep(ONE).await?,
        with_heat(ONE),
        "it comes back when the service does"
    );
    Ok(())
}

/// The agent asks Nova every two minutes and Heat every five: when Keystone lets it in again,
/// Nova has answered twice before Heat is asked at all.
#[tokio::test]
async fn a_keystone_nobody_can_log_in_to_takes_nothing_and_neither_does_its_return() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let agent = Agent::of_a_new_cloud(&pool).await?;
    agent.nova(70, ONE).await;
    agent.nova(68, ONE).await;
    agent.heat(67, ONE).await;
    for at in [62, 57, 52, 47, 42, 37, 32, 27, 22, 17, 12] {
        agent.nothing_of_heat(at, ONE).await;
    }
    assert_eq!(agent.listed_after_a_sweep(ONE).await?, with_heat(ONE));

    for at in [11, 9] {
        agent.nova(at, ONE).await;
    }
    assert_eq!(agent.listed_after_a_sweep(ONE).await?, with_heat(ONE));

    agent.heat(7, ONE).await;
    agent.nova(5, ONE).await;
    assert_eq!(agent.listed_after_a_sweep(ONE).await?, with_heat(ONE));
    Ok(())
}

#[tokio::test]
async fn a_service_that_says_nothing_goes_after_two_weeks_and_one_that_fails_stays() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let agent = Agent::of_a_new_cloud(&pool).await?;
    agent.ironic(14 * DAY + 60, ONE).await;
    agent.ironic(14 * DAY - 60, TWO).await;
    agent
        .says(20 * DAY, ONE, &[("openstack_sharev2_up", 1.0, &[])])
        .await;
    let scrape = [("openstack_service", "sharev2")];
    agent.says(3, ONE, &[("up", 0.0, &scrape)]).await;
    for at in [12, 7, 2] {
        for region in [ONE, TWO] {
            agent.keystone(at, region).await;
        }
    }
    let quiet = |region: &str| {
        vec![
            "Api baremetal".to_string(),
            "Api identity".to_string(),
            format!("BareMetalNode node-{region}"),
            "Service ironic-conductor".to_string(),
        ]
    };
    assert_eq!(
        agent.listed_after_a_sweep(ONE).await?,
        ["Api identity", "Api sharev2"]
    );
    assert_eq!(agent.listed_after_a_sweep(TWO).await?, quiet(TWO));

    agent.ironic(1, ONE).await;
    let mut back = quiet(ONE);
    back.insert(2, "Api sharev2".to_string());
    assert_eq!(
        agent.listed_after_a_sweep(ONE).await?,
        back,
        "it comes back when the service does"
    );
    Ok(())
}

/// What is asked every two minutes has answered again before what is asked every five.
#[tokio::test]
async fn an_agent_that_is_back_after_weeks_finds_the_cloud_it_left() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let agent = Agent::of_a_new_cloud(&pool).await?;
    let left = 20 * DAY;
    for at in [left + 5, left] {
        agent.keystone(at, ONE).await;
        agent.nova(at, ONE).await;
        agent.heat(at, ONE).await;
        agent.ironic(at, ONE).await;
        agent.rabbitmq(at, "ctl1", true).await;
    }
    let all = agent.listed_after_a_sweep(ONE).await?;
    assert_eq!(all.len(), 10, "{all:?}");

    agent.rabbitmq(5, "ctl1", true).await;
    agent.keystone(4, ONE).await;
    for at in [4, 2] {
        agent.nova(at, ONE).await;
    }
    assert_eq!(agent.listed_after_a_sweep(ONE).await?, all);
    Ok(())
}

/// What reads a cloud says how long its services' rows need for their turn.
#[tokio::test]
async fn an_absurd_refresh_cycle_does_not_end_the_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let agent = Agent::of_a_new_cloud(&pool).await?;
    agent.rabbitmq(30, "ctl1", true).await;
    let cycle = [("refresh_cycle_minutes", "1e300")];
    for at in [12, 10, 8] {
        agent
            .says(at, ONE, &[("openstack_nova_up", 1.0, &cycle)])
            .await;
    }
    assert_eq!(agent.listed_after_a_sweep(ONE).await?, ["Api compute"]);
    Ok(())
}

#[tokio::test]
async fn a_machine_that_is_no_longer_named_goes_and_one_that_is_down_stays() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let agent = Agent::of_a_new_cloud(&pool).await?;
    for host in ["ctl1", "ctl2", "ctl3"] {
        agent.rabbitmq(30, host, true).await;
    }
    agent.nova(30, ONE).await;
    agent.rabbitmq(20, "ctl2", false).await;
    agent.rabbitmq(20, "ctl3", true).await;
    agent.nova(12, ONE).await;
    let listed = agent.listed_after_a_sweep(ONE).await?;
    assert!(
        listed.contains(&"ControlPlane ctl1".to_string()),
        "the latest answer may be on its way before what else was read with it: {listed:?}"
    );

    agent.nova(10, ONE).await;
    assert_eq!(
        agent.listed_after_a_sweep(ONE).await?,
        [
            "Api compute",
            "ControlPlane ctl2",
            "ControlPlane ctl3",
            "Instance instance-RegionOne"
        ]
    );
    Ok(())
}

//! Which episode a grouping rule puts an alert or an incident in when it groups by connected
//! services or by affected resource (#17100), over a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it). What fails together on the Service Map is one
//! episode and one page; a failure that has nothing to do with it is an episode and a page of its
//! own; and the open episodes a Node server or an earlier version of this one left behind go on
//! taking their group's records.

use crate::grouping_rule_episodes_pg::{
    create, execute, follow_up_jobs, on_a_deep_stack, seed, service, ALERT_SEVERITY,
    INCIDENT_SEVERITY, PROJECT,
};
use ou_db_pg::PgService;
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::grouping::group_record_in_postgres;
use ou_domain_incidents::record_on_call::schedule_on_call_policies_for_record;
use ou_domain_incidents::state::EpisodeKind;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const RULE: &str = "77777777-7777-4777-8777-777777777771";
const POLICY: &str = "77777777-7777-4777-8777-777777777772";

/// Alerts or incidents: how their tables and columns are called.
struct Kind {
    /// The record's table, and the start of the others' names.
    table: &'static str,
    /// The start of its columns' names.
    column: &'static str,
    severity: &'static str,
    episode: EpisodeKind,
    paged_as: TriggeredRecordKind,
}

const KINDS: [Kind; 2] = [
    Kind {
        table: "Alert",
        column: "alert",
        severity: ALERT_SEVERITY,
        episode: EpisodeKind::Alert,
        paged_as: TriggeredRecordKind::AlertEpisode,
    },
    Kind {
        table: "Incident",
        column: "incident",
        severity: INCIDENT_SEVERITY,
        episode: EpisodeKind::Incident,
        paged_as: TriggeredRecordKind::IncidentEpisode,
    },
];

/// A project with services, monitors and one grouping rule of a kind, which pages a policy for
/// each episode it opens, and the server the project's records are created on.
struct World {
    pool: PgPool,
    service: PgService,
    kind: &'static Kind,
}

/// An id of the test's own for a thing called `name`: its letters, of which there are 16 at most.
fn id(name: &str) -> String {
    let letters = name.bytes();
    let id = letters.fold(0, |id: u128, letter| (id << 8) | u128::from(letter));
    Uuid::from_u128(id).to_string()
}

impl World {
    async fn start(pool: &PgPool, kind: &'static Kind, group_by: &[&str]) -> TestResult<Self> {
        seed(pool).await?;
        let world = Self {
            pool: pool.clone(),
            service: service(pool, &Arc::default(), &Arc::default())?,
            kind,
        };
        let columns: String = group_by.iter().map(|c| format!(", \"{c}\"")).collect();
        let on = ", TRUE".repeat(group_by.len());
        let (table, column) = (kind.table, kind.column);
        world
            .sql(&format!(
                r#"INSERT INTO "{table}GroupingRule" ("_id", "version", "projectId", "name", "priority", "isEnabled"{columns})
                   VALUES ('{RULE}', 1, '{PROJECT}', 'Together', 1, TRUE{on})"#
            ))
            .await?;
        world
            .sql(&format!(
                r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{POLICY}', 1, '{PROJECT}', 'Primary', 'primary')"#
            ))
            .await?;
        world
            .sql(&format!(
                r#"INSERT INTO "{table}GroupingRuleOnCallDutyPolicy" ("{column}GroupingRuleId", "onCallDutyPolicyId")
                   VALUES ('{RULE}', '{POLICY}')"#
            ))
            .await?;
        world
            .sql(&format!(
                r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
                   VALUES ('{}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', 1)"#,
                id("operational")
            ))
            .await?;
        Ok(world)
    }

    async fn sql(&self, sql: &str) -> TestResult {
        execute(&self.pool, sql).await
    }

    /// A service, as the Service Map knows it.
    async fn add_service(&self, name: &str) -> TestResult {
        let service = id(name);
        self.sql(&format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{service}', 1, '{PROJECT}', '{name}', '{name}')"#
        ))
        .await?;
        self.sql(&format!(
            r#"INSERT INTO "InventoryItem" ("version", "projectId", "entityType", "entityKey", "resourceType", "resourceId")
               VALUES (1, '{PROJECT}', 'service', 'service:{name}', 'Service', '{service}')"#
        ))
        .await
    }

    /// `from` calls `to`.
    async fn add_call(&self, from: &str, to: &str) -> TestResult {
        self.sql(&format!(
            r#"INSERT INTO "InventoryItemRelationship" ("version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType")
               VALUES (1, '{PROJECT}', 'service:{from}', 'service:{to}', 'depends-on')"#
        ))
        .await
    }

    async fn add_monitor(&self, name: &str) -> TestResult {
        self.sql(&format!(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ('{}', 1, '{PROJECT}', '{name}', '{name}', 'Website', '{}')"#,
            id(name),
            id("operational"),
        ))
        .await
    }

    async fn link_monitor(&self, monitor: &str, table: &str, column: &str, to: &str) -> TestResult {
        self.sql(&format!(
            r#"INSERT INTO "Monitor{table}" ("monitorId", "{column}") VALUES ('{}', '{}')"#,
            id(monitor),
            id(to),
        ))
        .await
    }

    /// The services `api`, which calls `db`, and `mail`, and the monitors M1, M2 and M3 of theirs,
    /// and M4 and M5 of none. M5 has the label `shop`.
    async fn add_shop(&self) -> TestResult {
        for name in ["api", "db", "mail"] {
            self.add_service(name).await?;
        }
        self.add_call("api", "db").await?;
        for name in ["M1", "M2", "M3", "M4", "M5"] {
            self.add_monitor(name).await?;
        }
        for (monitor, service) in [("M1", "api"), ("M2", "db"), ("M3", "mail")] {
            self.link_monitor(monitor, "Service", "serviceId", service)
                .await?;
        }
        self.sql(&format!(
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                VALUES ('{}', 1, '{PROJECT}', 'shop', 'shop', '#0000ff')"##,
            id("shop"),
        ))
        .await?;
        self.link_monitor("M5", "Label", "labelId", "shop").await
    }

    /// Creates a record as the Dashboard and the API do, and answers its id.
    async fn open(&self, monitors: &[&str], links: &[(&str, &str)]) -> TestResult<String> {
        let mut data = json!({
            "projectId": PROJECT,
            "title": "It is down",
            format!("{}SeverityId", self.kind.column): self.kind.severity,
        });
        match (self.kind.episode, monitors) {
            (EpisodeKind::Alert, [monitor]) => data["monitorId"] = json!(id(monitor)),
            (EpisodeKind::Alert, _) => {}
            (EpisodeKind::Incident, _) => {
                data["monitors"] = monitors.iter().map(|m| json!({"_id": id(m)})).collect();
            }
        }
        for (relation, name) in links {
            data[*relation] = json!([{"_id": id(name)}]);
        }
        create(&self.service, self.kind.table, data).await
    }

    /// The number of the episode each of the records is in, counted from the first record's; none
    /// for one in no episode.
    async fn episodes_of(&self, records: &[String]) -> TestResult<Vec<Option<usize>>> {
        groups(&self.pool, self.kind, records).await
    }

    /// Runs the follow-up job of each new episode as the worker does, and answers how many policy
    /// runs there are.
    async fn pages(&self) -> TestResult<i64> {
        let table = self.kind.table;
        let of_an_episode = format!("record-created-follow-up:{table}Episode:");
        for (_, key) in follow_up_jobs(&self.pool).await? {
            let Some(episode) = key
                .as_str()
                .and_then(|key| key.strip_prefix(&of_an_episode))
            else {
                continue;
            };
            schedule_on_call_policies_for_record(
                &self.pool,
                self.kind.paged_as,
                Uuid::parse_str(PROJECT)?,
                Uuid::parse_str(episode)?,
            )
            .await?;
        }
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredBy{table}EpisodeId" IS NOT NULL"#
        )))
        .fetch_one(&self.pool)
        .await?)
    }

    /// An open episode of the rule another server left behind, stored with `key`.
    async fn add_open_episode(&self, name: &str, key: &str) -> TestResult {
        let (table, column) = (self.kind.table, self.kind.column);
        self.sql(&format!(
            r#"INSERT INTO "{table}Episode" ("_id", "version", "projectId", "title", "current{table}StateId",
                   "{column}GroupingRuleId", "groupingKey", "last{table}AddedAt")
               SELECT '{}', 1, '{PROJECT}', '{name}', s."_id", '{RULE}', '{key}', now()
               FROM "{table}State" s WHERE s."projectId" = '{PROJECT}' AND s."isCreatedState""#,
            id(name),
        ))
        .await
    }

    async fn episode_of(&self, record: &str) -> TestResult<Option<String>> {
        let (table, column) = (self.kind.table, self.kind.column);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{column}EpisodeId"::text FROM "{table}EpisodeMember"
               WHERE "{column}Id" = $1::uuid AND "deletedAt" IS NULL"#
        )))
        .bind(record)
        .fetch_optional(&self.pool)
        .await?)
    }
}

async fn groups(pool: &PgPool, kind: &Kind, records: &[String]) -> TestResult<Vec<Option<usize>>> {
    let (table, column) = (kind.table, kind.column);
    let members: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{column}Id"::text, "{column}EpisodeId"::text FROM "{table}EpisodeMember"
           WHERE "deletedAt" IS NULL AND "{column}Id" = ANY($1::uuid[])"#
    )))
    .bind(records)
    .fetch_all(pool)
    .await?;
    let episode_of: HashMap<&str, &str> = members
        .iter()
        .map(|(record, episode)| (record.as_str(), episode.as_str()))
        .collect();
    let mut seen: Vec<&str> = Vec::new();
    Ok(records
        .iter()
        .map(|record| {
            let episode = *episode_of.get(record.as_str())?;
            if !seen.contains(&episode) {
                seen.push(episode);
            }
            seen.iter().position(|known| *known == episode)
        })
        .collect())
}

/// The groups as numbers, for the messages of the assertions below.
fn numbers(groups: &[usize]) -> Vec<Option<usize>> {
    groups.iter().copied().map(Some).collect()
}

#[test]
fn services_that_call_each_other_fail_as_one_episode_and_nothing_else_does_pg() -> TestResult {
    on_a_deep_stack(services_that_call_each_other)
}

async fn services_that_call_each_other() -> TestResult {
    for kind in &KINDS {
        let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let world = World::start(&pool, kind, &["groupByConnectedServices"]).await?;
        world.add_shop().await?;
        let mut records = Vec::new();
        for monitor in ["M1", "M2", "M3", "M4", "M5"] {
            records.push(world.open(&[monitor], &[]).await?);
        }
        for service in ["api", "db"] {
            records.push(world.open(&[], &[("services", service)]).await?);
        }
        // api and db are one episode, whether the service is linked to the record or to its
        // monitor. mail, M4 and M5 have nothing to do with them, nor with each other.
        assert_eq!(
            world.episodes_of(&records).await?,
            numbers(&[0, 0, 1, 2, 3, 0, 0]),
            "{}",
            kind.table
        );
        assert_eq!(world.pages().await?, 4, "{}", kind.table);

        // Another one of M4 is M4's; those of no monitor and no service are a group of their own.
        let more = [
            records[3].clone(),
            world.open(&["M4"], &[]).await?,
            world.open(&[], &[]).await?,
            world.open(&[], &[]).await?,
        ];
        assert_eq!(world.episodes_of(&more).await?, numbers(&[0, 0, 1, 1]));
        assert_eq!(world.pages().await?, 5, "{}", kind.table);
    }
    Ok(())
}

#[test]
fn a_record_goes_in_the_open_episode_of_its_services_whatever_else_is_open_pg() -> TestResult {
    on_a_deep_stack(many_open_episodes)
}

/// `db` failed first. Since then an episode of `mail` took 600 records more, and 30 others were
/// opened: a record of `api`, which calls `db`, still goes in the episode of `db`.
async fn many_open_episodes() -> TestResult {
    for kind in &KINDS {
        let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let world = World::start(&pool, kind, &["groupByConnectedServices"]).await?;
        world.add_shop().await?;
        let db = world.open(&["M2"], &[]).await?;
        let mail = world.open(&["M3"], &[]).await?;
        let (table, column) = (kind.table, kind.column);
        world
            .sql(&format!(
                r#"INSERT INTO "{table}EpisodeMember" ("_id", "version", "projectId", "{column}EpisodeId",
                       "{column}Id", "createdAt", "addedAt")
                   SELECT gen_random_uuid(), 1, m."projectId", m."{column}EpisodeId", m."{column}Id",
                       now() + n * INTERVAL '1 second', now()
                   FROM "{table}EpisodeMember" m, generate_series(1, 600) n
                   WHERE m."{column}Id" = '{mail}'"#
            ))
            .await?;
        world
            .sql(&format!(
                r#"INSERT INTO "{table}Episode" ("_id", "version", "projectId", "title",
                       "current{table}StateId", "{column}GroupingRuleId", "groupingKey",
                       "last{table}AddedAt")
                   SELECT gen_random_uuid(), 1, e."projectId", 'Another ' || n,
                       e."current{table}StateId", e."{column}GroupingRuleId", e."groupingKey",
                       now() + n * INTERVAL '1 second'
                   FROM "{table}Episode" e
                   JOIN "{table}EpisodeMember" m ON m."{column}EpisodeId" = e."_id",
                       generate_series(1, 30) n
                   WHERE m."{column}Id" = '{db}'"#
            ))
            .await?;
        let api = world.open(&["M1"], &[]).await?;
        assert_eq!(
            world.episodes_of(&[db, api, mail]).await?,
            numbers(&[0, 0, 1]),
            "{table}"
        );
    }
    Ok(())
}

#[test]
fn records_wait_for_their_episode_with_those_of_connected_services_pg() -> TestResult {
    on_a_deep_stack(records_wait_with_connected_services)
}

async fn records_wait_with_connected_services() -> TestResult {
    for kind in &KINDS {
        let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let world = World::start(&pool, kind, &["groupByConnectedServices"]).await?;
        world.add_shop().await?;
        let table = kind.table;
        world
            .sql(&format!(
                r#"UPDATE "{table}GroupingRule" SET "enableMinimum{table}Count" = TRUE, "minimum{table}Count" = 2"#
            ))
            .await?;
        let mail = world.open(&["M3"], &[]).await?;
        let api = world.open(&["M1"], &[]).await?;
        assert_eq!(
            world.episodes_of(&[mail.clone(), api.clone()]).await?,
            [None, None],
            "{table}: mail and api do not wait for each other"
        );
        assert_eq!(world.pages().await?, 0);
        let db = world.open(&["M2"], &[]).await?;
        assert_eq!(
            world.episodes_of(&[api, db, mail]).await?,
            [Some(0), Some(0), None],
            "{table}"
        );
        assert_eq!(world.pages().await?, 1);
    }
    Ok(())
}

#[test]
fn every_kind_of_resource_groups_and_a_record_on_none_is_its_monitors_pg() -> TestResult {
    on_a_deep_stack(every_kind_of_resource_groups)
}

async fn every_kind_of_resource_groups() -> TestResult {
    for kind in &KINDS {
        let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let world = World::start(&pool, kind, &["groupByAffectedResource"]).await?;
        world.add_shop().await?;
        world
            .sql(&format!(
                r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem")
                   VALUES ('{}', 1, '{PROJECT}', 'orders', 'orders', 'orders', 'postgresql')"#,
                id("orders")
            ))
            .await?;
        for device in ["switch", "router"] {
            world
                .sql(&format!(
                    r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname")
                       VALUES ('{}', 1, '{PROJECT}', '{device}', '{device}', '{device}')"#,
                    id(device)
                ))
                .await?;
        }
        for monitor in ["orders check", "ping", "ports", "traffic", "uplink"] {
            world.add_monitor(monitor).await?;
        }
        world
            .link_monitor(
                "orders check",
                "DatabaseServer",
                "databaseServerId",
                "orders",
            )
            .await?;
        // One switch, watched by three monitors, each tied to it in a way of its own.
        for (monitor, set) in [
            ("ping", format!(r#""networkDeviceId" = '{}'"#, id("switch"))),
            (
                "ports",
                format!(r#""autoProvisionedNetworkDeviceId" = '{}'"#, id("switch")),
            ),
            (
                "traffic",
                format!(r#""monitorSteps" = '{}'"#, watching(&id("switch"))),
            ),
            (
                "uplink",
                format!(r#""monitorSteps" = '{}'"#, watching(&id("router"))),
            ),
        ] {
            world
                .sql(&format!(
                    r#"UPDATE "Monitor" SET {set} WHERE "_id" = '{}'"#,
                    id(monitor)
                ))
                .await?;
        }

        let mut records = Vec::new();
        for monitor in ["M4", "M5", "M1", "ping", "ports", "traffic", "uplink"] {
            records.push(world.open(&[monitor], &[]).await?);
        }
        records.push(world.open(&[], &[("services", "api")]).await?);
        records.push(world.open(&["orders check"], &[]).await?);
        records.push(world.open(&[], &[("databaseServers", "orders")]).await?);
        records.push(world.open(&[], &[]).await?);
        records.push(world.open(&[], &[]).await?);
        // M4 and M5 are on nothing: a group each. M1's service, the switch and the database are
        // one group each, however a record comes to be on them. The last two are on nothing at
        // all.
        assert_eq!(
            world.episodes_of(&records).await?,
            numbers(&[0, 1, 2, 3, 3, 3, 4, 2, 5, 5, 6, 6]),
            "{}",
            kind.table
        );
        assert_eq!(world.pages().await?, 7, "{}", kind.table);
    }
    Ok(())
}

/// The steps of a monitor that watches a network device, as the Dashboard saves them.
fn watching(device: &str) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "networkDeviceMonitor": { "networkDeviceId": device } }
        }] }
    })
}

#[test]
fn open_episodes_of_other_versions_take_their_groups_records_pg() -> TestResult {
    on_a_deep_stack(open_episodes_of_other_versions)
}

async fn open_episodes_of_other_versions() -> TestResult {
    let api = id("api");
    let by_monitor = format!("monitor:{}", id("M4"));
    for kind in &KINDS {
        for (group_by, key, on, is_joined) in [
            // A Node server's, of a rule that groups by nothing, and by labels a record has none of.
            (vec![], "default".to_string(), "M4", true),
            (
                vec![format!("groupBy{}Labels", kind.table)],
                format!("{}Labels:", kind.column),
                "M4",
                true,
            ),
            (
                vec!["groupByConnectedServices".to_string()],
                by_monitor.clone(),
                "M4",
                true,
            ),
            // An earlier version of this server's.
            (vec![], format!("rule:{RULE}"), "M4", true),
            (
                vec!["groupByAffectedResource".to_string()],
                format!("resource:service:{api}"),
                "api",
                true,
            ),
            // It put everything on no service, or on no resource, in this one: nobody was paged for
            // the monitor that fails now.
            (
                vec!["groupByConnectedServices".to_string()],
                format!("rule:{RULE}"),
                "M4",
                false,
            ),
            (
                vec!["groupByAffectedResource".to_string()],
                format!("rule:{RULE}"),
                "M4",
                false,
            ),
            // A Node server's of the records of no monitor, which that version took to be one group
            // with those whose monitor has no labels.
            (
                vec![
                    "groupBySeverity".to_string(),
                    "groupByMonitorLabels".to_string(),
                ],
                format!("severity:{}", kind.severity),
                "M4",
                false,
            ),
            // The first version did not look at the monitor's labels at all.
            (
                vec!["groupByMonitorLabels".to_string()],
                format!("rule:{RULE}"),
                "M5",
                false,
            ),
            (
                vec!["groupByMonitorLabels".to_string()],
                format!("monitorLabels:{}", id("shop")),
                "M5",
                true,
            ),
        ] {
            let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
                return Ok(());
            };
            let group_by: Vec<&str> = group_by.iter().map(String::as_str).collect();
            let world = World::start(&pool, kind, &group_by).await?;
            world.add_shop().await?;
            world.add_open_episode("left behind", &key).await?;
            let record = match on {
                "api" => world.open(&[], &[("services", "api")]).await?,
                monitor => world.open(&[monitor], &[]).await?,
            };
            let joined = world.episode_of(&record).await?;
            assert_eq!(
                joined == Some(id("left behind")),
                is_joined,
                "{} grouped by {group_by:?}, episode {key}",
                kind.table
            );
            assert_eq!(world.pages().await?, i64::from(!is_joined), "{key}");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The same records, grouped by Node's engines and by this server.
// ---------------------------------------------------------------------------------------------

/// What the rules of the generated projects group by, a letter each - (m)onitor, se(v)erity,
/// (t)itle, (l)abels, the monitor's (L)abels, connected (s)ervices, affected (r)esource and the
/// alert's series (f)ingerprint - and how many records they wait for before they open an episode.
const RULES: [(&str, usize); 16] = [
    ("s", 1),
    ("sv", 1),
    ("sm", 1),
    ("st", 1),
    ("r", 1),
    ("rv", 1),
    ("rm", 1),
    ("rs", 1),
    ("lL", 1),
    ("L", 1),
    ("f", 1),
    ("fm", 1),
    ("", 1),
    ("s", 3),
    ("r", 2),
    ("mvtl", 1),
];

/// The records of each generated project.
const RECORDS: usize = 30;

/// What each monitor of a generated project is linked to: (s)ervices, (h)osts, (d)atabases and
/// (l)abels by number, and the network device it was tied to by hand (n), was made for (a), or
/// watches (w).
const MONITORS: [&str; 9] = [
    "s0", "s1 h0", "s2 l0", "s3 d0", "s5", "n0 l0", "a0 l0 l1", "w1", "",
];

/// The relationships between the generated services: two that call each other are connected.
const RELATIONSHIPS: [(usize, usize, &str); 4] = [
    (0, 1, "depends-on"),
    (1, 2, "depends-on"),
    (3, 4, "depends-on"),
    (4, 5, "runs-on"),
];

const TITLES: [&str; 4] = [
    "Disk 91% full",
    "Disk 95% full",
    "Checkout is down",
    "checkout is Down 2",
];

/// A die that rolls the same each time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % sides) as usize
    }
}

/// A generated project's thing: what it is, a letter, and its number.
fn made(project: usize, what: char, number: usize) -> String {
    format!(
        "{:08x}-{:04x}-4000-8000-{number:012x}",
        project + 1,
        u32::from(what)
    )
}

/// The rows that link `table`'s record `of` to what `links` name.
fn linked(project: usize, table: &str, column: &str, of: &str, links: &str) -> Vec<String> {
    links
        .split_whitespace()
        .filter_map(|link| {
            let (what, number) = link.split_at(1);
            let (what, number) = (what.chars().next()?, number.parse().ok()?);
            let (name, key) = match what {
                's' => ("Service", "serviceId"),
                'h' => ("Host", "hostId"),
                'd' => ("DatabaseServer", "databaseServerId"),
                'l' => ("Label", "labelId"),
                _ => return None,
            };
            Some(format!(
                "INSERT INTO \"{table}{name}\" (\"{column}Id\", \"{key}\") VALUES ('{of}', '{}')",
                made(project, what, number)
            ))
        })
        .collect()
}

/// The statements that make project number `project`, with its rule and its records, and the
/// records whose episodes are resolved on the way: before record `.0` comes, that of record `.1`.
fn generated(table: &str, column: &str, project: usize) -> (Vec<String>, Vec<(usize, usize)>) {
    let (group_by, minimum) = RULES[project];
    let p = made(project, 'p', 0);
    let mut sql = vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{p}', 1, 'P{project}', 'p{project}')"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{}', 1, '{p}', 'Up', 'up-{project}', '#000000', 1)", made(project, 'u', 0)),
    ];
    for (number, name) in ["Created", "Resolved"].into_iter().enumerate() {
        let slug = if table == "Incident" { ", slug" } else { "" };
        let slug_value = if table == "Incident" {
            format!(", '{name}-{project}'")
        } else {
            String::new()
        };
        sql.push(format!(
            "INSERT INTO \"{table}State\" (_id, version, \"projectId\", name, color, \"order\", \"isCreatedState\", \"isResolvedState\"{slug}) VALUES ('{}', 1, '{p}', '{name}', '#000000', {}, {}, {}{slug_value})",
            made(project, 'c', number), number + 1, number == 0, number == 1
        ));
        sql.push(format!(
            "INSERT INTO \"{table}Severity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{}', 1, '{p}', 'V{number}', 'v{number}-{project}', '#000000', {number})",
            made(project, 'v', number)
        ));
    }
    for number in 0..6 {
        let service = made(project, 's', number);
        sql.push(format!("INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) VALUES ('{service}', 1, '{p}', 'S{number}', 's{number}-{project}')"));
        sql.push(format!("INSERT INTO \"InventoryItem\" (version, \"projectId\", \"entityType\", \"entityKey\", \"resourceType\", \"resourceId\") VALUES (1, '{p}', 'service', 's{number}', 'Service', '{service}')"));
    }
    for (from, to, kind) in RELATIONSHIPS {
        sql.push(format!("INSERT INTO \"InventoryItemRelationship\" (version, \"projectId\", \"fromEntityKey\", \"toEntityKey\", \"relationshipType\") VALUES (1, '{p}', 's{from}', 's{to}', '{kind}')"));
    }
    for number in 0..2 {
        for (what, name, columns, values) in [
            (
                'h',
                "Host",
                ", \"hostIdentifier\"",
                format!(", 'h{number}'"),
            ),
            (
                'd',
                "DatabaseServer",
                ", \"databaseIdentifier\", \"dbSystem\"",
                format!(", 'd{number}', 'mysql'"),
            ),
            ('n', "NetworkDevice", ", hostname", format!(", 'n{number}'")),
            ('l', "Label", ", color", ", '#000000'".to_string()),
        ] {
            sql.push(format!(
                "INSERT INTO \"{name}\" (_id, version, \"projectId\", name, slug{columns}) VALUES ('{}', 1, '{p}', '{what}{number}', '{what}{number}-{project}'{values})",
                made(project, what, number)
            ));
        }
    }
    for (number, links) in MONITORS.into_iter().enumerate() {
        let monitor = made(project, 'm', number);
        let device = |what: char, name: &str| {
            links.split_whitespace().find_map(|link| {
                let device: usize = link.strip_prefix(what)?.parse().ok()?;
                Some((format!(", \"{name}\""), made(project, 'n', device)))
            })
        };
        let (columns, values) = device('n', "networkDeviceId")
            .or_else(|| device('a', "autoProvisionedNetworkDeviceId"))
            .map(|(column, device)| (column, format!(", '{device}'")))
            .or_else(|| {
                device('w', "monitorSteps").map(|(column, device)| {
                    (column, format!(", '{{\"_type\": \"MonitorSteps\", \"value\": {{\"monitorStepsInstanceArray\": [{{\"_type\": \"MonitorStep\", \"value\": {{\"id\": \"{device}\", \"monitorCriteria\": {{\"_type\": \"MonitorCriteria\", \"value\": {{\"monitorCriteriaInstanceArray\": []}}}}, \"networkDeviceMonitor\": {{\"networkDeviceId\": \"{device}\"}}}}}}]}}}}'"))
                })
            })
            .unwrap_or_default();
        sql.push(format!(
            "INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\"{columns}) VALUES ('{monitor}', 1, '{p}', 'M{number}', 'm{number}-{project}', 'Website', '{}'{values})",
            made(project, 'u', 0)
        ));
        sql.extend(linked(project, "Monitor", "monitor", &monitor, links));
    }
    let mut rule = vec![format!(
        "\"reopenWindowMinutes\" = 30, \"enableReopenWindow\" = {}",
        project.is_multiple_of(2)
    )];
    for letter in group_by.chars() {
        let name = match letter {
            'm' => "Monitor".to_string(),
            'v' => "Severity".to_string(),
            't' => format!("{table}Title"),
            'l' => format!("{table}Labels"),
            'L' => "MonitorLabels".to_string(),
            's' => "ConnectedServices".to_string(),
            'r' => "AffectedResource".to_string(),
            // An incident is of no series.
            _ if table == "Incident" => continue,
            _ => "SeriesFingerprint".to_string(),
        };
        rule.push(format!("\"groupBy{name}\" = TRUE"));
    }
    if minimum > 1 {
        rule.push(format!(
            "\"enableMinimum{table}Count\" = TRUE, \"minimum{table}Count\" = {minimum}"
        ));
    }
    sql.push(format!("INSERT INTO \"{table}GroupingRule\" (_id, version, \"projectId\", name) VALUES ('{}', 1, '{p}', 'R{project}')", made(project, 'r', 0)));
    sql.push(format!(
        "UPDATE \"{table}GroupingRule\" SET {} WHERE _id = '{}'",
        rule.join(", "),
        made(project, 'r', 0)
    ));

    let mut dice = Dice(project as u64 * 1_000 + table.len() as u64);
    let mut resolved = Vec::new();
    for number in 0..RECORDS {
        let record = made(project, 'e', number);
        let monitor = Some(dice.roll(12))
            .filter(|monitor| *monitor < MONITORS.len())
            .map(|monitor| made(project, 'm', monitor));
        let mut links = Vec::new();
        for (what, one_in, of) in [
            ('s', 3, 6),
            ('s', 8, 6),
            ('h', 6, 2),
            ('d', 7, 2),
            ('l', 3, 2),
            ('l', 5, 2),
        ] {
            if dice.roll(one_in) == 0 {
                let link = format!("{what}{}", dice.roll(of));
                if !links.contains(&link) {
                    links.push(link);
                }
            }
        }
        let title = TITLES[dice.roll(4)];
        let severity = made(project, 'v', dice.roll(2));
        let series = ["NULL", "'a1'", "'b2'"][dice.roll(3)];
        let is_private = dice.roll(6) == 0;
        let (columns, values) = if table == "Incident" {
            (", slug".to_string(), format!(", 'e{number}-{project}'"))
        } else {
            (
                ", \"monitorId\", \"seriesFingerprint\"".to_string(),
                format!(
                    ", {}, {series}",
                    monitor
                        .as_ref()
                        .map_or("NULL".to_string(), |monitor| format!("'{monitor}'"))
                ),
            )
        };
        sql.push(format!(
            "INSERT INTO \"{table}\" (_id, version, \"projectId\", title, \"current{table}StateId\", \"{column}SeverityId\", \"isPrivate\", \"createdAt\"{columns}) VALUES ('{record}', 1, '{p}', '{title}', '{}', '{severity}', {is_private}, now() - interval '{} seconds'{values})",
            made(project, 'c', 0), RECORDS - number
        ));
        if let (Some(monitor), "Incident") = (&monitor, table) {
            sql.push(format!("INSERT INTO \"IncidentMonitor\" (\"incidentId\", \"monitorId\") VALUES ('{record}', '{monitor}')"));
        }
        sql.extend(linked(project, table, column, &record, &links.join(" ")));
        if number > 0 && dice.roll(8) == 0 {
            resolved.push((number, dice.roll(number as u64)));
        }
    }
    (sql, resolved)
}

/// The groups Node 18.8.0 put the generated alerts in: a line for each rule, and in it the number
/// of each alert's episode, `-` for one that waits. Made by running the same statements and
/// `AlertGroupingEngineService.processAlert` for each alert in its order.
const ALERTS_IN_NODE: [&str; RULES.len()] = [
    "000102320400000400404004000005",
    "012304456444221147878425421414",
    "012343526725654489940ab7c9cd85",
    "012345654507118009ab7cadd9b2eb",
    "012345674819ab3c44defgh418ij89",
    "01234567893abcdefg6h9ijeklmnof",
    "012345675876695abcdefghij9klmn",
    "0123300456789ab8cadef0a3ghij8k",
    "011234516171541008181051101567",
    "012131121111131333111031333014",
    "012234546271232242421444124225",
    "01234425627789abcdefbgh979beai",
    "000000000000000000000000000000",
    "-0-0-00-00010000100000010--000",
    "0---120202-----13-031--0---4-4",
    "012345678594a7bc3defghijklmnop",
];

/// The same for the generated incidents (`IncidentGroupingEngineService.processIncident`).
const INCIDENTS_IN_NODE: [&str; RULES.len()] = [
    "001000230001000003000011241000",
    "012345657787477741197771ab47cd",
    "0123456375780905a39107b04cd250",
    "01203332303456789a4bc441db4efc",
    "012345607893ab5cdefg53hij8ekal",
    "0123456789abcdefghg8gijk0lgmhn",
    "0112340516789abcaa8de1fgh6fbi6",
    "01234566789a7b4cdefg7hijkdlmnh",
    "01234233555244567058921ab44225",
    "001212303234353444444503035343",
    "000000000000000000000000000000",
    "0123415064741005111088093387a5",
    "000000000000000000000000000000",
    "0122313210-1010-111101-01-1113",
    "-01-2-1-341-0---0-4-2-3-----42",
    "0123456789abcd64efghiijklmnopq",
];

#[test]
fn generated_alerts_go_in_the_groups_node_put_them_in_pg() -> TestResult {
    on_a_deep_stack(|| generated_records_go_in_nodes_groups(&KINDS[0], ALERTS_IN_NODE))
}

#[test]
fn generated_incidents_go_in_the_groups_node_put_them_in_pg() -> TestResult {
    on_a_deep_stack(|| generated_records_go_in_nodes_groups(&KINDS[1], INCIDENTS_IN_NODE))
}

async fn generated_records_go_in_nodes_groups(
    kind: &'static Kind,
    in_node: [&str; RULES.len()],
) -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let (table, column) = (kind.table, kind.column);
    let mut here = Vec::with_capacity(RULES.len());
    for project in 0..RULES.len() {
        let (statements, resolved) = generated(table, column, project);
        for sql in statements {
            execute(&pool, &sql).await?;
        }
        let records: Vec<String> = (0..RECORDS).map(|n| made(project, 'e', n)).collect();
        for (number, record) in records.iter().enumerate() {
            for (_, earlier) in resolved.iter().filter(|(before, _)| *before == number) {
                let (state, record) = (made(project, 'c', 1), &records[*earlier]);
                execute(
                    &pool,
                    &format!(
                        r#"WITH resolved AS (
                             UPDATE "{table}Episode" SET "resolvedAt" = now(), "current{table}StateId" = '{state}'
                             WHERE "_id" IN (SELECT "{column}EpisodeId" FROM "{table}EpisodeMember" WHERE "{column}Id" = '{record}')
                             RETURNING "_id", "projectId"
                           )
                           INSERT INTO "{table}EpisodeStateTimeline" (version, "projectId", "{column}EpisodeId", "{column}StateId", "startsAt")
                           SELECT 1, "projectId", "_id", '{state}', now() FROM resolved"#
                    ),
                )
                .await?;
            }
            group_record_in_postgres(
                &service,
                &pool,
                "a secret of the test",
                kind.episode,
                Uuid::parse_str(&made(project, 'p', 0))?,
                Uuid::parse_str(record)?,
            )
            .await?;
        }
        here.push(
            groups(&pool, kind, &records)
                .await?
                .into_iter()
                .map(|group| {
                    group
                        .and_then(|group| char::from_digit(u32::try_from(group).ok()?, 36))
                        .unwrap_or('-')
                })
                .collect::<String>(),
        );
    }
    assert_eq!(here, in_node, "{table}: a line for each of {RULES:?}");
    Ok(())
}

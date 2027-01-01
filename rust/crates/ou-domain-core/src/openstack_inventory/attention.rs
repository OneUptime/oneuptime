//! WHICH PARTS OF A CLOUD MAY NEED SOMEONE: Node's rule for each kind (`getAttentionRows`), asked
//! by the Overview, the projects and the map of a cloud too large to draw.
//!
//! Each kind is one indexed statement, so that a cloud of hundreds of thousands of instances
//! answers as fast as a small one. The rules draw the lines of `OpenStackHealthRules.ts`, and the
//! Dashboard's `OpenStackHealth` has the last word on each row: a line drawn a little wide here
//! costs a row, never a mistake. Hosts, workers and what the cloud stands on are read whole,
//! because they are judged together: how many schedulers are left, how many of a cluster.

use super::{read_whole_kind, Cloud, PartRow, RowsLeftOut, PART_COLUMNS};
use chrono::{DateTime, Utc};
use ou_telemetry::inventory::openstack::kind;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::AssertSqlSafe;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// The most rows of a kind that the Overview is answered (`ATTENTION_ROWS_PER_KIND`).
pub(crate) const ROWS_PER_KIND: i64 = 100;
/// The states a failed bare metal node is in (`OPENSTACK_BARE_METAL_ERROR_STATES`).
pub(crate) const BARE_METAL_ERROR_STATES: [&str; 8] = [
    "deploy failed",
    "clean failed",
    "inspect failed",
    "adopt failed",
    "rescue failed",
    "unrescue failed",
    "service failed",
    "error",
];

const LAST_CHANGED_FIRST: &str = r#""stateChangedAt" DESC NULLS LAST"#;
const BY_NAME: &str = r#""name" ASC NULLS LAST"#;
/// How the collection writes a time into a fact.
const ISO: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'"#;

/// Which rows of a kind may need someone.
struct Rule {
    kind: &'static str,
    /// A condition on the row, with `$3` for now. All of them are read where there is none.
    condition: Option<String>,
    order: String,
}

impl Rule {
    fn new(kind: &'static str, condition: String, order: &str) -> Self {
        Self {
            kind,
            condition: Some(condition),
            order: order.to_string(),
        }
    }

    fn whole(kind: &'static str) -> Self {
        Self {
            kind,
            condition: None,
            order: String::new(),
        }
    }
}

/// `"status"` is one of these.
fn status_in(statuses: &[&str]) -> String {
    format!(r#""status" IN ('{}')"#, statuses.join("', '"))
}

/// `"status"` has been one of these for that long.
fn stuck_in(statuses: &[&str], minutes: u32) -> String {
    format!(
        r#"({} AND "stateChangedAt" <= $3 - INTERVAL '{minutes} minutes')"#,
        status_in(statuses)
    )
}

/// A fact that is a number, and nothing where it is none.
fn number(fact: &str) -> String {
    format!(
        r#"CASE WHEN jsonb_typeof("facts"->'{fact}') = 'number' THEN ("facts"->>'{fact}')::numeric END"#
    )
}

/// The time so far from now, for comparing it with a fact that is a time.
fn iso_from_now(offset: &str) -> String {
    format!(r#"(to_char(($3 {offset}) AT TIME ZONE 'UTC', {ISO}) COLLATE "C")"#)
}

/// What everything in the cloud stands on.
fn rules_of_the_cloud() -> Vec<Rule> {
    vec![
        // Down; not heard from, of a service not every cloud runs; Gnocchi behind or without
        // anything that works its backlog off; Swift with nodes that do not answer or replicate.
        Rule::new(
            kind::API,
            format!(
                r#""status" = 'down'
                OR ("name" NOT IN ('identity', 'compute', 'placement', 'network', 'volume', 'image')
                  AND "lastSeenAt" <= $3 - INTERVAL '20 minutes')
                OR ("name" = 'gnocchi' AND ({} = 0 OR {} > 10000))
                OR ("name" = 'object-store' AND ({} > 0 OR {} > 0 OR {} > 21600))"#,
                number("metricdProcessors"),
                number("measuresToProcess"),
                number("reconServersNotAnswering"),
                number("reconRingsDiffering"),
                number("reconOldestReplicationSeconds"),
            ),
            BY_NAME,
        ),
        Rule::whole(kind::SERVICE),
        Rule::whole(kind::HYPERVISOR),
        Rule::whole(kind::CONTROL_PLANE),
        // Past its line, or on a Ceph cluster, which can say that a half-empty pool is in trouble.
        Rule::new(
            kind::STORAGE_POOL,
            r#""diskAllocatedBytes"::numeric * 100 > "diskCapacityBytes"::numeric * 85
            OR "facts" ? 'cephLink' OR "facts" ? 'cephFsid'"#
                .to_string(),
            BY_NAME,
        ),
    ]
}

/// Its machines without a hypervisor, what its projects reach the outside by, and their quotas.
fn rules_of_nodes_networks_and_quotas() -> Vec<Rule> {
    vec![
        Rule::new(
            kind::BARE_METAL_NODE,
            bare_metal(),
            // What failed before what can wait, however many of those there are.
            &format!(
                "CASE WHEN {} THEN 0 ELSE 1 END, {BY_NAME}",
                status_in(&BARE_METAL_ERROR_STATES)
            ),
        ),
        // The addresses of a network the outside is reached by run out.
        Rule::new(
            kind::NETWORK,
            format!(
                r#""facts"->>'isExternal' = 'true' AND {} * 100 > {} * 90"#,
                number("ipsUsed"),
                number("ipsTotal")
            ),
            BY_NAME,
        ),
        // Not active, or with agents that say whether one of them still carries it.
        Rule::new(
            kind::ROUTER,
            r#"COALESCE("adminState", 'up') <> 'down'
            AND ("status" <> 'ACTIVE' OR "facts" ? 'l3Agents')"#
                .to_string(),
            BY_NAME,
        ),
        // Not active although it is in use.
        Rule::new(
            kind::FLOATING_IP,
            r#""status" <> 'ACTIVE'
            AND COALESCE("facts"->>'routerId', "facts"->>'portId', '') <> ''"#
                .to_string(),
            BY_NAME,
        ),
        // At nine tenths of a quota that was read in the last three hours, or past it.
        Rule::new(
            kind::PROJECT,
            format!(
                r#"EXISTS (
                  SELECT 1 FROM jsonb_each("facts") AS fact
                  WHERE fact.key LIKE 'quota:%'
                    AND CASE
                      WHEN jsonb_typeof(fact.value) = 'object'
                        AND jsonb_typeof(fact.value->'used') = 'number'
                        AND jsonb_typeof(fact.value->'limit') = 'number'
                        AND jsonb_typeof(fact.value->'observedAt') = 'string'
                      THEN (fact.value->>'limit')::numeric > 0
                        AND (fact.value->>'used')::numeric * 100
                          >= (fact.value->>'limit')::numeric * 90
                        AND fact.value->>'observedAt' >= {}
                      ELSE FALSE
                    END)"#,
                iso_from_now("- INTERVAL '180 minutes'")
            ),
            BY_NAME,
        ),
    ]
}

/// A bare metal node that failed; is on its way for too long; is in maintenance for a week; or is
/// deployed with its power off, unless Nova says that the instance on it was stopped, which is
/// planned. Nova names a node's instance's hypervisor by the node's ID.
fn bare_metal() -> String {
    const ON_ITS_WAY: [&str; 14] = [
        "verifying",
        "inspecting",
        "inspect wait",
        "cleaning",
        "clean wait",
        "deploying",
        "wait call-back",
        "deleting",
        "adopting",
        "rescuing",
        "rescue wait",
        "unrescuing",
        "servicing",
        "service wait",
    ];
    format!(
        r#"{failed}
        OR ({on_its_way} AND COALESCE("adminState", '') <> 'maintenance'
          AND ("facts"->>'provisionUpdatedAt' <= {two_hours_ago}
            OR ("facts"->>'provisionUpdatedAt' IS NULL
              AND "stateChangedAt" <= $3 - INTERVAL '120 minutes')))
        OR ("adminState" = 'maintenance' AND "stateChangedAt" <= $3 - INTERVAL '7 days')
        OR ("status" = 'active' AND "facts"->>'powerState' = 'power off'
          AND COALESCE("adminState", '') <> 'maintenance'
          AND NOT EXISTS (
            SELECT 1 FROM "OpenStackResource" AS instance
            WHERE instance."projectId" = $1 AND instance."openStackCloudId" = $2
              AND instance."kind" = 'Instance' AND instance."deletedAt" IS NULL
              AND instance."hypervisorName" = "OpenStackResource"."externalId"
              AND instance."status" = 'SHUTOFF'))"#,
        failed = status_in(&BARE_METAL_ERROR_STATES),
        on_its_way = status_in(&ON_ITS_WAY),
        two_hours_ago = iso_from_now("- INTERVAL '120 minutes'"),
    )
}

/// What the cloud's projects run.
fn rules_of_the_projects() -> Vec<Rule> {
    let failed_or_stuck = |part_kind, failed: &[&str], passing: &[&str], minutes| {
        Rule::new(
            part_kind,
            format!("{} OR {}", status_in(failed), stuck_in(passing, minutes)),
            LAST_CHANGED_FIRST,
        )
    };
    vec![
        failed_or_stuck(
            kind::INSTANCE,
            &["ERROR"],
            &[
                "BUILD",
                "BUILD(spawning)",
                "REBUILD",
                "RESIZE",
                "VERIFY_RESIZE",
                "REVERT_RESIZE",
                "MIGRATING",
                "REBOOT",
                "HARD_REBOOT",
                "PASSWORD",
            ],
            60,
        ),
        failed_or_stuck(
            kind::VOLUME,
            &[
                "error",
                "error_deleting",
                "error_backing-up",
                "error_restoring",
                "error_extending",
                "error_managing",
            ],
            &[
                "creating",
                "attaching",
                "detaching",
                "deleting",
                "extending",
                "downloading",
                "uploading",
                "retyping",
                "backing-up",
                "restoring-backup",
                "maintenance",
                "reserved",
                "awaiting-transfer",
            ],
            30,
        ),
        Rule::new(
            kind::IMAGE,
            stuck_in(&["queued", "saving", "uploading", "importing"], 60),
            LAST_CHANGED_FIRST,
        ),
        failed_or_stuck(kind::DNS_ZONE, &["ERROR"], &["PENDING"], 30),
        // One that is pending has a zone that says so.
        Rule::new(
            kind::DNS_RECORDSET,
            status_in(&["ERROR"]),
            LAST_CHANGED_FIRST,
        ),
        Rule::new(
            kind::DATABASE_INSTANCE,
            format!(
                r#"{} OR {} OR ("diskCapacityBytes" > 0
                  AND "diskAllocatedBytes"::numeric * 100 >= "diskCapacityBytes"::numeric * 85)"#,
                status_in(&["ERROR", "FAILED"]),
                stuck_in(
                    &[
                        "BUILD",
                        "REBOOT",
                        "HARD_REBOOT",
                        "RESIZE",
                        "UPGRADE",
                        "PROMOTE",
                        "EJECT",
                        "DETACH",
                    ],
                    60
                )
            ),
            LAST_CHANGED_FIRST,
        ),
        failed_or_stuck(
            kind::SHARE,
            &[
                "error",
                "error_deleting",
                "extending_error",
                "shrinking_error",
                "shrinking_possible_data_loss_error",
                "manage_error",
                "unmanage_error",
                "migration_error",
                "reverting_error",
                "backup_restoring_error",
            ],
            &[
                "creating",
                "creating_from_snapshot",
                "deleting",
                "deferred_deleting",
                "soft_deleting",
                "extending",
                "shrinking",
                "managing",
                "manage_starting",
                "unmanaging",
                "unmanage_starting",
                "reverting",
                "reverting_to_snapshot",
                "restoring",
                "updating",
                "replication_change",
                "ensuring",
            ],
            60,
        ),
        // Two amphorae that both say they are the master need someone too. A pool with every
        // member down is a row of its own, because its load balancer stays active.
        Rule::new(
            kind::LOAD_BALANCER,
            format!(
                r#"{} OR {} OR "externalId" IN (
                  SELECT amphora."facts"->>'loadBalancerId' FROM "OpenStackResource" AS amphora
                  WHERE amphora."projectId" = $1 AND amphora."openStackCloudId" = $2
                    AND amphora."kind" = 'Amphora' AND amphora."deletedAt" IS NULL
                    AND amphora."status" = 'ALLOCATED' AND amphora."facts"->>'role' = 'MASTER'
                  GROUP BY 1 HAVING COUNT(*) > 1)"#,
                status_in(&["ERROR"]),
                stuck_in(&["PENDING_CREATE", "PENDING_UPDATE", "PENDING_DELETE"], 60)
            ),
            LAST_CHANGED_FIRST,
        ),
        Rule::new(
            kind::LOAD_BALANCER_POOL,
            format!(
                r#"{} OR "facts"->>'operatingStatus' = 'ERROR'"#,
                status_in(&["ERROR"])
            ),
            LAST_CHANGED_FIRST,
        ),
        // Or with a certificate that Octavia should have renewed by now.
        Rule::new(
            kind::AMPHORA,
            format!(
                r#"{} OR ("status" NOT IN ('DELETED', 'PENDING_DELETE')
                  AND "facts"->>'certExpiresAt' ~ '^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}T[0-9:.]+(Z|[+-][0-9:]+)$'
                  AND "facts"->>'certExpiresAt' < {})"#,
                status_in(&["ERROR"]),
                iso_from_now("+ INTERVAL '14 days'")
            ),
            r#""facts"->>'certExpiresAt' ASC NULLS LAST"#,
        ),
        Rule::new(kind::STACK, stacks(), LAST_CHANGED_FIRST),
        Rule::new(
            kind::CONTAINER_CLUSTER,
            format!(
                r#"{} OR {} OR "facts"->>'healthStatus' = 'UNHEALTHY'"#,
                status_in(&[
                    "CREATE_FAILED",
                    "UPDATE_FAILED",
                    "DELETE_FAILED",
                    "RESUME_FAILED",
                    "ROLLBACK_FAILED",
                ]),
                stuck_in(
                    &[
                        "CREATE_IN_PROGRESS",
                        "UPDATE_IN_PROGRESS",
                        "DELETE_IN_PROGRESS",
                        "ROLLBACK_IN_PROGRESS",
                    ],
                    120
                )
            ),
            LAST_CHANGED_FIRST,
        ),
    ]
}

/// A stack whose last action failed, or is still at it after two hours.
fn stacks() -> String {
    const ACTIONS: [&str; 10] = [
        "INIT", "CREATE", "DELETE", "UPDATE", "ROLLBACK", "SUSPEND", "RESUME", "ADOPT", "SNAPSHOT",
        "CHECK",
    ];
    let ending = |ending: &str| ACTIONS.map(|action| format!("{action}_{ending}"));
    let (failed, in_progress) = (ending("FAILED"), ending("IN_PROGRESS"));
    format!(
        "{} OR {}",
        status_in(&failed.each_ref().map(String::as_str)),
        stuck_in(&in_progress.each_ref().map(String::as_str), 120)
    )
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let mut rules = rules_of_the_cloud();
    rules.extend(rules_of_the_projects());
    rules.extend(rules_of_nodes_networks_and_quotas());
    rules
});

/// What is asked of a cloud.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Question<'a> {
    /// Only what is in this region, so that each region of a cloud gets a whole answer of its own
    /// however much is wrong elsewhere. A project belongs to no region: its quota says which.
    pub(crate) region_name: Option<&'a str>,
    /// Only what these OpenStack projects own. The cloud's APIs, workers and hosts are nobody's.
    pub(crate) project_ids: Option<&'a [&'a str]>,
    /// The most rows of a kind that are answered.
    pub(crate) rows_per_kind: i64,
}

/// The parts that may need someone (`OpenStackAttentionRows`).
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attention {
    pub(crate) rows: Vec<PartRow>,
    /// How many of each kind there are, which the rows can be fewer than.
    pub(crate) totals_by_kind: BTreeMap<&'static str, i64>,
    pub(crate) left_out: Vec<RowsLeftOut>,
}

/// `getAttentionRows`: the parts of a cloud that may need someone.
pub(crate) async fn attention(
    cloud: Cloud<'_>,
    question: Question<'_>,
    now: DateTime<Utc>,
) -> Result<Attention, sqlx::Error> {
    let mut answer = Attention::default();
    for rule in RULES.iter() {
        let is_the_clouds_own = rule.condition.is_none() || rule.kind == kind::API;
        if question.project_ids.is_some() && is_the_clouds_own {
            continue;
        }
        let Some(condition) = rule.condition.as_deref() else {
            let read = read_whole_kind(cloud, rule.kind, question.region_name, None).await?;
            answer.totals_by_kind.insert(rule.kind, read.total());
            answer.rows.extend(read.rows);
            answer.left_out.extend(read.left_out);
            continue;
        };
        let (rows, total) = rows_of(cloud, question, now, rule, condition).await?;
        answer.totals_by_kind.insert(rule.kind, total);
        answer.rows.extend(rows);
    }
    Ok(answer)
}

/// The rows of one kind that may need someone, and how many there are of them.
async fn rows_of(
    cloud: Cloud<'_>,
    question: Question<'_>,
    now: DateTime<Utc>,
    rule: &Rule,
    condition: &str,
) -> Result<(Vec<PartRow>, i64), sqlx::Error> {
    let of_projects = question
        .project_ids
        .map_or("", |_| r#"AND "openStackProjectId" = ANY($4)"#);
    let region_name = question.region_name.filter(|_| rule.kind != kind::PROJECT);
    let from = format!(
        r#"FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = '{}'
             AND "deletedAt" IS NULL AND $3::timestamptz IS NOT NULL
             AND ({condition})
             {of_projects} AND ($5::text IS NULL OR "regionName" = $5)"#,
        rule.kind
    );
    // By the ID last: two regions have parts of one name, which would change places at random.
    let mut rows: Vec<PartRow> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT {PART_COLUMNS} {from} ORDER BY {}, "externalId" ASC LIMIT $6"#,
        rule.order
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(now)
    .bind(question.project_ids)
    .bind(region_name)
    .bind(question.rows_per_kind)
    .fetch_all(cloud.pool)
    .await?;
    if rule.kind == kind::LOAD_BALANCER {
        count_masters(cloud, &mut rows).await?;
    }
    let read = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    if read < question.rows_per_kind {
        return Ok((rows, read));
    }
    let total = sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) {from}")))
        .bind(cloud.project_id)
        .bind(cloud.id)
        .bind(now)
        .bind(question.project_ids)
        .bind(region_name)
        .fetch_one(cloud.pool)
        .await?;
    Ok((rows, total))
}

/// `stampMasterAmphoraCounts`: how many amphorae of each of these load balancers say that they
/// are the master, as the fact `masterAmphoraCount`. A row alone cannot say whether its load
/// balancer has two, and the page that judges it has only the row. It is not stored.
async fn count_masters(
    cloud: Cloud<'_>,
    load_balancers: &mut [PartRow],
) -> Result<(), sqlx::Error> {
    if load_balancers.is_empty() {
        return Ok(());
    }
    let ids: Vec<&str> = load_balancers
        .iter()
        .map(|row| row.external_id.as_str())
        .collect();
    let counted: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT "facts"->>'loadBalancerId', COUNT(*) FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = 'Amphora'
             AND "deletedAt" IS NULL AND "status" = 'ALLOCATED' AND "facts"->>'role' = 'MASTER'
             AND "facts"->>'loadBalancerId' = ANY($3)
           GROUP BY 1"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(&ids)
    .fetch_all(cloud.pool)
    .await?;
    let counted: HashMap<String, i64> = counted.into_iter().collect();
    for row in load_balancers {
        let masters = counted.get(&row.external_id).copied().unwrap_or(0);
        match &mut row.facts {
            Some(Value::Object(facts)) => {
                facts.insert("masterAmphoraCount".to_string(), json!(masters));
            }
            facts => {
                let stamped = Map::from_iter([("masterAmphoraCount".to_string(), json!(masters))]);
                *facts = Some(Value::Object(stamped));
            }
        }
    }
    Ok(())
}

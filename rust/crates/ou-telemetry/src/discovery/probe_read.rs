//! An agent's data of what a probe reads (Node's `ProbeReadAgentData`): a vCenter or an
//! XCP-ng pool a probe collects sends every series twice while its old agent still runs, so
//! the agent's is left out - and the vCenter's or the pool's feed says so, once a day.

use crate::inventory::container_host::{parse_id, InventoryWriteError};
use crate::inventory::heartbeat;
use crate::inventory::snapshot::text_label;
use crate::inventory::xcp_ng;
use crate::otlp_codec::{KeyValue, ResourceMetrics};
use crate::service_resolution::TelemetryServiceResolver;
use ou_cache::{AtomicCacheBackend, CacheBackend, ValkeyCacheBackend};
use ou_markdown::FeedMarkdown;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

/// `PROBE_READ_LOOKUP_TTL_IN_MS`.
const LOOKUP_TTL: Duration = Duration::from_secs(60);
/// `LEFT_OUT_NOTICE_EVERY_IN_SECONDS`.
const NOTICE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// `LEFT_OUT_COUNT_TTL_IN_SECONDS`.
const COUNT_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// `Yellow500`.
const YELLOW_500: &str = "#ffbf53";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Kind {
    XcpNgPool,
    VMwareVCenter,
}

/// What a probe reads (`ProbeReadResource`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProbeRead {
    kind: Kind,
    id: Uuid,
    /// The connection a pool is read through; empty for a vCenter.
    connection_name: String,
}

/// What an agent sent of it that was left out.
#[derive(Debug, Clone, Default)]
struct LeftOut {
    datapoints: usize,
    agent_version: String,
    xen_orchestra_name: Option<String>,
}

/// What one request's agents sent of what probes read (`ProbeReadAgentDataBatch`).
#[derive(Debug, Default)]
pub struct LeftOutData {
    by_resource: BTreeMap<ProbeRead, LeftOut>,
}

impl TelemetryServiceResolver {
    /// `ProbeReadAgentDataBatch.leavesOut`: whether a probe reads what this agent's metrics
    /// are of, so that they are not stored.
    pub async fn leaves_out(
        &self,
        project_id: &str,
        resource_metrics: &ResourceMetrics,
        left_out: &mut LeftOutData,
    ) -> bool {
        let attributes = crate::inventory::attributes_of(resource_metrics);
        let Some(agent_version) = text_label(attributes, "oneuptime.agent.version") else {
            return false;
        };
        let Some(probe_read) = self.probe_read_of(project_id, attributes).await else {
            return false;
        };
        let tally = left_out.by_resource.entry(probe_read).or_default();
        tally.datapoints += resource_metrics
            .scope_metrics
            .iter()
            .flat_map(|scope| &scope.metrics)
            .map(|metric| metric.data.point_count())
            .sum::<usize>();
        if tally.agent_version.is_empty() {
            tally.agent_version = agent_version.to_string();
            tally.xen_orchestra_name = xcp_ng::ReportedNames::of(attributes).xen_orchestra;
        }
        true
    }

    /// `findProbeReadResourceOf`: the pool or vCenter the attributes name, when a probe reads
    /// it. One that cannot be looked up keeps its agent's data.
    async fn probe_read_of(&self, project_id: &str, attributes: &[KeyValue]) -> Option<ProbeRead> {
        let (kind, name) = match xcp_ng::pool_identifier(attributes) {
            Some(identifier) => (Kind::XcpNgPool, identifier),
            None => (
                Kind::VMwareVCenter,
                text_label(attributes, "vmware.vcenter.name")?.to_lowercase(),
            ),
        };
        let key = format!("{project_id}:{kind:?}:{name}");
        if let Some(known) = self.probe_reads.get(&key).await.ok().flatten() {
            return serde_json::from_str(&known).ok().flatten();
        }
        let found = match find(self.pg_pool()?, project_id, kind, &name).await {
            Ok(found) => found,
            Err(err) => {
                tracing::warn!(
                    "Could not tell whether a probe reads {name}, so the agent's data for it is kept: {err}"
                );
                return None;
            }
        };
        let json = serde_json::to_string(&found).ok()?;
        let _ = self.probe_reads.set(&key, json, LOOKUP_TTL).await;
        found
    }

    /// `ProbeReadAgentDataBatch.flush`: counts what was left out, and says so in the feed
    /// once a day. Without Valkey to count in, nothing is said.
    pub async fn note_left_out(&self, project_id: &str, left_out: LeftOutData) {
        let (Some(pool), Some(valkey)) = (self.pg_pool(), heartbeat::valkey()) else {
            return;
        };
        for (probe_read, tally) in left_out.by_resource {
            if tally.datapoints == 0 {
                continue;
            }
            if let Err(err) = note(pool, &valkey, project_id, &probe_read, &tally).await {
                tracing::warn!(
                    "Could not count the agent's data left out of {:?} {}: {err}",
                    probe_read.kind,
                    probe_read.id
                );
            }
        }
    }
}

/// `findProbeReadXcpNgPool` and `findProbeCollectedVCenter`. A vCenter's agent is heard until
/// the probe first collected it with the credentials it has now.
async fn find(
    pool: &PgPool,
    project_id: &str,
    kind: Kind,
    name: &str,
) -> Result<Option<ProbeRead>, InventoryWriteError> {
    let statement = match kind {
        Kind::XcpNgPool => {
            r#"SELECT p."_id", COALESCE(c."name", '')
               FROM "XcpNgPool" p
               LEFT JOIN "XcpNgConnection" c ON c."_id" = p."xcpNgConnectionId"
               WHERE p."projectId" = $1 AND LOWER(p."poolIdentifier") = $2 AND p."deletedAt" IS NULL
                 AND p."collectionMethod" = 'Probe' AND p."xcpNgConnectionId" IS NOT NULL
               ORDER BY p."createdAt" LIMIT 1"#
        }
        Kind::VMwareVCenter => {
            r#"SELECT "_id", ''
               FROM "VMwareVCenter"
               WHERE "projectId" = $1 AND LOWER("name") = $2 AND "deletedAt" IS NULL
                 AND "collectionMethod" = 'Probe' AND "lastSuccessfulCollectionAt" IS NOT NULL
                 AND ("vcenterCredentialsUpdatedAt" IS NULL
                      OR "lastSuccessfulCollectionAt" >= "vcenterCredentialsUpdatedAt")
               ORDER BY "createdAt" LIMIT 1"#
        }
    };
    let found: Option<(Uuid, String)> = sqlx::query_as(statement)
        .bind(parse_id(project_id)?)
        .bind(name)
        .fetch_optional(pool)
        .await?;
    Ok(found.map(|(id, connection_name)| ProbeRead {
        kind,
        id,
        connection_name,
    }))
}

/// `noteLeftOut`.
async fn note(
    pool: &PgPool,
    valkey: &ValkeyCacheBackend,
    project_id: &str,
    probe_read: &ProbeRead,
    tally: &LeftOut,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let kind = match probe_read.kind {
        Kind::XcpNgPool => "xcp-ng-pool",
        Kind::VMwareVCenter => "vmware-vcenter",
    };
    let base = format!("probe-read-agent-data:{kind}:{}", probe_read.id);
    let count_key = format!("{base}:left-out");
    let latest = u64::try_from(tally.datapoints)?;
    let counted = valkey
        .increment_by_with_expiry(&count_key, latest, COUNT_TTL)
        .await?;
    let is_first_today = valkey
        .set_if_absent(&format!("{base}:noted"), "1".to_string(), NOTICE_EVERY)
        .await?;
    if !is_first_today {
        return Ok(());
    }
    valkey.delete(&count_key).await?;
    let (line, more) = feed_line(probe_read, tally, counted, counted > latest);
    let (table, column, event_column, event) = match probe_read.kind {
        Kind::XcpNgPool => (
            "XcpNgPoolFeed",
            "xcpNgPoolId",
            "xcpNgPoolFeedEventType",
            "XcpNgPoolUpdated",
        ),
        Kind::VMwareVCenter => (
            "VMwareVCenterFeed",
            "vmwareVCenterId",
            "vmwareVCenterFeedEventType",
            "VMwareVCenterUpdated",
        ),
    };
    let statement = format!(
        r#"INSERT INTO "{table}"
             ("projectId", "{column}", "{event_column}", "displayColor", "feedInfoInMarkdown",
              "moreInformationInMarkdown", "postedAt", "version", "createdByActorType")
           VALUES ($1, $2, $3, $4, $5, $6, now(), 1, 'System')"#
    );
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .bind(parse_id(project_id)?)
        .bind(probe_read.id)
        .bind(event)
        .bind(YELLOW_500)
        .bind(line)
        .bind(more)
        .execute(pool)
        .await?;
    Ok(())
}

/// A count as a sentence writes it: "12,345".
fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// `getAgentDataLeftOutFeedLine`: the line, and what it says when it is opened.
fn feed_line(
    probe_read: &ProbeRead,
    tally: &LeftOut,
    counted: u64,
    is_since_last_line: bool,
) -> (String, &'static str) {
    let when = if is_since_last_line {
        "since this feed last said so"
    } else {
        "of its latest data"
    };
    let noun = if counted == 1 {
        "datapoint"
    } else {
        "datapoints"
    };
    let left_out = format!("{when}: {} {noun}", grouped(counted));
    let agent = FeedMarkdown::code(&tally.agent_version);
    match probe_read.kind {
        Kind::XcpNgPool => {
            let connection = FeedMarkdown::code(if probe_read.connection_name.is_empty() {
                "its connection"
            } else {
                &probe_read.connection_name
            });
            let line = FeedMarkdown::builder()
                .lit("🔌 The XCP-ng Agent still sends this pool's data, and OneUptime leaves it out: a probe reads the pool through ")
                .markdown(&connection)
                .lit(", so every series would arrive twice. Left out ")
                .text(&left_out)
                .lit(", from XCP-ng Agent ")
                .markdown(&agent);
            let orchestra = tally
                .xen_orchestra_name
                .as_deref()
                .map(FeedMarkdown::code);
            let line = match &orchestra {
                Some(name) => line.lit(", reading Xen Orchestra ").markdown(name),
                None => line,
            };
            (
                line.lit(".").build().into_string(),
                "Stop the XCP-ng Agent that reads this pool - its container, or the oneuptime-xcp-ng-agent service - and this note stops. To read the pool with the agent again, choose Use the XCP-ng Agent under Data Collection on the pool's Settings. OneUptime says this at most once a day while the agent's data keeps coming.",
            )
        }
        Kind::VMwareVCenter => (
            FeedMarkdown::builder()
                .lit("🔌 The VMware agent still sends this vCenter's data, and OneUptime leaves it out: a probe collects this vCenter, so every series would arrive twice. Left out ")
                .text(&left_out)
                .lit(", from VMware agent ")
                .markdown(&agent)
                .lit(".")
                .build()
                .into_string(),
            "Stop the VMware agent that collects this vCenter - its container, or the oneuptime-vmware-agent service - and this note stops. To collect the vCenter with the agent again, choose Use the VMware Agent under Data Collection on the vCenter's Settings. OneUptime says this at most once a day while the agent's data keeps coming.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_feed_says_what_was_left_out_and_of_which_agent() {
        let pool = ProbeRead {
            kind: Kind::XcpNgPool,
            id: Uuid::nil(),
            connection_name: "XO lab".to_string(),
        };
        let tally = LeftOut {
            datapoints: 1_234_567,
            agent_version: "18.8.0".to_string(),
            xen_orchestra_name: Some("xo.example".to_string()),
        };
        assert_eq!(
            feed_line(&pool, &tally, 1_234_567, true).0,
            "🔌 The XCP-ng Agent still sends this pool's data, and OneUptime leaves it out: a probe reads the pool through `XO lab`, so every series would arrive twice. Left out since this feed last said so: 1,234,567 datapoints, from XCP-ng Agent `18.8.0`, reading Xen Orchestra `xo.example`."
        );
        let vcenter = ProbeRead {
            kind: Kind::VMwareVCenter,
            connection_name: String::new(),
            ..pool
        };
        assert_eq!(
            feed_line(&vcenter, &tally, 1, false).0,
            "🔌 The VMware agent still sends this vCenter's data, and OneUptime leaves it out: a probe collects this vCenter, so every series would arrive twice. Left out of its latest data: 1 datapoint, from VMware agent `18.8.0`."
        );
    }

    #[test]
    fn counts_are_grouped() {
        for (count, written) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (1_234_567, "1,234,567"),
        ] {
            assert_eq!(grouped(count), written);
        }
    }
}

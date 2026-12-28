//! The hosts that may need attention, for the card the Hosts list starts with
//! (`HostService.findHostsThatMayNeedAttention`): each host past one of the lines that
//! `HostHealth.ts` draws, as a list of hosts answers it. The Dashboard says which of them need
//! somebody, and why, in the reader's language.

use super::assert_can_read;
use super::rbac::{enriched_props, pg_service_for};
use crate::shown_image_access::extract_row_uuid;
use crate::state::CoreDomainState;
use crate::DomainError;
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::{find_table, FindBy, InteractionProps, PgRow, ScopePredicate};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// What the Dashboard judges a host by, and what the card shows of it (`HOST_HEALTH_SELECT`).
const JUDGED_BY: &[&str] = &[
    "_id",
    "name",
    "hostIdentifier",
    "osType",
    "createdAt",
    "otelCollectorStatus",
    "lastSeenAt",
    "cpuCores",
    "latestCpuPercent",
    "latestMemoryPercent",
    "latestSwapPercent",
    "latestDiskPercent",
    "latestDiskMountpoint",
    "latestInodesPercent",
    "latestInodesMountpoint",
    "latestLoadAverage15m",
    "failedSystemdUnitCount",
    "failedSystemdUnits",
    "readingsUpdatedAt",
    "collectionMethod",
    "collectionIntervalInMinutes",
    "collectorInstanceUid",
    "collectorRegisteredAt",
    "collectorConfigStatus",
    "isCollectorHealthy",
];

/// How many of the hosts past a line are read at most
/// (`HOST_NEEDS_ATTENTION_LIMIT_PER_CONDITION`).
const MOST_PER_LINE: usize = 500;

const LOAD: &str = "latestLoadAverage15m";
/// The load past which work queues for the CPU, for each of the host's cores.
const HIGH_LOAD_PER_CORE: f64 = 2.0;

/// The hosts found, once each.
#[derive(Debug, Default)]
pub(super) struct HostsNeedingAttention {
    pub(super) hosts: Vec<PgRow>,
    /// More hosts are past one of the lines than were read of it.
    pub(super) is_truncated: bool,
}

/// The lines (`getHostNeedsAttentionConditions`): the column a host is past one by, what it is
/// then, and the column whose highest values are read first: the fullest disk, the host that
/// stopped reporting last.
fn lines() -> [(&'static str, Value, &'static str); 10] {
    let above = |line: u32| json!({ "_type": "GreaterThan", "value": line });
    [
        // It stopped reporting.
        ("otelCollectorStatus", json!("disconnected"), "lastSeenAt"),
        // It never reported.
        ("lastSeenAt", json!({ "_type": "IsNull" }), "createdAt"),
        ("latestDiskPercent", above(85), "latestDiskPercent"),
        ("latestInodesPercent", above(85), "latestInodesPercent"),
        ("latestMemoryPercent", above(90), "latestMemoryPercent"),
        ("latestSwapPercent", above(80), "latestSwapPercent"),
        // Which load is high depends on the host's cores: see `read`.
        (LOAD, json!({ "_type": "NotNull" }), LOAD),
        ("failedSystemdUnitCount", above(0), "failedSystemdUnitCount"),
        (
            "collectorConfigStatus",
            json!("failed"),
            "collectorRegisteredAt",
        ),
        ("isCollectorHealthy", json!(false), "collectorRegisteredAt"),
    ]
}

/// Reads the hosts past each line as the caller, whose permissions, labels and teams say which
/// hosts are theirs: the worst of each line first, so that no line's hosts push out another's.
/// Archived hosts are left out, as the list leaves them out.
pub(super) async fn read(
    state: &CoreDomainState,
    project_id: &str,
    props: &InteractionProps,
) -> Result<HostsNeedingAttention, DomainError> {
    if !props.is_master_admin {
        assert_can_read("Host", props)?;
    }
    let mut found = HostsNeedingAttention::default();
    let (Some(pool), Some(table)) = (state.store.pg_pool(), find_table("Host")) else {
        return Ok(found);
    };
    let props = enriched_props(pool, props, project_id).await?;
    let service = pg_service_for(state, pool);
    let select: Map<String, Value> = JUDGED_BY
        .iter()
        .map(|column| (column.to_string(), json!(true)))
        .collect();
    let mut seen = HashSet::new();
    for (column, is, highest) in lines() {
        let query = Map::from_iter([
            ("projectId".to_string(), json!(project_id)),
            ("isArchived".to_string(), json!(false)),
            (column.to_string(), is),
        ]);
        let mut past_line = FindBy::new(query, props.clone());
        past_line.select = Some(select.clone());
        past_line.sort = Some(Map::from_iter([(highest.to_string(), json!("DESC"))]));
        past_line.limit = MOST_PER_LINE as u32 + 1;
        if column == LOAD {
            past_line
                .narrowed_by
                .push(ScopePredicate::AboveOtherColumnTimes {
                    column: LOAD.to_string(),
                    other: "cpuCores".to_string(),
                    times: HIGH_LOAD_PER_CORE,
                });
        }
        let hosts = service.find_with(table, past_line).await?.rows;
        found.is_truncated |= hosts.len() > MOST_PER_LINE;
        for host in hosts.into_iter().take(MOST_PER_LINE) {
            if extract_row_uuid(host.get("_id")).is_some_and(|id| seen.insert(id)) {
                found.hosts.push(encode_row_for_wire(table, host));
            }
        }
    }
    Ok(found)
}

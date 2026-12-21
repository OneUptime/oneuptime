//! What a Power BI read keeps so the next one scans only what changed (Node's
//! `Bi/PowerBiReadState.ts`, at `9d77202ce4e`, #9552, #9697, #9901).
//!
//! Each read keeps every workspace as its scan read it ([`PowerBiWorkspaceRead`]), with when that
//! scan started, its pending scans still running when the read stopped waiting, and its dataflow
//! definitions and hourly exports. A tenant past [`MAX_POWER_BI_READ_STATE_LENGTH`] UTF-16
//! characters lets go of what shows least, a step at a time, until what is left fits.

use crate::data_observability::bi::power_bi_dataflows::{
    find_dataflow_id, read_dataflow_definitions, PowerBiDataflowDefinition,
};
use crate::data_observability::bi::power_bi_scan::{
    get_shown_power_bi_items, index_workspace_dataflows, PowerBiDataflowRead, PowerBiDatasetRead,
    PowerBiItem, PowerBiWorkspaceRead, PowerBiWorkspaceTrim, MAX_ITEMS_PER_WORKSPACE,
    MAX_UPSTREAM_DEPTH,
};
use crate::data_observability::bi::power_bi_scanner::{
    PowerBiPendingScan, MAX_WORKSPACES_PER_SCAN,
};
use crate::data_observability::bi::power_query::PowerQueryDataflowEntity;
use crate::data_observability::bi::tables::BiTableRef;
use crate::data_observability::bi_lineage::{read_bi_source, BiSource};
use crate::data_observability::js::date_parse;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Version 2 (#9901) adds each workspace's scan time, trimmed workspaces and `hasEveryWorkspace`
/// (`POWER_BI_READ_STATE_VERSION`).
pub const POWER_BI_READ_STATE_VERSION: u32 = 2;
/// How often the hourly read lists the whole tenant, which drops what is gone
/// (`POWER_BI_FULL_SCAN_EVERY_IN_MS`).
pub const POWER_BI_FULL_SCAN_EVERY_IN_MS: i64 = 24 * 60 * 60 * 1000;
/// How long Power BI takes to note a workspace's change (`POWER_BI_CHANGE_DELAY_IN_MS`).
pub const POWER_BI_CHANGE_DELAY_IN_MS: i64 = 30 * 60 * 1000;
/// The furthest back Power BI lists changed workspaces is 30 days: a day is kept to spare
/// (`POWER_BI_MAX_CHANGES_AGE_IN_MS`).
pub const POWER_BI_MAX_CHANGES_AGE_IN_MS: i64 = 29 * 24 * 60 * 60 * 1000;
/// The oldest a workspace's scan is let get (`POWER_BI_RESCAN_AGE_IN_MS`).
pub const POWER_BI_RESCAN_AGE_IN_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The daily read scans the oldest of this many parts of the unchanged workspaces: a seventh
/// (`POWER_BI_RESCAN_PARTS`).
pub const POWER_BI_RESCAN_PARTS: usize = 7;
/// The most characters (UTF-16 units) of JSON kept (`MAX_POWER_BI_READ_STATE_LENGTH`).
pub const MAX_POWER_BI_READ_STATE_LENGTH: usize = 8_000_000;
/// Power BI keeps a scan's result for 24 hours; an hour is kept to spare
/// (`MAX_POWER_BI_PICK_UP_AGE_IN_MS`).
pub const MAX_POWER_BI_PICK_UP_AGE_IN_MS: i64 = 23 * 60 * 60 * 1000;
/// The most kept scans: as many as Power BI starts in an hour (`MAX_POWER_BI_PENDING_SCANS`).
pub const MAX_POWER_BI_PENDING_SCANS: usize = 500;

/// What a Power BI read keeps across runs (`PowerBiReadState`).
#[derive(Debug, Clone, PartialEq)]
pub struct PowerBiReadState {
    /// Schema version (always [`POWER_BI_READ_STATE_VERSION`] when written or read back).
    pub version: u32,
    /// When the read whose listing this holds began (ISO).
    pub scanned_from: String,
    /// When the whole tenant was last listed, which drops what is gone (ISO).
    pub full_scan_at: String,
    /// Workspaces that changed but could not be scanned: the next read scans them, first.
    pub pending_workspace_ids: Vec<String>,
    /// Scans still running when the read stopped waiting: the next read picks them up.
    pub pending_scans: Vec<PowerBiPendingScan>,
    /// Every workspace as its last scan read it, in the order they are kept.
    pub workspaces: Vec<PowerBiWorkspaceRead>,
    /// Whether `workspaces` holds every workspace of the tenant, whole or trimmed.
    pub has_every_workspace: bool,
    /// The dataflows' definitions read, by id (in insertion order).
    pub dataflows: Vec<(String, PowerBiDataflowDefinition)>,
    /// When each dataflow export of the last hour was asked for (ISO).
    pub dataflow_exports: Vec<String>,
}

impl PowerBiReadState {
    /// Dataflows as a lookup map by id.
    pub fn dataflows_map(&self) -> HashMap<String, PowerBiDataflowDefinition> {
        self.dataflows.iter().cloned().collect()
    }
}

/// Whether this read lists the whole tenant, and since when it scans what changed
/// (`PowerBiScanPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerBiScanPlan {
    /// Whether the read lists the whole tenant, which drops what is gone.
    pub is_full: bool,
    /// Whether the read is the hourly read's daily one.
    pub is_daily: bool,
    /// The workspaces changed since then are scanned; `None` when every one is.
    pub modified_since: Option<DateTime<Utc>>,
}

/// Decides whether this read lists the whole tenant and since when it asks for changes
/// (`planPowerBiScan`).
pub fn plan_power_bi_scan(
    state: Option<&PowerBiReadState>,
    now: DateTime<Utc>,
    is_scheduled: bool,
) -> PowerBiScanPlan {
    let Some(state) = state else {
        return PowerBiScanPlan {
            is_full: true,
            is_daily: false,
            modified_since: None,
        };
    };
    let now_ms = now.timestamp_millis();
    let scanned_from_ms = date_parse(&state.scanned_from).unwrap_or(0);
    let since_ms =
        (scanned_from_ms - POWER_BI_CHANGE_DELAY_IN_MS).min(now_ms - POWER_BI_CHANGE_DELAY_IN_MS);
    let modified_since = if now_ms - since_ms > POWER_BI_MAX_CHANGES_AGE_IN_MS {
        None
    } else {
        DateTime::<Utc>::from_timestamp_millis(since_ms)
    };
    let full_scan_at_ms = date_parse(&state.full_scan_at).unwrap_or(0);
    let is_daily = is_scheduled && now_ms - full_scan_at_ms >= POWER_BI_FULL_SCAN_EVERY_IN_MS;
    PowerBiScanPlan {
        is_full: is_daily || modified_since.is_none() || !state.has_every_workspace,
        is_daily,
        modified_since,
    }
}

/// Kept scans split into those still within Power BI's keeping and those expired.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiPickUps {
    /// Scans to pick up in this read.
    pub pick_up: Vec<PowerBiPendingScan>,
    /// Workspace ids from expired scans, to scan anew.
    pub expired_workspace_ids: Vec<String>,
}

/// The kept scans the next read picks up (`getPowerBiPickUps`): those Power BI still keeps the
/// result of; the workspaces of one started too long ago are scanned anew.
pub fn get_power_bi_pick_ups(
    state: Option<&PowerBiReadState>,
    now: DateTime<Utc>,
) -> PowerBiPickUps {
    let mut pick_up = Vec::new();
    let mut expired = Vec::new();
    let mut seen_expired = HashSet::new();
    let now_ms = now.timestamp_millis();
    for scan in state.map(|s| s.pending_scans.as_slice()).unwrap_or(&[]) {
        let started_ms = date_parse(&scan.started_at).unwrap_or(0);
        if now_ms - started_ms < MAX_POWER_BI_PICK_UP_AGE_IN_MS {
            pick_up.push(scan.clone());
            continue;
        }
        for id in &scan.workspace_ids {
            if seen_expired.insert(id.clone()) {
                expired.push(id.clone());
            }
        }
    }
    PowerBiPickUps {
        pick_up,
        expired_workspace_ids: expired,
    }
}

fn scanned_at_of(workspace: &PowerBiWorkspaceRead, state: &PowerBiReadState) -> i64 {
    let raw = workspace
        .scanned_at
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(state.full_scan_at.as_str());
    date_parse(raw).unwrap_or(0)
}

/// A workspace whose datasets the scan listed without their tables, or without the queries behind
/// them, and with no reason why (`isPowerBiWorkspaceIncomplete`).
pub fn is_power_bi_workspace_incomplete(workspace: &PowerBiWorkspaceRead) -> bool {
    workspace.datasets.iter().any(|dataset| {
        dataset.schema_error.as_deref().is_none_or(str::is_empty)
            && (!dataset.has_tables || !dataset.has_queries)
    })
}

/// Of the workspaces a daily read would keep as they are, those it scans again
/// (`getAgedPowerBiWorkspaces`): every one whose scan is a week old or more, and at least the
/// seventh whose scans are oldest.
pub fn get_aged_power_bi_workspaces<'a>(
    workspaces: &[&'a PowerBiWorkspaceRead],
    state: &PowerBiReadState,
    now: DateTime<Utc>,
) -> Vec<&'a PowerBiWorkspaceRead> {
    let share = workspaces.len().div_ceil(POWER_BI_RESCAN_PARTS);
    let mut sorted: Vec<&'a PowerBiWorkspaceRead> = workspaces.to_vec();
    // Oldest first; of two as old, the one kept first (stable sort).
    sorted.sort_by_key(|a| scanned_at_of(a, state));
    let now_ms = now.timestamp_millis();
    sorted
        .into_iter()
        .enumerate()
        .filter(|(index, ws)| {
            *index < share || now_ms - scanned_at_of(ws, state) >= POWER_BI_RESCAN_AGE_IN_MS
        })
        .map(|(_, ws)| ws)
        .collect()
}

/// Inputs for deciding which workspaces to scan anew.
#[derive(Debug, Clone)]
pub struct WorkspacesToScanInput<'a> {
    /// Previously kept state, if any.
    pub state: Option<&'a PowerBiReadState>,
    /// The read's plan.
    pub plan: &'a PowerBiScanPlan,
    /// What Power BI listed: every workspace for a whole read, those changed for another.
    pub listed_ids: &'a [String],
    /// A whole read's workspaces changed since `plan.modified_since`; `None` when every one counts
    /// as changed.
    pub changed_ids: Option<&'a [String]>,
    /// Kept scans still within Power BI's keeping.
    pub pick_up: &'a [PowerBiPendingScan],
    /// Workspaces of expired kept scans.
    pub expired_workspace_ids: &'a [String],
    /// Now.
    pub now: DateTime<Utc>,
}

/// The workspaces a read scans anew (`getPowerBiWorkspacesToScan`), those an earlier read could
/// not scan first.
pub fn get_power_bi_workspaces_to_scan(input: &WorkspacesToScanInput<'_>) -> Vec<String> {
    let overdue: Vec<&str> = input
        .state
        .map(|s| s.pending_workspace_ids.as_slice())
        .unwrap_or(&[])
        .iter()
        .chain(input.expired_workspace_ids.iter())
        .map(String::as_str)
        .collect();

    if !input.plan.is_full {
        let mut seen = HashSet::new();
        return overdue
            .into_iter()
            .chain(input.listed_ids.iter().map(String::as_str))
            .filter(|id| seen.insert(*id))
            .map(str::to_string)
            .collect();
    }

    let listed_set: HashSet<&str> = input.listed_ids.iter().map(String::as_str).collect();
    let changed_set: Option<HashSet<&str>> = input
        .changed_ids
        .map(|ids| ids.iter().map(String::as_str).collect());
    let picked_up: HashSet<&str> = input
        .pick_up
        .iter()
        .flat_map(|scan| scan.workspace_ids.iter().map(String::as_str))
        .collect();
    let kept: HashMap<&str, &PowerBiWorkspaceRead> = input
        .state
        .map(|s| s.workspaces.iter().map(|ws| (ws.id.as_str(), ws)).collect())
        .unwrap_or_default();

    let mut to_scan: Vec<String> = Vec::new();
    let mut to_scan_set: HashSet<String> = HashSet::new();
    for id in overdue {
        if listed_set.contains(id) && to_scan_set.insert(id.to_string()) {
            to_scan.push(id.to_string());
        }
    }

    // Dedupe `listed_ids` in order, as `new Set(data.listedIds)` in JS does.
    let mut listed_ordered: Vec<&str> = Vec::new();
    let mut seen_listed = HashSet::new();
    for id in input.listed_ids {
        if seen_listed.insert(id.as_str()) {
            listed_ordered.push(id.as_str());
        }
    }

    let mut unchanged: Vec<&PowerBiWorkspaceRead> = Vec::new();
    for id in listed_ordered {
        if to_scan_set.contains(id) {
            continue;
        }
        let workspace = kept.get(id).copied();
        if changed_set.as_ref().is_none_or(|c| c.contains(id)) {
            if to_scan_set.insert(id.to_string()) {
                to_scan.push(id.to_string());
            }
        } else if picked_up.contains(id) {
            // The scan picked up gives it: it has not changed since that scan started.
            continue;
        } else if workspace.is_none() {
            if to_scan_set.insert(id.to_string()) {
                to_scan.push(id.to_string());
            }
        } else if let Some(ws) = workspace {
            if input.plan.is_daily && is_power_bi_workspace_incomplete(ws) {
                if to_scan_set.insert(id.to_string()) {
                    to_scan.push(id.to_string());
                }
            } else {
                unchanged.push(ws);
            }
        }
    }

    if input.plan.is_daily {
        if let Some(state) = input.state {
            for ws in get_aged_power_bi_workspaces(&unchanged, state, input.now) {
                if to_scan_set.insert(ws.id.clone()) {
                    to_scan.push(ws.id.clone());
                }
            }
        }
    }

    to_scan
}

/// One of a read's scans, as the workspaces after it are worked out from (`PowerBiScanMerge`).
#[derive(Debug, Clone, Default)]
pub struct PowerBiScanMerge {
    /// The workspaces it was to give.
    pub workspace_ids: Vec<String>,
    /// What its result holds when it worked (`None` if it failed or is still running).
    pub read: Option<Vec<PowerBiWorkspaceRead>>,
    /// The scan itself when it was still running.
    pub pending: Option<PowerBiPendingScan>,
}

/// The workspaces, pending ids, and pending scans after merging a read's scans.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergedPowerBiWorkspaces {
    /// The updated list of workspaces.
    pub workspaces: Vec<PowerBiWorkspaceRead>,
    /// Workspaces whose newest scan failed or never started.
    pub pending_workspace_ids: Vec<String>,
    /// Scans still running, each with only the workspaces it is newest for.
    pub pending_scans: Vec<PowerBiPendingScan>,
}

/// The workspaces after a read's scans (`mergePowerBiWorkspaces`), which are in the order they
/// started: of two that name a workspace, the later is the newer.
pub fn merge_power_bi_workspaces(
    kept: &[PowerBiWorkspaceRead],
    is_full: bool,
    listed_ids: &[String],
    scans: &[PowerBiScanMerge],
) -> MergedPowerBiWorkspaces {
    let kept_by_id: HashMap<&str, &PowerBiWorkspaceRead> =
        kept.iter().map(|ws| (ws.id.as_str(), ws)).collect();
    let mut newest: HashMap<&str, usize> = HashMap::new();
    let mut read: HashMap<&str, Option<&PowerBiWorkspaceRead>> = HashMap::new();

    for (scan_index, scan) in scans.iter().enumerate() {
        let returned: Option<HashMap<&str, &PowerBiWorkspaceRead>> = scan
            .read
            .as_ref()
            .map(|list| list.iter().map(|ws| (ws.id.as_str(), ws)).collect());
        for id in &scan.workspace_ids {
            newest.insert(id.as_str(), scan_index);
            if let Some(ref map) = returned {
                read.insert(id.as_str(), map.get(id.as_str()).copied());
            }
        }
    }

    let listed_set: HashSet<&str> = listed_ids.iter().map(String::as_str).collect();
    let is_there = |id: &str| !is_full || listed_set.contains(id);

    let mut workspaces: Vec<PowerBiWorkspaceRead> = Vec::new();
    let mut placed_owned: HashSet<String> = HashSet::new();
    let mut try_place = |id: &str| {
        if !is_there(id) || !placed_owned.insert(id.to_string()) {
            return;
        }
        let workspace: Option<&PowerBiWorkspaceRead> = match read.get(id) {
            Some(found) => *found,
            None => kept_by_id.get(id).copied(),
        };
        if let Some(ws) = workspace {
            workspaces.push(ws.clone());
        }
    };

    for ws in kept {
        try_place(&ws.id);
    }
    if is_full {
        for id in listed_ids {
            try_place(id);
        }
    }
    for scan in scans {
        for id in &scan.workspace_ids {
            if read.get(id.as_str()).and_then(|opt| *opt).is_some() {
                try_place(id);
            }
        }
    }

    let mut pending_workspace_ids: Vec<String> = Vec::new();
    let mut pending_ids_seen: HashSet<String> = HashSet::new();
    let mut pending_scans: Vec<PowerBiPendingScan> = Vec::new();

    for (scan_index, scan) in scans.iter().enumerate() {
        let mut seen_in_scan = HashSet::new();
        let own: Vec<String> = scan
            .workspace_ids
            .iter()
            .filter(|id| {
                seen_in_scan.insert(id.as_str())
                    && newest.get(id.as_str()) == Some(&scan_index)
                    && is_there(id)
            })
            .cloned()
            .collect();
        if let Some(pending) = &scan.pending {
            if !own.is_empty() {
                pending_scans.push(PowerBiPendingScan {
                    scan_id: pending.scan_id.clone(),
                    workspace_ids: own,
                    started_at: pending.started_at.clone(),
                });
            }
        } else if scan.read.is_none() {
            for id in own {
                if pending_ids_seen.insert(id.clone()) {
                    pending_workspace_ids.push(id);
                }
            }
        }
    }

    MergedPowerBiWorkspaces {
        workspaces,
        pending_workspace_ids,
        pending_scans,
    }
}

/// Workspaces needed whole for the shown dashboards, and trimmed workspaces that must be rescanned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerBiShownNeeds {
    /// Workspace ids to keep whole.
    pub whole: HashSet<String>,
    /// Trimmed workspace ids that need to be scanned again.
    pub rescan: Vec<String>,
}

/// What the reports and dashboards a read shows need kept whole (`getPowerBiShownNeeds`).
pub fn get_power_bi_shown_needs(
    workspaces: &[PowerBiWorkspaceRead],
    max_items: usize,
) -> PowerBiShownNeeds {
    let mut whole: HashSet<String> = HashSet::new();
    let mut rescan_set: HashSet<String> = HashSet::new();
    let mut rescan: Vec<String> = Vec::new();
    let mut frontier: Vec<String> = Vec::new();

    for shown in get_shown_power_bi_items(workspaces, max_items) {
        if shown.workspace.trimmed.is_some() {
            if rescan_set.insert(shown.workspace.id.clone()) {
                rescan.push(shown.workspace.id.clone());
            }
            continue;
        }
        whole.insert(shown.workspace.id.clone());
        for item in shown.items {
            frontier.extend(item.dataset_ids);
        }
    }

    struct Holder<'a> {
        workspace: &'a PowerBiWorkspaceRead,
        dataset: Option<&'a PowerBiDatasetRead>,
    }

    let mut holders: HashMap<String, Holder<'_>> = HashMap::new();
    for ws in workspaces {
        if let Some(trim) = &ws.trimmed {
            for id in &trim.dataset_ids {
                holders.entry(id.clone()).or_insert(Holder {
                    workspace: ws,
                    dataset: None,
                });
            }
        }
    }
    for ws in workspaces {
        for ds in &ws.datasets {
            holders.insert(
                ds.dataset_id.to_lowercase(),
                Holder {
                    workspace: ws,
                    dataset: Some(ds),
                },
            );
        }
    }

    let index = index_workspace_dataflows(workspaces);
    let mut dataflow_holders: HashMap<&str, &str> = HashMap::new();
    for ws in workspaces {
        for df in &ws.dataflows {
            dataflow_holders.insert(df.id.as_str(), ws.id.as_str());
        }
    }

    let mut visited: HashSet<String> = HashSet::new();
    for _depth in 0..=MAX_UPSTREAM_DEPTH {
        if frontier.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for id in frontier {
            if visited.contains(&id) {
                continue;
            }
            let Some(holder) = holders.get(&id) else {
                continue;
            };
            visited.insert(id);
            let Some(dataset) = holder.dataset else {
                if rescan_set.insert(holder.workspace.id.clone()) {
                    rescan.push(holder.workspace.id.clone());
                }
                continue;
            };
            whole.insert(holder.workspace.id.clone());
            next.extend(dataset.upstream_dataset_ids.iter().cloned());
            for dataflow_id in dataset.dataflow_ids.iter().cloned().chain(
                dataset
                    .dataflow_entities
                    .iter()
                    .filter_map(|entity| find_dataflow_id(entity, &index)),
            ) {
                if let Some(holder_id) = dataflow_holders.get(dataflow_id.as_str()) {
                    whole.insert((*holder_id).to_string());
                }
            }
        }
        frontier = next;
    }

    PowerBiShownNeeds { whole, rescan }
}

/// A workspace that shows nothing, with what a later read needs of it (`trimPowerBiWorkspace`).
pub fn trim_power_bi_workspace(
    workspace: &PowerBiWorkspaceRead,
    is_bare: bool,
) -> PowerBiWorkspaceRead {
    let trim = if is_bare {
        PowerBiWorkspaceTrim {
            item_count: 0,
            dataset_ids: Vec::new(),
        }
    } else if let Some(existing) = &workspace.trimmed {
        existing.clone()
    } else {
        let mut seen = HashSet::new();
        let dataset_ids = workspace
            .datasets
            .iter()
            .map(|ds| ds.dataset_id.to_lowercase())
            .filter(|id| seen.insert(id.clone()))
            .collect();
        PowerBiWorkspaceTrim {
            item_count: workspace.items.len(),
            dataset_ids,
        }
    };
    PowerBiWorkspaceRead {
        id: workspace.id.clone(),
        name: if is_bare {
            None
        } else {
            workspace.name.clone()
        },
        on_capacity: workspace.on_capacity,
        items: Vec::new(),
        datasets: Vec::new(),
        dataflows: if is_bare {
            Vec::new()
        } else {
            workspace.dataflows.clone()
        },
        scanned_at: workspace.scanned_at.clone(),
        trimmed: Some(trim),
    }
}

fn read_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

fn read_time_str(value: Option<&Value>) -> Option<String> {
    let text = read_str(value)?;
    (!text.is_empty() && date_parse(&text).is_some()).then_some(text)
}

fn read_ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| read_str(Some(v)).filter(|s| !s.is_empty()))
                .collect()
        })
        .unwrap_or_default()
}

fn read_sources(value: Option<&Value>) -> Vec<BiSource> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(read_bi_source).collect())
        .unwrap_or_default()
}

fn read_table(value: &Value) -> Option<BiTableRef> {
    let table = value.as_object()?;
    let name = read_str(table.get("table")).filter(|s| !s.is_empty())?;
    Some(BiTableRef {
        database: read_str(table.get("database")),
        schema: read_str(table.get("schema")),
        table: name,
        engine: read_str(table.get("engine")),
        host: read_str(table.get("host")),
        is_database_exact: table.get("isDatabaseExact") == Some(&Value::Bool(true)),
        is_entity_set: table.get("isEntitySet") == Some(&Value::Bool(true)),
    })
}

fn read_item(value: &Value) -> Option<PowerBiItem> {
    let item = value.as_object()?;
    let external_id = read_str(item.get("externalId")).filter(|s| !s.is_empty())?;
    let changed_at = read_time_str(item.get("changedAt"))
        .and_then(|t| date_parse(&t))
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    let name = read_str(item.get("name")).filter(|s| !s.is_empty());
    Some(PowerBiItem {
        name: name.unwrap_or_else(|| external_id.clone()),
        external_id,
        url: read_str(item.get("url")).unwrap_or_default(),
        folder: read_str(item.get("folder")),
        owner: read_str(item.get("owner")),
        changed_at,
        dataset_ids: read_ids(item.get("datasetIds")),
    })
}

fn read_dataflow_entity(value: &Value) -> Option<PowerQueryDataflowEntity> {
    let entity = value.as_object()?;
    let name = read_str(entity.get("entity")).filter(|s| !s.is_empty())?;
    Some(PowerQueryDataflowEntity {
        workspace_id: read_str(entity.get("workspaceId")),
        workspace_name: read_str(entity.get("workspaceName")),
        dataflow_id: read_str(entity.get("dataflowId")),
        dataflow_name: read_str(entity.get("dataflowName")),
        entity: name,
    })
}

fn read_dataset(value: &Value) -> Option<PowerBiDatasetRead> {
    let dataset = value.as_object()?;
    let dataset_id = read_str(dataset.get("datasetId")).filter(|s| !s.is_empty())?;
    let name = read_str(dataset.get("name")).filter(|s| !s.is_empty());
    Some(PowerBiDatasetRead {
        name: name.unwrap_or_else(|| dataset_id.clone()),
        dataset_id,
        tables: dataset
            .get("tables")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(read_table).collect())
            .unwrap_or_default(),
        sources: read_sources(dataset.get("sources")),
        has_tables: dataset.get("hasTables") == Some(&Value::Bool(true)),
        has_queries: dataset.get("hasQueries") == Some(&Value::Bool(true)),
        schema_error: read_str(dataset.get("schemaError")),
        upstream_dataset_ids: read_ids(dataset.get("upstreamDatasetIds")),
        dataflow_ids: read_ids(dataset.get("dataflowIds")),
        dataflow_entities: dataset
            .get("dataflowEntities")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(read_dataflow_entity).collect())
            .unwrap_or_default(),
    })
}

fn read_dataflow(value: &Value) -> Option<PowerBiDataflowRead> {
    let dataflow = value.as_object()?;
    let id = read_str(dataflow.get("id")).filter(|s| !s.is_empty())?;
    let name = read_str(dataflow.get("name")).filter(|s| !s.is_empty());
    Some(PowerBiDataflowRead {
        name: name.unwrap_or_else(|| id.clone()),
        id,
        modified_at: read_time_str(dataflow.get("modifiedAt")),
        sources: read_sources(dataflow.get("sources")),
    })
}

fn is_valid_scan_id(scan_id: &str) -> bool {
    (1..=100).contains(&scan_id.len())
        && scan_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn read_pending_scan(value: &Value) -> Option<PowerBiPendingScan> {
    let scan = value.as_object()?;
    let scan_id = read_str(scan.get("scanId")).filter(|s| is_valid_scan_id(s))?;
    let started_at = read_time_str(scan.get("startedAt"))?;
    let mut seen = HashSet::new();
    let workspace_ids: Vec<String> = read_ids(scan.get("workspaceIds"))
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .take(MAX_WORKSPACES_PER_SCAN)
        .collect();
    if workspace_ids.is_empty() {
        return None;
    }
    Some(PowerBiPendingScan {
        scan_id,
        workspace_ids,
        started_at,
    })
}

fn read_trim(value: Option<&Value>) -> Option<PowerBiWorkspaceTrim> {
    let trim = value?.as_object()?;
    let count_val = trim.get("itemCount")?;
    let item_count: usize = if let Some(n) = count_val.as_u64() {
        usize::try_from(n).unwrap_or(usize::MAX)
    } else {
        let f = count_val.as_f64()?;
        if f.is_finite() && f >= 0.0 && f.fract() == 0.0 {
            f as usize
        } else {
            return None;
        }
    };
    let mut seen = HashSet::new();
    let dataset_ids = read_ids(trim.get("datasetIds"))
        .into_iter()
        .map(|id| id.to_lowercase())
        .filter(|id| seen.insert(id.clone()))
        .collect();
    Some(PowerBiWorkspaceTrim {
        item_count: item_count.min(MAX_ITEMS_PER_WORKSPACE),
        dataset_ids,
    })
}

fn read_workspace(value: &Value) -> Option<PowerBiWorkspaceRead> {
    let ws = value.as_object()?;
    let id = read_str(ws.get("id")).filter(|s| !s.is_empty())?;
    let scanned_at = read_time_str(ws.get("scannedAt"));
    let trimmed = read_trim(ws.get("trimmed"));
    let items = if trimmed.is_some() {
        Vec::new()
    } else {
        ws.get("items")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(read_item).collect())
            .unwrap_or_default()
    };
    let datasets = if trimmed.is_some() {
        Vec::new()
    } else {
        ws.get("datasets")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(read_dataset).collect())
            .unwrap_or_default()
    };
    let dataflows = ws
        .get("dataflows")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(read_dataflow).collect())
        .unwrap_or_default();
    Some(PowerBiWorkspaceRead {
        id,
        name: read_str(ws.get("name")),
        on_capacity: ws.get("onCapacity") == Some(&Value::Bool(true)),
        items,
        datasets,
        dataflows,
        scanned_at,
        trimmed,
    })
}

/// What a read kept, read back (`readPowerBiReadState`): `None` for none, another version, or a
/// state that does not fit.
pub fn read_power_bi_read_state(value: Option<&Value>) -> Option<PowerBiReadState> {
    let state = value?.as_object()?;
    let version_num = state.get("version").and_then(Value::as_f64)?;
    if version_num != 1.0 && version_num != 2.0 {
        return None;
    }
    let scanned_from = read_time_str(state.get("scannedFrom"))?;
    let full_scan_at = read_time_str(state.get("fullScanAt"))?;
    let raw_workspaces = state.get("workspaces")?.as_array()?;
    let pending_scans = state
        .get("pendingScans")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(read_pending_scan)
                .take(MAX_POWER_BI_PENDING_SCANS)
                .collect()
        })
        .unwrap_or_default();
    let workspaces = raw_workspaces.iter().filter_map(read_workspace).collect();
    let dataflows = state
        .get("dataflows")
        .map(read_dataflow_definitions)
        .unwrap_or_default();
    let dataflow_exports = state
        .get("dataflowExports")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| read_time_str(Some(v)))
                .collect()
        })
        .unwrap_or_default();
    Some(PowerBiReadState {
        version: POWER_BI_READ_STATE_VERSION,
        scanned_from,
        full_scan_at,
        pending_workspace_ids: read_ids(state.get("pendingWorkspaceIds")),
        pending_scans,
        workspaces,
        has_every_workspace: state.get("hasEveryWorkspace") != Some(&Value::Bool(false)),
        dataflows,
        dataflow_exports,
    })
}

fn table_json(table: &BiTableRef) -> Value {
    let mut written = json!({
        "database": table.database,
        "schema": table.schema,
        "table": table.table,
        "engine": table.engine,
        "host": table.host,
    });
    if let Some(map) = written.as_object_mut() {
        if table.is_database_exact {
            map.insert("isDatabaseExact".to_string(), Value::Bool(true));
        }
        if table.is_entity_set {
            map.insert("isEntitySet".to_string(), Value::Bool(true));
        }
    }
    written
}

fn workspace_json(ws: &PowerBiWorkspaceRead) -> Value {
    let items: Vec<Value> = ws
        .items
        .iter()
        .map(|item| {
            json!({
                "externalId": item.external_id,
                "name": item.name,
                "url": item.url,
                "folder": item.folder,
                "owner": item.owner,
                "changedAt": item.changed_at.map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                "datasetIds": item.dataset_ids,
            })
        })
        .collect();
    let datasets: Vec<Value> = ws
        .datasets
        .iter()
        .map(|ds| {
            json!({
                "datasetId": ds.dataset_id,
                "name": ds.name,
                "tables": ds.tables.iter().map(table_json).collect::<Vec<_>>(),
                "sources": ds.sources.iter().map(BiSource::to_json).collect::<Vec<_>>(),
                "hasTables": ds.has_tables,
                "hasQueries": ds.has_queries,
                "schemaError": ds.schema_error,
                "upstreamDatasetIds": ds.upstream_dataset_ids,
                "dataflowIds": ds.dataflow_ids,
                "dataflowEntities": ds.dataflow_entities.iter().map(|entity| json!({
                    "workspaceId": entity.workspace_id,
                    "workspaceName": entity.workspace_name,
                    "dataflowId": entity.dataflow_id,
                    "dataflowName": entity.dataflow_name,
                    "entity": entity.entity,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let dataflows: Vec<Value> = ws
        .dataflows
        .iter()
        .map(|df| {
            json!({
                "id": df.id,
                "name": df.name,
                "modifiedAt": df.modified_at,
                "sources": df.sources.iter().map(BiSource::to_json).collect::<Vec<_>>(),
            })
        })
        .collect();
    let mut obj = Map::new();
    obj.insert("id".to_string(), json!(ws.id));
    obj.insert("name".to_string(), json!(ws.name));
    obj.insert("onCapacity".to_string(), json!(ws.on_capacity));
    obj.insert("items".to_string(), Value::Array(items));
    obj.insert("datasets".to_string(), Value::Array(datasets));
    obj.insert("dataflows".to_string(), Value::Array(dataflows));
    if let Some(scanned_at) = &ws.scanned_at {
        obj.insert("scannedAt".to_string(), json!(scanned_at));
    }
    if let Some(trim) = &ws.trimmed {
        obj.insert(
            "trimmed".to_string(),
            json!({
                "itemCount": trim.item_count,
                "datasetIds": trim.dataset_ids,
            }),
        );
    }
    Value::Object(obj)
}

fn state_json(state: &PowerBiReadState) -> Value {
    let pending_scans: Vec<Value> = state
        .pending_scans
        .iter()
        .map(|scan| {
            json!({
                "scanId": scan.scan_id,
                "workspaceIds": scan.workspace_ids,
                "startedAt": scan.started_at,
            })
        })
        .collect();
    let mut dataflows = Map::new();
    for (id, def) in &state.dataflows {
        dataflows.insert(id.clone(), def.to_json());
    }
    json!({
        "version": state.version,
        "scannedFrom": state.scanned_from,
        "fullScanAt": state.full_scan_at,
        "pendingWorkspaceIds": state.pending_workspace_ids,
        "pendingScans": pending_scans,
        "workspaces": state.workspaces.iter().map(workspace_json).collect::<Vec<_>>(),
        "hasEveryWorkspace": state.has_every_workspace,
        "dataflows": Value::Object(dataflows),
        "dataflowExports": state.dataflow_exports,
    })
}

/// The state as its column keeps it (`writePowerBiReadState`), at most
/// [`MAX_POWER_BI_READ_STATE_LENGTH`] UTF-16 characters of JSON: whole when it fits, else with
/// what shows least let go, a step at a time.
pub fn write_power_bi_read_state(state: &PowerBiReadState, max_items: usize) -> Option<Value> {
    let needs = get_power_bi_shown_needs(&state.workspaces, max_items);
    let mut seen_pending = HashSet::new();
    let pending_workspace_ids: Vec<String> = state
        .pending_workspace_ids
        .iter()
        .chain(needs.rescan.iter())
        .filter(|id| seen_pending.insert((*id).clone()))
        .cloned()
        .collect();

    let as_written = PowerBiReadState {
        version: POWER_BI_READ_STATE_VERSION,
        pending_workspace_ids: pending_workspace_ids.clone(),
        ..state.clone()
    };
    let without_definitions = PowerBiReadState {
        dataflows: Vec::new(),
        ..as_written.clone()
    };
    let trimmed = |is_bare: bool| PowerBiReadState {
        workspaces: as_written
            .workspaces
            .iter()
            .map(|ws| {
                if needs.whole.contains(&ws.id) {
                    ws.clone()
                } else {
                    trim_power_bi_workspace(ws, is_bare)
                }
            })
            .collect(),
        ..without_definitions.clone()
    };
    let partial = |keeps_shown: bool, keeps_pending_ids: bool| PowerBiReadState {
        has_every_workspace: false,
        workspaces: if keeps_shown {
            as_written
                .workspaces
                .iter()
                .filter(|ws| needs.whole.contains(&ws.id) && ws.trimmed.is_none())
                .cloned()
                .collect()
        } else {
            Vec::new()
        },
        pending_workspace_ids: if keeps_pending_ids {
            pending_workspace_ids.clone()
        } else {
            Vec::new()
        },
        ..without_definitions.clone()
    };

    for step in 0..8 {
        let candidate = match step {
            0 => as_written.clone(),
            1 => without_definitions.clone(),
            2 => trimmed(false),
            3 => trimmed(true),
            4 => partial(true, true),
            5 => partial(true, false),
            6 => partial(false, true),
            _ => partial(false, false),
        };
        let value = state_json(&candidate);
        if let Ok(text) = serde_json::to_string(&value) {
            if text.encode_utf16().count() <= MAX_POWER_BI_READ_STATE_LENGTH {
                return Some(value);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn sample_ws(id: &str, scanned_at: Option<&str>, incomplete: bool) -> PowerBiWorkspaceRead {
        PowerBiWorkspaceRead {
            id: id.to_string(),
            name: Some(format!("WS {id}")),
            on_capacity: true,
            items: vec![PowerBiItem {
                external_id: format!("rep-{id}"),
                name: format!("Report {id}"),
                url: format!("https://app.powerbi.com/reports/{id}"),
                folder: None,
                owner: None,
                changed_at: None,
                dataset_ids: vec![format!("ds-{id}")],
            }],
            datasets: vec![PowerBiDatasetRead {
                dataset_id: format!("ds-{id}"),
                name: format!("Dataset {id}"),
                tables: vec![BiTableRef {
                    database: Some("db".to_string()),
                    schema: Some("public".to_string()),
                    table: "orders".to_string(),
                    engine: Some("postgresql".to_string()),
                    host: Some("pg.example.com".to_string()),
                    is_database_exact: true,
                    is_entity_set: true,
                }],
                sources: vec![],
                has_tables: !incomplete,
                has_queries: !incomplete,
                schema_error: None,
                upstream_dataset_ids: vec![],
                dataflow_ids: vec![],
                dataflow_entities: vec![],
            }],
            dataflows: vec![],
            scanned_at: scanned_at.map(str::to_string),
            trimmed: None,
        }
    }

    #[test]
    fn plan_pickups_to_scan_merge_and_roundtrip_cover_edge_branches() {
        let now = Utc::now();
        let old = (now - Duration::days(35)).to_rfc3339_opts(SecondsFormat::Millis, true);
        let recent = (now - Duration::hours(2)).to_rfc3339_opts(SecondsFormat::Millis, true);
        let aged = (now - Duration::days(10)).to_rfc3339_opts(SecondsFormat::Millis, true);

        let state = PowerBiReadState {
            version: POWER_BI_READ_STATE_VERSION,
            scanned_from: old.clone(),
            full_scan_at: old.clone(),
            pending_workspace_ids: vec!["w-over".to_string()],
            pending_scans: vec![
                PowerBiPendingScan {
                    scan_id: "s-fresh".to_string(),
                    workspace_ids: vec!["w-pick".to_string()],
                    started_at: recent.clone(),
                },
                PowerBiPendingScan {
                    scan_id: "s-expired".to_string(),
                    workspace_ids: vec!["w-exp".to_string(), "w-exp".to_string()],
                    started_at: old.clone(),
                },
            ],
            workspaces: vec![
                sample_ws("w-pick", Some(&recent), false),
                sample_ws("w-inc", Some(&recent), true),
                sample_ws("w-aged", Some(&aged), false),
                sample_ws("w-fresh", Some(&recent), false),
            ],
            has_every_workspace: true,
            dataflows: vec![],
            dataflow_exports: vec![recent.clone()],
        };

        // >29d scanned_from => modified_since None & is_full + is_daily.
        let plan = plan_power_bi_scan(Some(&state), now, true);
        assert!(plan.is_full && plan.is_daily && plan.modified_since.is_none());

        // Pick-ups split fresh vs expired deduplicated.
        let pick_ups = get_power_bi_pick_ups(Some(&state), now);
        assert_eq!(pick_ups.pick_up.len(), 1);
        assert_eq!(pick_ups.expired_workspace_ids, vec!["w-exp".to_string()]);

        // Incremental plan merges overdue + listed with dedup.
        let inc_plan = PowerBiScanPlan {
            is_full: false,
            is_daily: false,
            modified_since: Some(now - Duration::hours(1)),
        };
        let inc_scan = get_power_bi_workspaces_to_scan(&WorkspacesToScanInput {
            state: Some(&state),
            plan: &inc_plan,
            listed_ids: &["w-over".to_string(), "w-new".to_string()],
            changed_ids: None,
            pick_up: &pick_ups.pick_up,
            expired_workspace_ids: &pick_ups.expired_workspace_ids,
            now,
        });
        assert_eq!(inc_scan, vec!["w-over", "w-exp", "w-new"]);

        // Full daily plan covers overdue, changed, picked_up skip, unknown workspace, incomplete, and aged.
        let listed = vec![
            "w-over".to_string(),
            "w-over".to_string(),
            "w-changed".to_string(),
            "w-pick".to_string(),
            "w-unseen".to_string(),
            "w-inc".to_string(),
            "w-aged".to_string(),
            "w-fresh".to_string(),
        ];
        let changed = vec!["w-changed".to_string()];
        let full_scan = get_power_bi_workspaces_to_scan(&WorkspacesToScanInput {
            state: Some(&state),
            plan: &plan,
            listed_ids: &listed,
            changed_ids: Some(&changed),
            pick_up: &pick_ups.pick_up,
            expired_workspace_ids: &pick_ups.expired_workspace_ids,
            now,
        });
        assert!(full_scan.contains(&"w-over".to_string()));
        assert!(full_scan.contains(&"w-changed".to_string()));
        assert!(!full_scan.contains(&"w-pick".to_string()));
        assert!(full_scan.contains(&"w-unseen".to_string()));
        assert!(full_scan.contains(&"w-inc".to_string()));
        assert!(full_scan.contains(&"w-aged".to_string()));

        // Merge with completed, pending, and failed scans.
        let merged = merge_power_bi_workspaces(
            &state.workspaces,
            true,
            &[
                "w-pick".to_string(),
                "w-new".to_string(),
                "w-fail".to_string(),
            ],
            &[
                PowerBiScanMerge {
                    workspace_ids: vec!["w-new".to_string()],
                    read: Some(vec![sample_ws("w-new", Some(&recent), false)]),
                    pending: None,
                },
                PowerBiScanMerge {
                    workspace_ids: vec!["w-pick".to_string()],
                    read: None,
                    pending: Some(PowerBiPendingScan {
                        scan_id: "s-run".to_string(),
                        workspace_ids: vec!["w-pick".to_string()],
                        started_at: recent.clone(),
                    }),
                },
                PowerBiScanMerge {
                    workspace_ids: vec!["w-fail".to_string()],
                    read: None,
                    pending: None,
                },
            ],
        );
        assert_eq!(merged.pending_scans.len(), 1);
        assert_eq!(merged.pending_workspace_ids, vec!["w-fail".to_string()]);
        assert_eq!(merged.workspaces.len(), 2);

        // Round-trip write_power_bi_read_state -> read_power_bi_read_state.
        let written = write_power_bi_read_state(&state, 50);
        assert!(written.is_some());
        let parsed = read_power_bi_read_state(written.as_ref());
        assert!(parsed.is_some());
        assert!(read_power_bi_read_state(Some(&json!({"version": 99}))).is_none());
    }
}

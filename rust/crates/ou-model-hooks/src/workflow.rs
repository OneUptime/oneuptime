//! Hooks for `Workflow` (Node's `WorkflowService`).
//!
//! - Validates `webhookSigningSecret` (`whsec_` prefix + standard Base64 decoding to 16..=512 bytes),
//!   strips caller-supplied `isWebhookSigningSecretSet` and `graphRevision`, and stamps
//!   `isWebhookSigningSecretSet` in `on_create_permitted` / `on_update_permitted`.
//! - Normalizes `runAs` (`Default`, `ProjectOwner`, `CustomRole`), clears `runAsCustomRoleId` when
//!   not `CustomRole`, strips caller `runAsGiven*` columns, and stamps `runAsGivenAt` /
//!   `runAsGivenByUserId` / `runAsGivenByApiKeyId` when raised.
//! - Generates `webhookSecretKey` (UUID v4) on create (`PgService::protect_write_columns`
//!   computes the keyed `webhookSecretKeyHash` and `incomingEmailSecretKeyHash` lookup hashes).
//! - Denormalizes `triggerId` and `triggerArguments` from `graph`.
//! - Counts each save of a `graph` in the workflow's own `graphRevision`, and holds a save made to
//!   a revision (`misc_data_props.graphRevision`) to it: `409 Conflict` where somebody else saved
//!   the graph since.

use crate::js;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::{DateTime, Utc};
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnUpdate, PgRow, PgService, UpdateBy, WriteSource,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Prefix required on Standard Webhooks signing secrets.
pub const WEBHOOK_SIGNING_SECRET_PREFIX: &str = "whsec_";

const MIN_SIGNING_SECRET_BYTES: usize = 16;
const MAX_SIGNING_SECRET_BYTES: usize = 512;

const SERVER_ONLY_WORKFLOW_COLUMNS: &[&str] = &[
    "isWebhookSigningSecretSet",
    "graphRevision",
    "runAsGivenAt",
    "runAsGivenByUserId",
    "runAsGivenByUser",
    "runAsGivenByApiKeyId",
    "runAsGivenByApiKey",
    "webhookSecretKeyHash",
    "incomingEmailSecretKeyHash",
    "triggerId",
    "triggerArguments",
];

const VALID_RUN_AS: &[&str] = &["Default", "ProjectOwner", "CustomRole"];

const GRAPH_REVISION_NOT_A_NUMBER_PROBLEM: &str = "miscDataProps.graphRevision is the Graph Revision you read the workflow at: a whole number, 0 or more.";
const GRAPH_REVISION_WITHOUT_GRAPH_PROBLEM: &str = "miscDataProps.graphRevision says which graph a save of the graph was made to: send it with the graph.";
const GRAPH_REVISION_ONE_WORKFLOW_PROBLEM: &str =
    "A graph saved against a revision is saved to one workflow at a time.";
const GRAPH_CHANGED_WHILE_SAVING_PROBLEM: &str = "The workflow changed while its graph was being saved, so this save was not made. Save it again.";

/// The largest whole number JavaScript counts one by one (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Clone)]
struct WorkflowCreateCarry {
    is_webhook_signing_secret_set: bool,
    webhook_secret_key: String,
    run_as: String,
    graph_trigger: Option<(Option<String>, Value)>,
}

/// Pre-save snapshot of one workflow whose graph is being updated, carried from
/// `on_before_update` to `on_update_success` so `WorkflowVersion` history can record an
/// `Earlier` baseline (if none exists yet) and the new saved version.
#[derive(Debug, Clone)]
struct GraphSaveSnapshot {
    workflow_id: Uuid,
    project_id: String,
    previous_graph: Value,
}

#[derive(Debug, Clone)]
struct WorkflowUpdateCarry {
    graph_saves: Vec<GraphSaveSnapshot>,
    new_graph: Value,
}

/// How many of a workflow's versions are kept (`WORKFLOW_VERSIONS_KEPT`).
const WORKFLOW_VERSIONS_KEPT: i64 = 100;

/// Grouping window in milliseconds for consecutive edits by the same person
/// (`WORKFLOW_VERSION_GROUPING_WINDOW_IN_MS` = 10 minutes).
const WORKFLOW_VERSION_GROUPING_WINDOW_MS: i64 = 10 * 60 * 1000;

/// Maximum change description lines kept on one `WorkflowVersion` row.
const MAX_VERSION_CHANGE_LINES: usize = 25;

/// Canvas-only keys stripped from a React Flow node before storing/fingerprinting.
const CARD_KEYS_NOT_SAVED: &[&str] = &[
    "selected",
    "dragging",
    "positionAbsolute",
    "width",
    "height",
    "resizing",
];

/// Canvas-only keys stripped from `node.data` before storing/fingerprinting.
const STEP_KEYS_NOT_SAVED: &[&str] = &["metadata", "error", "onClick", "issueSummary"];

/// Canvas-only keys stripped from React Flow edges before storing/fingerprinting.
const CONNECTION_KEYS_NOT_SAVED: &[&str] = &["type", "style", "markerEnd", "selected", "animated"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkflowVersionSeen {
    id: String,
    version_number: i64,
    version_type: String,
    graph_fingerprint: String,
    saved_by_user_id: Option<String>,
    saved_through: Option<String>,
    created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WorkflowVersionWrite {
    Nothing,
    TakeIntoNewest {
        id: String,
        version_number: i64,
    },
    Add {
        version_number: i64,
        version_type: &'static str,
        restored_from_version_number: Option<i64>,
    },
}

fn read_graph_object(graph: &Value) -> Option<Map<String, Value>> {
    match graph {
        Value::Object(obj) => Some(obj.clone()),
        Value::String(s) => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|v| v.as_object().cloned()),
        _ => None,
    }
}

fn copy_without(record: &Map<String, Value>, omit: &[&str]) -> Map<String, Value> {
    record
        .iter()
        .filter(|(k, _)| !omit.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn is_placeholder_node(node: &Map<String, Value>) -> bool {
    node.get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("nodeType"))
        .and_then(Value::as_str)
        == Some("PlaceholderNode")
}

/// Strips transient React Flow canvas state from a workflow graph (`toSavedWorkflowGraph`).
fn to_saved_workflow_graph(graph: &Value) -> Value {
    let Some(obj) = read_graph_object(graph) else {
        return json!({ "nodes": [], "edges": [] });
    };
    let nodes: Vec<Value> = obj
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|node| {
            let mut copy = copy_without(node, CARD_KEYS_NOT_SAVED);
            if let Some(data_obj) = copy.get("data").and_then(Value::as_object) {
                copy.insert(
                    "data".to_string(),
                    Value::Object(copy_without(data_obj, STEP_KEYS_NOT_SAVED)),
                );
            }
            Value::Object(copy)
        })
        .collect();
    let edges: Vec<Value> = obj
        .get("edges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|edge| Value::Object(copy_without(edge, CONNECTION_KEYS_NOT_SAVED)))
        .collect();
    json!({ "nodes": nodes, "edges": edges })
}

/// Deterministic JSON serialization with object keys sorted lexicographically (`stableStringify`).
fn stable_stringify(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            let mut out = String::from("{");
            for (idx, (k, v)) in sorted.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let encoded_key = serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string());
                out.push_str(&encoded_key);
                out.push(':');
                out.push_str(&stable_stringify(v));
            }
            out.push('}');
            out
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&stable_stringify(item));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
    }
}

fn read_position(node: &Map<String, Value>) -> Value {
    let Some(pos) = node.get("position").and_then(Value::as_object) else {
        return Value::Null;
    };
    let x = pos
        .get("x")
        .filter(|v| v.is_number())
        .cloned()
        .unwrap_or(Value::Null);
    let y = pos
        .get("y")
        .filter(|v| v.is_number())
        .cloned()
        .unwrap_or(Value::Null);
    json!({ "x": x, "y": y })
}

/// Canonical graph key matching Node's `getWorkflowGraphKey`.
fn get_workflow_graph_key(graph: &Value, ignore_positions: bool) -> String {
    let obj = read_graph_object(graph);
    let mut cards: Vec<(String, Value)> = obj
        .as_ref()
        .and_then(|o| o.get("nodes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|n| !is_placeholder_node(n))
        .map(|node| {
            let id = node
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let node_type = node
                .get("type")
                .and_then(Value::as_str)
                .map_or(Value::Null, |s| Value::String(s.to_string()));
            let data = node
                .get("data")
                .and_then(Value::as_object)
                .map(|d| Value::Object(copy_without(d, STEP_KEYS_NOT_SAVED)))
                .unwrap_or_else(|| Value::Object(Map::new()));
            let mut card = Map::new();
            card.insert("id".to_string(), Value::String(id.clone()));
            card.insert("type".to_string(), node_type);
            card.insert("data".to_string(), data);
            if !ignore_positions {
                card.insert("position".to_string(), read_position(node));
            }
            (id, Value::Object(card))
        })
        .collect();
    cards.sort_by(|a, b| a.0.cmp(&b.0));

    let card_ids: BTreeSet<&str> = cards.iter().map(|(id, _)| id.as_str()).collect();
    let mut connections: Vec<String> = obj
        .as_ref()
        .and_then(|o| o.get("edges"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|edge| {
            let src = edge.get("source").and_then(Value::as_str).unwrap_or_default();
            let dst = edge.get("target").and_then(Value::as_str).unwrap_or_default();
            card_ids.contains(src) && card_ids.contains(dst)
        })
        .map(|edge| {
            let conn = json!({
                "source": edge.get("source").and_then(Value::as_str).unwrap_or_default(),
                "sourceHandle": edge.get("sourceHandle").and_then(Value::as_str).unwrap_or_default(),
                "target": edge.get("target").and_then(Value::as_str).unwrap_or_default(),
                "targetHandle": edge.get("targetHandle").and_then(Value::as_str).unwrap_or_default(),
            });
            stable_stringify(&conn)
        })
        .collect();
    connections.sort();

    let card_values: Vec<Value> = cards.into_iter().map(|(_, v)| v).collect();
    let conn_values: Vec<Value> = connections.into_iter().map(Value::String).collect();
    stable_stringify(&json!({
        "nodes": card_values,
        "edges": conn_values,
    }))
}

/// SHA-256 hex fingerprint matching `WorkflowVersionService.getGraphFingerprint`.
fn graph_fingerprint(graph: &Value) -> String {
    let key = get_workflow_graph_key(graph, false);
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    hex::encode(hasher.finalize())
}

fn step_label(node: &Map<String, Value>) -> String {
    let data = node.get("data").and_then(Value::as_object);
    let title = data
        .and_then(|d| {
            d.get("title")
                .or_else(|| d.get("id"))
                .or_else(|| d.get("metadataId"))
        })
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty());
    title
        .or_else(|| node.get("id").and_then(Value::as_str))
        .unwrap_or("step")
        .to_string()
}

/// Summarizes what changed between `before` and `after` graphs as plain lines (max 25) and total count.
fn describe_graph_changes(
    before: &Value,
    after: &Value,
    include_moves: bool,
) -> (Vec<String>, i64) {
    let collect_nodes = |g: &Value| -> BTreeMap<String, Map<String, Value>> {
        read_graph_object(g)
            .and_then(|o| o.get("nodes").and_then(Value::as_array).cloned())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_object().cloned())
            .filter(|n| !is_placeholder_node(n))
            .filter_map(|n| {
                let id = n.get("id").and_then(Value::as_str)?.to_string();
                Some((id, n))
            })
            .collect()
    };
    let collect_edges =
        |g: &Value, ids: &BTreeSet<&str>| -> BTreeSet<(String, String, String, String)> {
            read_graph_object(g)
                .and_then(|o| o.get("edges").and_then(Value::as_array).cloned())
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_object().cloned())
                .filter_map(|e| {
                    let src = e.get("source").and_then(Value::as_str)?.to_string();
                    let dst = e.get("target").and_then(Value::as_str)?.to_string();
                    if !ids.contains(src.as_str()) || !ids.contains(dst.as_str()) {
                        return None;
                    }
                    let sh = e
                        .get("sourceHandle")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let th = e
                        .get("targetHandle")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    Some((src, sh, dst, th))
                })
                .collect()
        };

    let before_nodes = collect_nodes(before);
    let after_nodes = collect_nodes(after);
    let mut lines: Vec<String> = Vec::new();
    let mut moved_count: usize = 0;

    for (id, node) in &after_nodes {
        if !before_nodes.contains_key(id) {
            lines.push(format!("Added {}", step_label(node)));
        }
    }
    for (id, node) in &before_nodes {
        if !after_nodes.contains_key(id) {
            lines.push(format!("Removed {}", step_label(node)));
        }
    }
    for (id, after_node) in &after_nodes {
        let Some(before_node) = before_nodes.get(id) else {
            continue;
        };
        let before_data = before_node
            .get("data")
            .and_then(Value::as_object)
            .map(|d| Value::Object(copy_without(d, STEP_KEYS_NOT_SAVED)))
            .unwrap_or(Value::Null);
        let after_data = after_node
            .get("data")
            .and_then(Value::as_object)
            .map(|d| Value::Object(copy_without(d, STEP_KEYS_NOT_SAVED)))
            .unwrap_or(Value::Null);
        if stable_stringify(&before_data) != stable_stringify(&after_data) {
            lines.push(format!("Updated {}", step_label(after_node)));
        } else if include_moves
            && stable_stringify(&read_position(before_node))
                != stable_stringify(&read_position(after_node))
        {
            moved_count += 1;
        }
    }

    let before_ids: BTreeSet<&str> = before_nodes.keys().map(String::as_str).collect();
    let after_ids: BTreeSet<&str> = after_nodes.keys().map(String::as_str).collect();
    let before_edges = collect_edges(before, &before_ids);
    let after_edges = collect_edges(after, &after_ids);

    for edge in after_edges.difference(&before_edges) {
        let src_label = after_nodes
            .get(&edge.0)
            .map(step_label)
            .unwrap_or_else(|| edge.0.clone());
        let dst_label = after_nodes
            .get(&edge.2)
            .map(step_label)
            .unwrap_or_else(|| edge.2.clone());
        lines.push(format!("Connected {src_label} to {dst_label}"));
    }
    for edge in before_edges.difference(&after_edges) {
        let src_label = before_nodes
            .get(&edge.0)
            .map(step_label)
            .unwrap_or_else(|| edge.0.clone());
        let dst_label = before_nodes
            .get(&edge.2)
            .map(step_label)
            .unwrap_or_else(|| edge.2.clone());
        lines.push(format!("Disconnected {src_label} from {dst_label}"));
    }

    if include_moves && moved_count > 0 && lines.is_empty() {
        lines.push(if moved_count == 1 {
            "Moved 1 step".to_string()
        } else {
            format!("Moved {moved_count} steps")
        });
    }

    let total = i64::try_from(lines.len()).unwrap_or(i64::MAX);
    lines.truncate(MAX_VERSION_CHANGE_LINES);
    (lines, total)
}

/// Pure decision function matching `WorkflowVersionPolicy.decideWorkflowVersionWrite`.
fn decide_workflow_version_write(
    newest: Option<&WorkflowVersionSeen>,
    fingerprint: &str,
    earlier_with_same_graph: Option<i64>,
    saved_by_user_id: Option<&str>,
    saved_through: Option<WriteSource>,
    now: DateTime<Utc>,
) -> WorkflowVersionWrite {
    let Some(newest) = newest else {
        return WorkflowVersionWrite::Add {
            version_number: 1,
            version_type: "Changed",
            restored_from_version_number: None,
        };
    };

    if newest.graph_fingerprint == fingerprint {
        return WorkflowVersionWrite::Nothing;
    }

    if let Some(earlier_num) = earlier_with_same_graph {
        return WorkflowVersionWrite::Add {
            version_number: newest.version_number + 1,
            version_type: "Restored",
            restored_from_version_number: Some(earlier_num),
        };
    }

    let can_take_in = newest.version_type == "Changed"
        && saved_through.is_none()
        && newest.saved_through.is_none()
        && saved_by_user_id.is_some()
        && newest.saved_by_user_id.as_deref() == saved_by_user_id
        && newest.created_at.is_some_and(|created| {
            let age_ms = (now - created).num_milliseconds();
            (0..WORKFLOW_VERSION_GROUPING_WINDOW_MS).contains(&age_ms)
        });

    if can_take_in {
        return WorkflowVersionWrite::TakeIntoNewest {
            id: newest.id.clone(),
            version_number: newest.version_number,
        };
    }

    WorkflowVersionWrite::Add {
        version_number: newest.version_number + 1,
        version_type: "Changed",
        restored_from_version_number: None,
    }
}

fn oldest_version_kept(newest_version_number: i64) -> i64 {
    (newest_version_number - WORKFLOW_VERSIONS_KEPT + 1).max(1)
}

fn parse_rfc3339_utc(val: Option<&Value>) -> Option<DateTime<Utc>> {
    val.and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

struct WorkflowVersionRow<'a> {
    workflow_id: &'a str,
    project_id: &'a str,
    version_number: i64,
    version_type: &'a str,
    restored_from_version_number: Option<i64>,
    graph: &'a Value,
    changes: &'a [String],
    change_count: i64,
    user_id: Option<&'a str>,
    /// What saved it for that person, where it was not their own hand: Ask AI.
    saved_through: Option<WriteSource>,
}

async fn write_workflow_version(
    service: &PgService,
    entry: &WorkflowVersionRow<'_>,
) -> Result<(), DbError> {
    let Some(table) = find_table("WorkflowVersion") else {
        return Ok(());
    };
    let mut row = Map::new();
    row.insert(
        "projectId".to_string(),
        Value::String(entry.project_id.to_string()),
    );
    row.insert(
        "workflowId".to_string(),
        Value::String(entry.workflow_id.to_string()),
    );
    row.insert(
        "versionNumber".to_string(),
        Value::from(entry.version_number),
    );
    row.insert(
        "versionType".to_string(),
        Value::String(entry.version_type.to_string()),
    );
    row.insert("graph".to_string(), entry.graph.clone());
    row.insert(
        "graphFingerprint".to_string(),
        Value::String(graph_fingerprint(entry.graph)),
    );
    row.insert(
        "changes".to_string(),
        Value::Array(entry.changes.iter().cloned().map(Value::String).collect()),
    );
    row.insert("changeCount".to_string(), Value::from(entry.change_count));
    if let Some(restored) = entry.restored_from_version_number {
        row.insert(
            "restoredFromVersionNumber".to_string(),
            Value::from(restored),
        );
    }
    if let Some(uid) = entry.user_id.filter(|s| !s.is_empty()) {
        row.insert(
            "createdByUserId".to_string(),
            Value::String(uid.to_string()),
        );
    }
    if let Some(source) = entry.saved_through {
        row.insert("savedThrough".to_string(), json!(source));
    }
    service
        .create(table, row, &InteractionProps::root_no_hooks(), Vec::new())
        .await?;
    Ok(())
}

async fn record_workflow_created_version(
    service: &PgService,
    workflow_id: &str,
    project_id: &str,
    raw_graph: &Value,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let graph = to_saved_workflow_graph(raw_graph);
    let empty = json!({ "nodes": [], "edges": [] });
    let (changes, change_count) = describe_graph_changes(&empty, &graph, false);
    write_workflow_version(
        service,
        &WorkflowVersionRow {
            workflow_id,
            project_id,
            version_number: 1,
            version_type: "Created",
            restored_from_version_number: None,
            graph: &graph,
            changes: &changes,
            change_count,
            user_id: props.user_id.as_deref(),
            saved_through: props.write_source,
        },
    )
    .await
}

async fn find_newest_version(
    service: &PgService,
    workflow_id: &str,
) -> Result<Option<(WorkflowVersionSeen, Value)>, DbError> {
    let Some(table) = find_table("WorkflowVersion") else {
        return Ok(None);
    };
    let query = Map::from_iter([(
        "workflowId".to_string(),
        Value::String(workflow_id.to_string()),
    )]);
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("versionNumber".to_string(), Value::Bool(true)),
        ("versionType".to_string(), Value::Bool(true)),
        ("graphFingerprint".to_string(), Value::Bool(true)),
        ("graph".to_string(), Value::Bool(true)),
        ("createdByUserId".to_string(), Value::Bool(true)),
        ("savedThrough".to_string(), Value::Bool(true)),
        ("createdAt".to_string(), Value::Bool(true)),
    ]);
    let sort = Map::from_iter([(
        "versionNumber".to_string(),
        Value::String("DESC".to_string()),
    )]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            Some(&sort),
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    let Some(row) = found.rows.into_iter().next() else {
        return Ok(None);
    };
    let seen = WorkflowVersionSeen {
        id: row
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        version_number: row
            .get("versionNumber")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        version_type: row
            .get("versionType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        graph_fingerprint: row
            .get("graphFingerprint")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        saved_by_user_id: row
            .get("createdByUserId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        saved_through: row
            .get("savedThrough")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        created_at: parse_rfc3339_utc(row.get("createdAt")),
    };
    let graph = row
        .get("graph")
        .cloned()
        .unwrap_or_else(|| json!({ "nodes": [], "edges": [] }));
    Ok(Some((seen, graph)))
}

async fn record_workflow_graph_save(
    service: &PgService,
    snapshot: &GraphSaveSnapshot,
    raw_new_graph: &Value,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Some(table) = find_table("WorkflowVersion") else {
        return Ok(());
    };
    let workflow_id = snapshot.workflow_id.to_string();
    let newest_opt = find_newest_version(service, &workflow_id).await?;

    // If a pre-existing workflow has no version history yet, record its pre-save graph as v1 (`Earlier`).
    let (newest, newest_graph) = match newest_opt {
        Some((seen, graph)) => (Some(seen), graph),
        None => {
            let earlier_graph = to_saved_workflow_graph(&snapshot.previous_graph);
            write_workflow_version(
                service,
                &WorkflowVersionRow {
                    workflow_id: &workflow_id,
                    project_id: &snapshot.project_id,
                    version_number: 1,
                    version_type: "Earlier",
                    restored_from_version_number: None,
                    graph: &earlier_graph,
                    changes: &[],
                    change_count: 0,
                    user_id: None,
                    saved_through: None,
                },
            )
            .await?;
            match find_newest_version(service, &workflow_id).await? {
                Some((seen, graph)) => (Some(seen), graph),
                None => (None, earlier_graph),
            }
        }
    };

    let saved_graph = to_saved_workflow_graph(raw_new_graph);
    let fingerprint = graph_fingerprint(&saved_graph);

    let earlier_match = if let Some(ref newest_seen) = newest {
        if newest_seen.graph_fingerprint != fingerprint {
            let query = Map::from_iter([
                ("workflowId".to_string(), Value::String(workflow_id.clone())),
                (
                    "graphFingerprint".to_string(),
                    Value::String(fingerprint.clone()),
                ),
                (
                    "versionNumber".to_string(),
                    json!({ "_type": "LessThan", "value": newest_seen.version_number }),
                ),
            ]);
            let select = Map::from_iter([("versionNumber".to_string(), Value::Bool(true))]);
            let sort = Map::from_iter([(
                "versionNumber".to_string(),
                Value::String("DESC".to_string()),
            )]);
            service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    Some(&sort),
                    0,
                    1,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows
                .first()
                .and_then(|r| r.get("versionNumber"))
                .and_then(Value::as_i64)
        } else {
            None
        }
    } else {
        None
    };

    let decision = decide_workflow_version_write(
        newest.as_ref(),
        &fingerprint,
        earlier_match,
        props.user_id.as_deref().filter(|s| !s.is_empty()),
        props.write_source,
        Utc::now(),
    );

    match decision {
        WorkflowVersionWrite::Nothing => Ok(()),
        WorkflowVersionWrite::TakeIntoNewest { id, version_number } => {
            let prev_query = Map::from_iter([
                ("workflowId".to_string(), Value::String(workflow_id.clone())),
                (
                    "versionNumber".to_string(),
                    json!({ "_type": "LessThan", "value": version_number }),
                ),
            ]);
            let prev_select = Map::from_iter([("graph".to_string(), Value::Bool(true))]);
            let prev_sort = Map::from_iter([(
                "versionNumber".to_string(),
                Value::String("DESC".to_string()),
            )]);
            let previous_graph = service
                .find_by(
                    table,
                    prev_query,
                    Some(&prev_select),
                    Some(&prev_sort),
                    0,
                    1,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows
                .into_iter()
                .next()
                .and_then(|r| r.get("graph").cloned())
                .unwrap_or_else(|| json!({ "nodes": [], "edges": [] }));

            let (changes, change_count) =
                describe_graph_changes(&previous_graph, &saved_graph, true);
            let mut patch = Map::new();
            patch.insert("graph".to_string(), saved_graph);
            patch.insert("graphFingerprint".to_string(), Value::String(fingerprint));
            patch.insert(
                "changes".to_string(),
                Value::Array(changes.into_iter().map(Value::String).collect()),
            );
            patch.insert("changeCount".to_string(), Value::from(change_count));
            let mut update = UpdateBy::new(
                Map::from_iter([("_id".to_string(), Value::String(id))]),
                patch,
                InteractionProps::root_no_hooks(),
            );
            update.limit = 1;
            service.update_by(table, update).await?;
            Ok(())
        }
        WorkflowVersionWrite::Add {
            version_number,
            version_type,
            restored_from_version_number,
        } => {
            let (changes, change_count) = describe_graph_changes(&newest_graph, &saved_graph, true);
            write_workflow_version(
                service,
                &WorkflowVersionRow {
                    workflow_id: &workflow_id,
                    project_id: &snapshot.project_id,
                    version_number,
                    version_type,
                    restored_from_version_number,
                    graph: &saved_graph,
                    changes: &changes,
                    change_count,
                    user_id: props.user_id.as_deref(),
                    saved_through: props.write_source,
                },
            )
            .await?;

            // Prune versions older than the newest WORKFLOW_VERSIONS_KEPT (100).
            let oldest = oldest_version_kept(version_number);
            if oldest > 1 {
                let delete_query = Map::from_iter([
                    ("workflowId".to_string(), Value::String(workflow_id.clone())),
                    (
                        "versionNumber".to_string(),
                        json!({ "_type": "LessThan", "value": oldest }),
                    ),
                ]);
                let mut delete = DeleteBy::new(delete_query, InteractionProps::root_no_hooks());
                delete.limit = 10_000;
                if let Err(err) = service.delete_by(table, delete).await {
                    tracing::warn!(
                        workflow_id = %workflow_id,
                        oldest_version_kept = oldest,
                        error = %err,
                        "WorkflowHooks: failed to prune old WorkflowVersion rows"
                    );
                }
            }
            Ok(())
        }
    }
}

/// Model hooks for `Workflow`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WorkflowHooks;

fn strip_server_managed_columns(data: &mut PgRow) {
    for col in SERVER_ONLY_WORKFLOW_COLUMNS {
        data.remove(*col);
    }
}

/// Validates a non-empty `webhookSigningSecret`: must start with `whsec_` and decode as standard
/// Base64 to 16..=512 bytes.
fn validate_webhook_signing_secret(raw: &str) -> Result<String, DbError> {
    let trimmed = js::trim(raw);
    let Some(encoded) = trimmed.strip_prefix(WEBHOOK_SIGNING_SECRET_PREFIX) else {
        return Err(DbError::BadData(
            "Webhook signing secret must start with 'whsec_' followed by base64-encoded bytes."
                .to_string(),
        ));
    };
    if encoded.is_empty() {
        return Err(DbError::BadData(
            "Webhook signing secret must contain valid base64 bytes after 'whsec_'.".to_string(),
        ));
    }
    let decoded = BASE64_STANDARD.decode(encoded).map_err(|_| {
        DbError::BadData(
            "Webhook signing secret must contain valid base64 after 'whsec_'.".to_string(),
        )
    })?;
    if decoded.len() < MIN_SIGNING_SECRET_BYTES || decoded.len() > MAX_SIGNING_SECRET_BYTES {
        return Err(DbError::BadData(format!(
            "Webhook signing secret must decode to between {MIN_SIGNING_SECRET_BYTES} and {MAX_SIGNING_SECRET_BYTES} bytes."
        )));
    }
    Ok(trimmed.to_string())
}

/// Extracts `(triggerId, triggerArguments)` from a workflow `graph` JSON object, matching
/// `WorkflowService.saveTriggerFromGraph`.
fn extract_trigger_from_graph(graph: &Value) -> Option<(Option<String>, Value)> {
    let obj = graph.as_object()?;
    let nodes = obj.get("nodes")?.as_array()?;

    let mut trigger_id: Option<String> = None;
    let mut trigger_args = Value::Object(Map::new());

    for node in nodes {
        let Some(node_data) = node.get("data").and_then(Value::as_object) else {
            continue;
        };
        let is_trigger = node_data
            .get("componentType")
            .and_then(Value::as_str)
            .is_some_and(|t| t == "Trigger");
        let is_real_node = node_data
            .get("nodeType")
            .and_then(Value::as_str)
            .is_none_or(|t| t == "Node");
        if is_trigger && is_real_node {
            trigger_id = node_data
                .get("metadataId")
                .or_else(|| node_data.get("componentId"))
                .and_then(Value::as_str)
                .map(js::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            trigger_args = node_data
                .get("arguments")
                .cloned()
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| Value::Object(Map::new()));
        }
    }

    Some((trigger_id, trigger_args))
}

fn normalize_run_as_value(value: Option<&Value>) -> Result<String, DbError> {
    let Some(val) = value else {
        return Ok("Default".to_string());
    };
    if val.is_null() {
        return Ok("Default".to_string());
    }
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData(
            "runAs must be one of Default, ProjectOwner, or CustomRole.".to_string(),
        ));
    };
    let trimmed = js::trim(s);
    if trimmed.is_empty() {
        return Ok("Default".to_string());
    }
    if !VALID_RUN_AS.contains(&trimmed) {
        return Err(DbError::BadData(format!(
            "Invalid runAs value '{trimmed}'. Valid values are Default, ProjectOwner, CustomRole."
        )));
    }
    Ok(trimmed.to_string())
}

/// The revision a save of the graph says it was made to (`readBasedOnGraphRevision`): `None` when
/// it names none, and is made over whatever the workflow holds.
fn based_on_graph_revision(misc_data_props: &Map<String, Value>) -> Result<Option<i64>, DbError> {
    let revision = match misc_data_props.get("graphRevision") {
        None | Some(Value::Null) => return Ok(None),
        // A number JSON writes as `3.0` is the whole number 3.
        Some(Value::Number(sent)) => sent
            .as_f64()
            .filter(|number| number.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(number))
            .map(|number| number as i64),
        // At most 15 digits, so the number it is stays exact.
        Some(Value::String(sent)) => Some(js::trim(sent))
            .filter(|digits| (1..=15).contains(&digits.len()))
            .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|digits| digits.parse().ok()),
        Some(_) => None,
    };
    revision
        .map(Some)
        .ok_or_else(|| DbError::BadData(GRAPH_REVISION_NOT_A_NUMBER_PROBLEM.to_string()))
}

/// A workflow's revision as read: 0 for a row without one.
fn stored_graph_revision(row: &PgRow) -> i64 {
    row.get("graphRevision")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// Why a save made to an older graph was not made (`getStaleGraphRevisionProblem`).
fn stale_graph_revision(based_on: i64, current: i64) -> DbError {
    DbError::Conflict(format!(
        "Someone else saved this workflow's graph after you read it, so this save was not made: it was made to revision {based_on}, and the workflow is at revision {current} now. Read the workflow again and make your change to its graph, or save without miscDataProps.graphRevision to replace what they saved."
    ))
}

/// Holds a save made to the graph at the revision `based_on` to it (`holdGraphSaveToRevision`):
/// refused when the workflow is at another one. Otherwise the write names the row's version as it
/// was just read, which the `UPDATE` asks again: a save landing between this check and the write
/// makes the write reach no row (`refuse_graph_save_that_missed_its_row`).
fn hold_graph_save_to_revision(
    update_by: &mut UpdateBy,
    rows: &[PgRow],
    based_on: i64,
) -> Result<(), DbError> {
    let row = match rows {
        [] => return Ok(()),
        [row] => row,
        _ => {
            return Err(DbError::BadData(
                GRAPH_REVISION_ONE_WORKFLOW_PROBLEM.to_string(),
            ))
        }
    };
    let current = stored_graph_revision(row);
    if current != based_on {
        return Err(stale_graph_revision(based_on, current));
    }
    if let Some(version) = row.get("version").filter(|version| version.is_number()) {
        update_by
            .query
            .insert("version".to_string(), version.clone());
    }
    Ok(())
}

/// A save held to the revision `based_on` that did not reach `workflow_id`: the workflow was
/// written between the check and the write, by another save of its graph or by anything else,
/// which moves its version too. Refused, so the sender reads it again and decides. A workflow
/// deleted meanwhile is answered as a missing one, as any update of a row that is gone.
async fn refuse_graph_save_that_missed_its_row(
    ctx: HookContext<'_>,
    workflow_id: Uuid,
    based_on: i64,
) -> Result<(), DbError> {
    let found = ctx
        .service
        .find_by(
            ctx.table,
            Map::from_iter([("_id".to_string(), Value::String(workflow_id.to_string()))]),
            Some(&Map::from_iter([(
                "graphRevision".to_string(),
                Value::Bool(true),
            )])),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    match found.rows.first().map(stored_graph_revision) {
        None => Ok(()),
        Some(current) if current == based_on => Err(DbError::Conflict(
            GRAPH_CHANGED_WHILE_SAVING_PROBLEM.to_string(),
        )),
        Some(current) => Err(stale_graph_revision(based_on, current)),
    }
}

fn stamp_run_as_giver(data: &mut PgRow, run_as: &str, props: &InteractionProps) {
    if run_as == "Default" {
        data.insert("runAsGivenAt".to_string(), Value::Null);
        data.insert("runAsGivenByUserId".to_string(), Value::Null);
        data.insert("runAsGivenByApiKeyId".to_string(), Value::Null);
    } else {
        data.insert(
            "runAsGivenAt".to_string(),
            Value::String(Utc::now().to_rfc3339()),
        );
        match props.user_id.as_deref().filter(|s| !s.is_empty()) {
            Some(uid) => {
                data.insert(
                    "runAsGivenByUserId".to_string(),
                    Value::String(uid.to_string()),
                );
            }
            None => {
                data.insert("runAsGivenByUserId".to_string(), Value::Null);
            }
        }
        match props.api_key_id.as_deref().filter(|s| !s.is_empty()) {
            Some(kid) => {
                data.insert(
                    "runAsGivenByApiKeyId".to_string(),
                    Value::String(kid.to_string()),
                );
            }
            None => {
                data.insert("runAsGivenByApiKeyId".to_string(), Value::Null);
            }
        }
    }
}

#[async_trait]
impl ModelHooks for WorkflowHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        strip_server_managed_columns(&mut create_by.data);

        // webhookSigningSecret validation & normalization
        let mut is_webhook_signing_secret_set = false;
        if let Some(raw_val) = create_by.data.get("webhookSigningSecret").cloned() {
            if raw_val.is_null() {
                create_by.data.remove("webhookSigningSecret");
            } else {
                let Some(s) = raw_val.as_str() else {
                    return Err(DbError::BadData(
                        "webhookSigningSecret must be a string.".to_string(),
                    ));
                };
                if js::trim(s).is_empty() {
                    create_by.data.remove("webhookSigningSecret");
                } else {
                    let validated = validate_webhook_signing_secret(s)?;
                    create_by
                        .data
                        .insert("webhookSigningSecret".to_string(), Value::String(validated));
                    is_webhook_signing_secret_set = true;
                }
            }
        }

        // runAs normalization
        let run_as = normalize_run_as_value(create_by.data.get("runAs"))?;
        create_by
            .data
            .insert("runAs".to_string(), Value::String(run_as.clone()));
        if run_as != "CustomRole" {
            create_by
                .data
                .insert("runAsCustomRoleId".to_string(), Value::Null);
            create_by.data.remove("runAsCustomRole");
        } else {
            let role_id = read_consistent(
                &create_by.data,
                &["runAsCustomRoleId", "runAsCustomRole"],
                "Custom Role",
            )?;
            if role_id.is_none() {
                return Err(DbError::BadData(
                    "runAsCustomRoleId is required when runAs is set to CustomRole.".to_string(),
                ));
            }
        }

        // webhookSecretKey (NO_CREATE for non-root, so stamp in on_create_permitted)
        let supplied_secret = if create_by.props.is_root {
            create_by
                .data
                .get("webhookSecretKey")
                .and_then(Value::as_str)
                .map(js::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        } else {
            create_by.data.remove("webhookSecretKey");
            None
        };
        let webhook_secret_key = supplied_secret.unwrap_or_else(|| Uuid::new_v4().to_string());

        let graph_trigger = create_by
            .data
            .get("graph")
            .and_then(extract_trigger_from_graph);

        let carry = WorkflowCreateCarry {
            is_webhook_signing_secret_set,
            webhook_secret_key,
            run_as,
            graph_trigger,
        };

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create
            .carry_forward
            .get::<WorkflowCreateCarry>()
            .cloned()
        else {
            return Ok(());
        };
        let props = on_create.create_by.props.clone();
        let data = &mut on_create.create_by.data;

        data.insert(
            "isWebhookSigningSecretSet".to_string(),
            Value::Bool(carry.is_webhook_signing_secret_set),
        );
        data.insert("graphRevision".to_string(), Value::from(0));
        data.insert(
            "webhookSecretKey".to_string(),
            Value::String(carry.webhook_secret_key),
        );

        if carry.run_as != "Default" {
            stamp_run_as_giver(data, &carry.run_as, &props);
        }

        if let Some((trigger_id, trigger_args)) = carry.graph_trigger {
            data.insert(
                "triggerId".to_string(),
                trigger_id.map_or(Value::Null, Value::String),
            );
            data.insert("triggerArguments".to_string(), trigger_args);
        }

        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let workflow_id = created.get("_id").and_then(Value::as_str);
        let project_id = created.get("projectId").and_then(Value::as_str);
        if let (Some(wf_id), Some(proj_id)) = (workflow_id, project_id) {
            let graph = created
                .get("graph")
                .or_else(|| on_create.create_by.data.get("graph"))
                .cloned()
                .unwrap_or_else(|| json!({ "nodes": [], "edges": [] }));
            let props = &on_create.create_by.props;
            if let Err(err) =
                record_workflow_created_version(ctx.service, wf_id, proj_id, &graph, props).await
            {
                tracing::error!(
                    workflow_id = wf_id,
                    project_id = proj_id,
                    %err,
                    "Could not record the first version of created workflow"
                );
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        strip_server_managed_columns(&mut update_by.data);

        // webhookSigningSecret handling
        if let Some(raw_val) = update_by.data.get("webhookSigningSecret").cloned() {
            if !raw_val.is_null() {
                let Some(s) = raw_val.as_str() else {
                    return Err(DbError::BadData(
                        "webhookSigningSecret must be a string.".to_string(),
                    ));
                };
                if js::trim(s).is_empty() {
                    // Empty update preserves existing signing secret.
                    update_by.data.remove("webhookSigningSecret");
                } else {
                    let validated = validate_webhook_signing_secret(s)?;
                    update_by
                        .data
                        .insert("webhookSigningSecret".to_string(), Value::String(validated));
                }
            }
        }

        // runAs handling
        let mut custom_role_needs_existing_check = false;
        if update_by.data.contains_key("runAs") {
            let run_as = normalize_run_as_value(update_by.data.get("runAs"))?;
            update_by
                .data
                .insert("runAs".to_string(), Value::String(run_as.clone()));
            if run_as != "CustomRole" {
                update_by
                    .data
                    .insert("runAsCustomRoleId".to_string(), Value::Null);
                update_by.data.remove("runAsCustomRole");
            } else {
                let role_id = read_consistent(
                    &update_by.data,
                    &["runAsCustomRoleId", "runAsCustomRole"],
                    "Custom Role",
                )?;
                if role_id.is_none() {
                    custom_role_needs_existing_check = true;
                }
            }
        }

        // A revision to save against says which graph a save of the graph was made to: asked of
        // anything else it would guard nothing, and whoever sent it would think it did.
        let updates_graph = update_by.data.contains_key("graph");
        if based_on_graph_revision(&update_by.misc_data_props)?.is_some() && !updates_graph {
            return Err(DbError::BadData(
                GRAPH_REVISION_WITHOUT_GRAPH_PROBLEM.to_string(),
            ));
        }

        let mut graph_saves: Vec<GraphSaveSnapshot> = Vec::new();
        if updates_graph || custom_role_needs_existing_check {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
                ("graph".to_string(), Value::Bool(true)),
                ("runAsCustomRoleId".to_string(), Value::Bool(true)),
            ]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;

            if custom_role_needs_existing_check {
                for row in &rows {
                    let has_existing_role = row
                        .get("runAsCustomRoleId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    if !has_existing_role {
                        return Err(DbError::BadData(
                            "runAsCustomRoleId is required when runAs is set to CustomRole."
                                .to_string(),
                        ));
                    }
                }
            }

            if updates_graph {
                for row in &rows {
                    let id_str = row.get("_id").and_then(Value::as_str);
                    let project_id = row.get("projectId").and_then(Value::as_str);
                    if let (Some(id_str), Some(project_id)) = (id_str, project_id) {
                        if let Ok(workflow_id) = Uuid::parse_str(id_str) {
                            graph_saves.push(GraphSaveSnapshot {
                                workflow_id,
                                project_id: project_id.to_string(),
                                previous_graph: row
                                    .get("graph")
                                    .cloned()
                                    .unwrap_or_else(|| json!({ "nodes": [], "edges": [] })),
                            });
                        }
                    }
                }
            }
        }

        if let Some(new_graph) = update_by.data.get("graph").cloned() {
            let carry = WorkflowUpdateCarry {
                graph_saves,
                new_graph,
            };
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(carry),
            ));
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        apply_signing_secret_update_flags(&mut update_by.data);

        if let Some(run_as) = update_by
            .data
            .get("runAs")
            .and_then(Value::as_str)
            .map(ToString::to_string)
        {
            let props = update_by.props.clone();
            stamp_run_as_giver(&mut update_by.data, &run_as, &props);
        }

        if let Some(graph) = update_by.data.get("graph").cloned() {
            if let Some(based_on) = based_on_graph_revision(&update_by.misc_data_props)? {
                let select = Map::from_iter(
                    ["_id", "graphRevision", "version"]
                        .map(|column| (column.to_string(), Value::Bool(true))),
                );
                let rows = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
                    .await?;
                hold_graph_save_to_revision(update_by, &rows, based_on)?;
            }
            // One more save of each workflow's own graph, counted by the database in the row's
            // write: two saves landing together count two, and one save of several workflows
            // moves each on by one from where it was.
            update_by.row_write_sql.insert(
                "graphRevision".to_string(),
                r#""graphRevision" + 1"#.to_string(),
            );

            if let Some((trigger_id, trigger_args)) = extract_trigger_from_graph(&graph) {
                update_by.data.insert(
                    "triggerId".to_string(),
                    trigger_id.map_or(Value::Null, Value::String),
                );
                update_by
                    .data
                    .insert("triggerArguments".to_string(), trigger_args);
            } else if graph.is_null() {
                update_by.data.insert("triggerId".to_string(), Value::Null);
                update_by
                    .data
                    .insert("triggerArguments".to_string(), Value::Object(Map::new()));
            }
        }

        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update
            .carry_forward
            .get::<WorkflowUpdateCarry>()
            .cloned()
        else {
            return Ok(());
        };
        // A save held to a revision that did not land is refused before anything else.
        if let (Some(based_on), [save]) = (
            based_on_graph_revision(&on_update.update_by.misc_data_props)?,
            carry.graph_saves.as_slice(),
        ) {
            if !updated_ids.contains(&save.workflow_id) {
                return refuse_graph_save_that_missed_its_row(ctx, save.workflow_id, based_on)
                    .await;
            }
        }
        let props = &on_update.update_by.props;
        for snapshot in &carry.graph_saves {
            if !updated_ids.contains(&snapshot.workflow_id) {
                continue;
            }
            if let Err(err) =
                record_workflow_graph_save(ctx.service, snapshot, &carry.new_graph, props).await
            {
                tracing::error!(
                    workflow_id = %snapshot.workflow_id,
                    project_id = %snapshot.project_id,
                    %err,
                    "Could not record a version of updated workflow"
                );
            }
        }
        Ok(())
    }
}

fn apply_signing_secret_update_flags(data: &mut Map<String, Value>) {
    if let Some(secret_val) = data.get("webhookSigningSecret") {
        let is_set = !secret_val.is_null();
        data.insert("isWebhookSigningSecretSet".to_string(), Value::Bool(is_set));
        // Saving a new signing secret clears any prior refusal left by the old/missing
        // secret so the trigger's panel immediately returns to "waiting" (Node's
        // `WorkflowService.onUpdateSuccess` `signingSecretSaved` handling, E2E
        // `HuntressIncidents.spec.ts:444`).
        if is_set {
            data.insert("lastWebhookError".to_string(), Value::Null);
            data.insert("lastWebhookErrorAt".to_string(), Value::Null);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn sample_graph(title: &str, x: i64, selected: bool) -> Value {
        json!({
            "nodes": [
                {
                    "id": "n1",
                    "type": "node",
                    "position": { "x": x, "y": 50 },
                    "selected": selected,
                    "width": 200,
                    "data": {
                        "id": "manual-1",
                        "metadataId": "manual",
                        "componentType": "Trigger",
                        "nodeType": "Node",
                        "title": title,
                        "metadata": { "heavy": true },
                        "arguments": {}
                    }
                }
            ],
            "edges": []
        })
    }

    #[test]
    fn graph_fingerprint_ignores_canvas_selection_and_metadata() {
        let g1 = sample_graph("Manual", 100, false);
        let g2 = sample_graph("Manual", 100, true);
        assert_eq!(graph_fingerprint(&g1), graph_fingerprint(&g2));

        let saved = to_saved_workflow_graph(&g2);
        assert!(saved["nodes"][0].get("selected").is_none());
        assert!(saved["nodes"][0].get("width").is_none());
        assert!(saved["nodes"][0]["data"].get("metadata").is_none());
    }

    #[test]
    fn graph_fingerprint_changes_when_step_changes() {
        let g1 = sample_graph("Manual", 100, false);
        let g2 = sample_graph("Webhook", 100, false);
        assert_ne!(graph_fingerprint(&g1), graph_fingerprint(&g2));
    }

    #[test]
    fn describe_changes_reports_add_update_and_move() {
        let empty = json!({ "nodes": [], "edges": [] });
        let g1 = sample_graph("Manual", 100, false);
        let (lines, count) = describe_graph_changes(&empty, &g1, false);
        assert_eq!(count, 1);
        assert_eq!(lines, vec!["Added Manual".to_string()]);

        let g_moved = sample_graph("Manual", 240, false);
        let (move_lines, move_count) = describe_graph_changes(&g1, &g_moved, true);
        assert_eq!(move_count, 1);
        assert_eq!(move_lines, vec!["Moved 1 step".to_string()]);

        let g_changed = sample_graph("Manual Updated", 100, false);
        let (upd_lines, upd_count) = describe_graph_changes(&g1, &g_changed, true);
        assert_eq!(upd_count, 1);
        assert_eq!(upd_lines, vec!["Updated Manual Updated".to_string()]);
    }

    #[test]
    fn version_policy_handles_identical_restore_grouping_and_new_version() {
        let now = Utc::now();
        let newest = WorkflowVersionSeen {
            id: "v2".to_string(),
            version_number: 2,
            version_type: "Changed".to_string(),
            graph_fingerprint: "fp-2".to_string(),
            saved_by_user_id: Some("u1".to_string()),
            saved_through: None,
            created_at: Some(now - Duration::minutes(3)),
        };

        // 1. Same fingerprint -> Nothing
        assert_eq!(
            decide_workflow_version_write(Some(&newest), "fp-2", None, Some("u1"), None, now),
            WorkflowVersionWrite::Nothing
        );

        // 2. Matches earlier version -> Restored
        assert_eq!(
            decide_workflow_version_write(Some(&newest), "fp-1", Some(1), Some("u1"), None, now),
            WorkflowVersionWrite::Add {
                version_number: 3,
                version_type: "Restored",
                restored_from_version_number: Some(1),
            }
        );

        // 3. Same user within 10-minute window -> TakeIntoNewest
        assert_eq!(
            decide_workflow_version_write(Some(&newest), "fp-3", None, Some("u1"), None, now),
            WorkflowVersionWrite::TakeIntoNewest {
                id: "v2".to_string(),
                version_number: 2,
            }
        );

        // 4. Different user -> new Changed version
        assert_eq!(
            decide_workflow_version_write(Some(&newest), "fp-3", None, Some("u2"), None, now),
            WorkflowVersionWrite::Add {
                version_number: 3,
                version_type: "Changed",
                restored_from_version_number: None,
            }
        );

        // 5. Past 10-minute grouping window -> new Changed version
        let old_newest = WorkflowVersionSeen {
            created_at: Some(now - Duration::minutes(11)),
            ..newest.clone()
        };
        assert_eq!(
            decide_workflow_version_write(Some(&old_newest), "fp-3", None, Some("u1"), None, now),
            WorkflowVersionWrite::Add {
                version_number: 3,
                version_type: "Changed",
                restored_from_version_number: None,
            }
        );

        // 6. Ask AI save is never folded into user's burst
        assert_eq!(
            decide_workflow_version_write(
                Some(&newest),
                "fp-3",
                None,
                Some("u1"),
                Some(WriteSource::AskAi),
                now
            ),
            WorkflowVersionWrite::Add {
                version_number: 3,
                version_type: "Changed",
                restored_from_version_number: None,
            }
        );

        // 7. Retention cutoff keeps newest 100 versions
        assert_eq!(oldest_version_kept(100), 1);
        assert_eq!(oldest_version_kept(101), 2);
        assert_eq!(oldest_version_kept(150), 51);
    }

    #[test]
    fn webhook_signing_secret_validation_matches_standard_webhooks() {
        let valid_secret = format!("whsec_{}", BASE64_STANDARD.encode([7u8; 32]));
        assert!(validate_webhook_signing_secret(&valid_secret).is_ok());
        assert!(validate_webhook_signing_secret("not_whsec").is_err());
        assert!(validate_webhook_signing_secret("whsec_").is_err());
        assert!(validate_webhook_signing_secret("whsec_c2hvcnQ=").is_err());
    }

    #[test]
    fn saving_signing_secret_clears_prior_webhook_refusal_for_huntress_panel() {
        let valid_secret = format!("whsec_{}", BASE64_STANDARD.encode([9u8; 32]));
        let mut save_data = Map::from_iter([(
            "webhookSigningSecret".to_string(),
            Value::String(valid_secret),
        )]);
        apply_signing_secret_update_flags(&mut save_data);
        assert_eq!(
            save_data.get("isWebhookSigningSecretSet"),
            Some(&Value::Bool(true))
        );
        assert_eq!(save_data.get("lastWebhookError"), Some(&Value::Null));
        assert_eq!(save_data.get("lastWebhookErrorAt"), Some(&Value::Null));

        let mut clear_data = Map::from_iter([("webhookSigningSecret".to_string(), Value::Null)]);
        apply_signing_secret_update_flags(&mut clear_data);
        assert_eq!(
            clear_data.get("isWebhookSigningSecretSet"),
            Some(&Value::Bool(false))
        );
        assert!(clear_data.get("lastWebhookError").is_none());
    }
}

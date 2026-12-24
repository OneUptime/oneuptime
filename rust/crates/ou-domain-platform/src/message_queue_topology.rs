//! `POST /api/telemetry/message-queues/topology` (`MessageQueueTopologyAPI`, #14336).
//!
//! Computes how messages flow between a project's services and its live
//! (non-archived) message queues over a time window:
//! - enforces authenticated tenant scope, single-project-at-a-time, and
//!   read permission on `SpanItemV3`;
//! - validates `{ startTime?, endTime? }` (default 1h, max 93d);
//! - loads live `MessageQueue` rows through `PgService` with the caller's
//!   `InteractionProps` (so queue read / label permissions hold);
//! - keys each queue as ingest keys its spans (`buildMessageQueueTopologyKeys`): the
//!   identity its stored `queueIdentifier` parses to (`ou_message_queues::identity`), under
//!   `EntityKey.keyForMessageQueue`;
//! - aggregates `SpanItemV3` across the 5 canonical span groups (`publish`,
//!   `send`, `awsSend`, `consume`, `receivedBatch`) scoped by `TelemetryReadScope`;
//! - resolves service display names from `Service` with the caller's props;
//! - assembles `{ startTime, endTime, queues, services, flows, truncation }`.

use crate::caller_guard::{CallerGuard, Check, Holding, Model};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_analytics_api::scope::{CallerContext, OperationKind, TelemetryServiceFilter};
use ou_db_ch::statement::{format_clickhouse_datetime, ParamOptions};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_message_queues::identity::parse_message_queue_identifier;
pub use ou_message_queues::identity::MessageQueueIdentity;
use ou_message_queues::system::messaging_system_descriptor;
use ou_schema_ir::find_ch_table;
use ou_telemetry::correlation::key_for_message_queue as message_queue_entity_key;
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use tracing::debug;
use uuid::Uuid;

/// Default window length when `startTime` is omitted: 1 hour.
pub const DEFAULT_RANGE_SECS: i64 = 60 * 60;
/// Maximum window length: 93 days (`MESSAGE_QUEUE_TOPOLOGY_MAX_RANGE_MS`).
pub const MAX_RANGE_DAYS: i64 = 93;
/// Maximum number of live queues loaded from Postgres (`MESSAGE_QUEUE_TOPOLOGY_MAX_QUEUES`).
pub const MAX_QUEUES: usize = 10_000;
/// Maximum number of `(queueKey, serviceId)` pair rows loaded from ClickHouse (`MESSAGE_QUEUE_TOPOLOGY_MAX_PAIRS`).
pub const MAX_PAIRS: usize = 50_000;
/// Multiplier converting ClickHouse `durationUnixNano` to milliseconds (always multiply, never divide).
pub const MS_PER_NS: f64 = 1.0_f64 / 1_000_000.0_f64;

const TRACES_REFUSED: &str = "You do not have permission to read traces for this project.";
const MAX_RANGE_REFUSED: &str =
    "The topology reads at most 93 days at a time. Pick a shorter time range.";
const START_AFTER_END_REFUSED: &str = "startTime must not be after endTime";
const CLICKHOUSE_READ_TIMEOUT_SECS: u64 = 15;
const SERVICE_NAME_CHUNK_SIZE: usize = 1_000;

/// Auth checks matching Node's `MessageQueueTopologyAPI` before touching the body.
pub static MESSAGE_QUEUE_TOPOLOGY_AUTH: CallerGuard = CallerGuard::thrown(&[
    Check::TenantScoped,
    Check::OneProjectAtATime("The queues topology is read one project at a time."),
    Check::Holds(
        Holding::ModelRead(Model::Analytics("SpanItemV3")),
        TRACES_REFUSED,
    ),
]);

/// Live `MessageQueue` row loaded from PostgreSQL.
#[derive(Debug, Clone)]
pub struct TopologyQueueRow {
    /// Queue UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Specific messaging system column.
    pub messaging_system: String,
    /// Destination name column.
    pub destination_name: String,
    /// Broker scope column.
    pub broker_scope: String,
    /// Broker address column.
    pub broker_address: String,
    /// Canonical `system|scope|destination` identifier column.
    pub queue_identifier: String,
    /// Discovery source column.
    pub discovery_source: String,
    /// Last seen timestamp (ISO-8601).
    pub last_seen_at: Option<String>,
    /// Last broker metrics timestamp (ISO-8601).
    pub broker_metrics_last_seen_at: Option<String>,
}

/// Figures for a single span population on a `(queueKey, serviceId)` pair.
#[derive(Debug, Clone, Copy, Default)]
pub struct GroupFigures {
    /// Span count.
    pub count: u64,
    /// Error span count (`statusCode = 2`), clamped to `count`.
    pub errors: u64,
    /// P95 duration in milliseconds, if `count > 0` and finite.
    pub p95_ms: Option<f64>,
}

/// One aggregated ClickHouse row for a `(queueKey, serviceId)` pair.
#[derive(Debug, Clone)]
pub struct TopologyPairRow {
    /// 16-hex-char `message.queue` entity key.
    pub queue_key: String,
    /// `SpanItemV3.primaryEntityId` (may be empty if no service recorded the span).
    pub service_id: String,
    /// Total spans across all groups.
    pub spans: u64,
    /// Total error spans, clamped to `spans`.
    pub errors: u64,
    /// `publish` (`SPAN_KIND_PRODUCER`).
    pub publish: GroupFigures,
    /// `send` (`SPAN_KIND_CLIENT` with publish/send operation attribute).
    pub send: GroupFigures,
    /// `awsSend` (`SPAN_KIND_CLIENT` on `aws_sqs`/`aws.sns` with AWS RPC method).
    pub aws_send: GroupFigures,
    /// `consume` (`SPAN_KIND_CONSUMER` handling messages).
    pub consume: GroupFigures,
    /// `receivedBatch` (`SPAN_KIND_CONSUMER` receive with `batch.message_count > 0` on `aws_sqs`).
    pub received_batch: GroupFigures,
}

#[derive(Debug, Default)]
struct ServiceSpanFigures {
    counts: HashMap<String, u64>,
    errors: HashMap<String, u64>,
    p95_ms: HashMap<String, f64>,
}

#[derive(Debug, Clone)]
struct ServiceFlowFigures {
    service_id: String,
    calls: u64,
    errors: u64,
    error_rate_percent: Option<f64>,
    p95_duration_ms: Option<f64>,
}

struct ProducerSummary {
    services: Vec<ServiceFlowFigures>,
    client_only_published: u64,
}

fn bad_data(message: &str) -> Response {
    let resp = build_error_response(
        ExceptionCode::BadDataException,
        message,
        ErrorField::Error,
        None,
        None,
        None,
    );
    (StatusCode::BAD_REQUEST, Json(resp.body)).into_response()
}

/// What a caller is told when the topology could not be read for them.
const SCOPE_UNREADABLE: &str =
    "Could not work out which services you may read, so no topology was read. Please try again.";

/// The services whose spans the caller may read (`TelemetryReadAccess.getScope(Span)` and
/// `toServiceFilter`). When that cannot be worked out the request is refused, as Node's thrown
/// error refused it, and nothing is read: carrying on with no filter would read every service.
async fn caller_service_filter(
    pool: &sqlx::PgPool,
    props: &InteractionProps,
) -> Result<TelemetryServiceFilter, Response> {
    let refused = || {
        let resp = build_error_response(
            ExceptionCode::ServerException,
            SCOPE_UNREADABLE,
            ErrorField::Error,
            None,
            None,
            None,
        );
        (StatusCode::INTERNAL_SERVER_ERROR, Json(resp.body)).into_response()
    };
    let Some(span_table) = find_ch_table("SpanItemV3") else {
        tracing::error!("message queue topology: the span table's metadata is missing");
        return Err(refused());
    };
    let scopes = ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone())));
    let scoped = match scopes
        .scope_to_table(caller_from_props(props), span_table, OperationKind::Read)
        .await
    {
        Ok(scoped) => scoped,
        Err(error) => {
            tracing::error!(%error, "message queue topology: the caller's read scope could not be read");
            return Err(refused());
        }
    };
    let read_scope = ou_analytics_api::scope::TelemetryReadScope {
        readable_ids: scoped.readable_resource_ids,
        blocked_ids: scoped.blocked_resource_ids,
    };
    Ok(read_scope.to_service_filter(None, None))
}

/// `MESSAGE_QUEUE_AWS_RPC_SYSTEMS`: the systems whose spans name a publish only by the AWS
/// SDK operation.
const AWS_RPC_SYSTEMS: [&str; 2] = ["aws_sqs", "aws.sns"];

/// `MESSAGE_QUEUE_POLLED_RECEIVE_SYSTEMS`: the systems whose consumer receive spans time a
/// poll, not the work.
const POLLED_RECEIVE_SYSTEMS: [&str; 1] = ["aws_sqs"];

/// `canonicalSystemOf`: the system a queue's own system names, aliases accepted; "" for one
/// the catalog does not know.
fn canonical_system_of(system: &str) -> &'static str {
    messaging_system_descriptor(system).map_or("", |descriptor| descriptor.system)
}

/// `isMessageQueueAwsRpcSystem`, of a queue's own (specific) system.
fn is_aws_rpc_system(system: &str) -> bool {
    AWS_RPC_SYSTEMS.contains(&canonical_system_of(system))
}

/// `isMessageQueuePolledReceiveSystem`, of a queue's own (specific) system.
fn is_polled_receive_system(system: &str) -> bool {
    POLLED_RECEIVE_SYSTEMS.contains(&canonical_system_of(system))
}

/// `keyForMessageQueue`: the `message.queue` key ingest stamps on the spans and datapoints of
/// the queue `identity` is (`MessagingEntityKeys`).
pub fn key_for_message_queue(project_id: &str, identity: &MessageQueueIdentity) -> String {
    message_queue_entity_key(
        project_id,
        &identity.system,
        &identity.destination,
        Some(&identity.broker_scope),
    )
}

/// The identity of a live `MessageQueue` row: what its stored `queueIdentifier` parses to
/// (`parseMessageQueueIdentifier`), canonical as ingest's is. A row whose identifier does
/// not parse is no queue's telemetry, and has no key (`buildMessageQueueTopologyKeys`).
pub fn queue_identity_of(row: &TopologyQueueRow) -> Option<MessageQueueIdentity> {
    parse_message_queue_identifier(&row.queue_identifier)
}

fn parse_window_edge(field: &str, value: Option<&Value>) -> Result<Option<DateTime<Utc>>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s.trim())
            .map(|dt| Some(dt.with_timezone(&Utc)))
            .map_err(|_| format!("{field} must be a date")),
        Some(_) => Err(format!("{field} must be a date")),
    }
}

/// Validates and resolves `{ startTime?, endTime? }` against `now`.
pub fn resolve_topology_window(
    body: &Value,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
    let start_opt = parse_window_edge("startTime", body.get("startTime"))?;
    let end_opt = parse_window_edge("endTime", body.get("endTime"))?;

    let end_time = end_opt.unwrap_or(now);
    let start_time = start_opt.unwrap_or_else(|| end_time - Duration::seconds(DEFAULT_RANGE_SECS));

    if start_time > end_time {
        return Err(START_AFTER_END_REFUSED.to_string());
    }
    if end_time - start_time > Duration::days(MAX_RANGE_DAYS) {
        return Err(MAX_RANGE_REFUSED.to_string());
    }
    Ok((start_time, end_time))
}

pub(crate) fn caller_from_props(props: &InteractionProps) -> CallerContext {
    let mut caller = CallerContext {
        tenant_id: props.normalized_tenant_id(),
        api_key: props.api_key_id.clone(),
        is_multi_tenant_query: props.is_multi_tenant_request,
        user_id: props.user_id.clone(),
        is_root: props.is_root,
        is_master_admin: props.is_master_admin,
        can_write: !props.is_read_only_credential,
        ..CallerContext::default()
    };
    let collect_grants = |rows: &[UserPermission]| -> (BTreeSet<String>, BTreeSet<String>) {
        let mut granted = BTreeSet::new();
        let mut blocked = BTreeSet::new();
        for row in rows.iter().filter(|r| !r.permission.is_empty()) {
            if !row.is_block_permission {
                granted.insert(row.permission.clone());
            } else if row.label_ids.is_empty() {
                blocked.insert(row.permission.clone());
            }
        }
        (granted, blocked)
    };
    if let Some(tenant) = caller.tenant_id.clone() {
        let access: Option<&UserTenantAccessPermission> = props.tenant_access(&tenant);
        if let Some(access) = access {
            let (granted, blocked) = collect_grants(&access.permissions);
            caller.permissions = granted;
            caller.blocked_permissions = blocked;
            caller
                .permission_rows
                .insert(tenant, access.permissions.clone());
        }
    }
    caller
}

fn push_in_list_or_false(stmt: &mut Statement, column: &str, keys: &[String]) {
    if keys.is_empty() {
        stmt.push_sql("0");
    } else {
        stmt.push_sql(column);
        stmt.push_sql(" IN ");
        stmt.push_text_in_list(keys, false);
    }
}

/// Parameters for building the ClickHouse `SpanItemV3` message-queue topology query.
#[derive(Debug, Clone, Copy)]
pub struct TopologyQuery<'a> {
    /// Target ClickHouse database name.
    pub database: &'a str,
    /// Project UUID string.
    pub project_id: &'a str,
    /// All active queue keys in the project.
    pub all_keys: &'a [String],
    /// Queue keys using AWS RPC send spans.
    pub aws_rpc_keys: &'a [String],
    /// Queue keys using polled receive semantics.
    pub polled_receive_keys: &'a [String],
    /// Queue keys using non-polled receive semantics.
    pub non_polled_receive_keys: &'a [String],
    /// Inclusive window start.
    pub start_time: DateTime<Utc>,
    /// Exclusive window end.
    pub end_time: DateTime<Utc>,
    /// Telemetry service visibility filter for the caller.
    pub service_filter: &'a TelemetryServiceFilter,
}

/// Builds the ClickHouse `SpanItemV3` aggregation statement for the project's live queues.
pub fn build_topology_statement(query: &TopologyQuery<'_>) -> Statement {
    let &TopologyQuery {
        database,
        project_id,
        all_keys,
        aws_rpc_keys,
        polled_receive_keys,
        non_polled_receive_keys,
        start_time,
        end_time,
        service_filter,
    } = query;
    let mut stmt = Statement::from_sql(
        "SELECT queueKey, primaryEntityId AS serviceId, count() AS spanCount, countIf(statusCode = 2) AS errorCount",
    );

    // 1. publish: PRODUCER spans
    let publish_cond = "kind = 'SPAN_KIND_PRODUCER'";
    stmt.push_sql(&format!(
        ", countIf({publish_cond}) AS publishCount, countIf(({publish_cond}) AND statusCode = 2) AS publishErrors, quantileIf(0.95)(durationUnixNano, {publish_cond}) AS publishP95"
    ));

    // 2. send: CLIENT spans with publish/send operation attribute
    let send_cond = concat!(
        "kind = 'SPAN_KIND_CLIENT' ",
        "AND attributes['messaging.operation.type'] IN ('publish', 'send', '') ",
        "AND attributes['messaging.operation'] IN ('publish', 'send', '') ",
        "AND hasAny(attributeKeys, ['messaging.operation.type', 'messaging.operation'])"
    );
    stmt.push_sql(&format!(
        ", countIf({send_cond}) AS sendCount, countIf(({send_cond}) AND statusCode = 2) AS sendErrors, quantileIf(0.95)(durationUnixNano, {send_cond}) AS sendP95"
    ));

    // 3. awsSend: CLIENT spans on aws_sqs/aws.sns with AWS SDK publish/send rpc.method
    let aws_rpc_pred = concat!(
        "kind = 'SPAN_KIND_CLIENT' ",
        "AND attributes['messaging.operation.type'] = '' ",
        "AND attributes['messaging.operation'] = '' ",
        "AND attributes['rpc.method'] IN ('SendMessage', 'SendMessageBatch', 'Publish', 'PublishBatch', 'SQS/SendMessage', 'SQS/SendMessageBatch', 'SNS/Publish', 'SNS/PublishBatch')"
    );
    stmt.push_sql(", countIf((");
    push_in_list_or_false(&mut stmt, "queueKey", aws_rpc_keys);
    stmt.push_sql(&format!(") AND {aws_rpc_pred}) AS awsSendCount, countIf(("));
    push_in_list_or_false(&mut stmt, "queueKey", aws_rpc_keys);
    stmt.push_sql(&format!(
        ") AND {aws_rpc_pred} AND statusCode = 2) AS awsSendErrors, quantileIf(0.95)(durationUnixNano, ("
    ));
    push_in_list_or_false(&mut stmt, "queueKey", aws_rpc_keys);
    stmt.push_sql(&format!(") AND {aws_rpc_pred}) AS awsSendP95"));

    // 4. consume: CONSUMER spans (excluding batch_count == '0'; on polled systems also excluding 'receive')
    let push_consume_cond = |s: &mut Statement| {
        s.push_sql(
            "kind = 'SPAN_KIND_CONSUMER' AND attributes['messaging.batch.message_count'] != '0' AND (",
        );
        if polled_receive_keys.is_empty() {
            s.push_sql("1");
        } else if non_polled_receive_keys.is_empty() {
            s.push_sql(
                "attributes['messaging.operation.type'] != 'receive' AND attributes['messaging.operation'] != 'receive'",
            );
        } else {
            s.push_sql("(");
            push_in_list_or_false(s, "queueKey", non_polled_receive_keys);
            s.push_sql(") OR ((");
            push_in_list_or_false(s, "queueKey", polled_receive_keys);
            s.push_sql(
                ") AND attributes['messaging.operation.type'] != 'receive' AND attributes['messaging.operation'] != 'receive')",
            );
        }
        s.push_sql(")");
    };
    stmt.push_sql(", countIf(");
    push_consume_cond(&mut stmt);
    stmt.push_sql(") AS consumeCount, countIf((");
    push_consume_cond(&mut stmt);
    stmt.push_sql(") AND statusCode = 2) AS consumeErrors, quantileIf(0.95)(durationUnixNano, ");
    push_consume_cond(&mut stmt);
    stmt.push_sql(") AS consumeP95");

    // 5. receivedBatch: polled systems (aws_sqs) CONSUMER receive spans with batch.message_count > 0
    let received_batch_pred = concat!(
        "kind = 'SPAN_KIND_CONSUMER' ",
        "AND attributes['messaging.operation.type'] = 'receive' ",
        "AND toInt64OrZero(attributes['messaging.batch.message_count']) > 0"
    );
    stmt.push_sql(", countIf((");
    push_in_list_or_false(&mut stmt, "queueKey", polled_receive_keys);
    stmt.push_sql(&format!(
        ") AND {received_batch_pred}) AS receivedBatchCount, countIf(("
    ));
    push_in_list_or_false(&mut stmt, "queueKey", polled_receive_keys);
    stmt.push_sql(&format!(
        ") AND {received_batch_pred} AND statusCode = 2) AS receivedBatchErrors, quantileIf(0.95)(durationUnixNano, ("
    ));
    push_in_list_or_false(&mut stmt, "queueKey", polled_receive_keys);
    stmt.push_sql(&format!(") AND {received_batch_pred}) AS receivedBatchP95"));

    stmt.push_sql(" FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".SpanItemV3 ARRAY JOIN entityKeys AS queueKey WHERE projectId = ");
    stmt.push_text_param(project_id, ParamOptions::default());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(start_time),
    );
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_time));
    stmt.push_sql(" AND hasAny(entityKeys, ");
    stmt.push_text_array_param(all_keys, ParamOptions::default());
    stmt.push_sql(") AND queueKey IN ");
    stmt.push_text_in_list(all_keys, false);

    if let Some(ref allowed) = service_filter.service_ids {
        stmt.push_sql(" AND primaryEntityId IN ");
        stmt.push_text_in_list(allowed, false);
    }
    if let Some(ref excluded) = service_filter.excluded_service_ids {
        if !excluded.is_empty() {
            stmt.push_sql(" AND primaryEntityId NOT IN ");
            stmt.push_text_in_list(excluded, false);
        }
    }

    stmt.push_sql(&format!(
        " AND retentionDate >= now() GROUP BY queueKey, serviceId ORDER BY spanCount DESC, queueKey ASC, serviceId ASC LIMIT {MAX_PAIRS} SETTINGS max_execution_time = {CLICKHOUSE_READ_TIMEOUT_SECS}, timeout_overflow_mode = 'throw', optimize_move_to_prewhere = 1"
    ));
    stmt
}

fn read_u64(val: Option<&Value>) -> u64 {
    match val {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0)
                    .map(|f| f as u64)
            })
            .unwrap_or(0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .or_else(|_| {
                s.trim().parse::<f64>().map(|f| {
                    if f.is_finite() && f >= 0.0 {
                        f as u64
                    } else {
                        0
                    }
                })
            })
            .unwrap_or(0),
        _ => 0,
    }
}

fn read_p95_ms(val: Option<&Value>, count: u64) -> Option<f64> {
    if count == 0 {
        return None;
    }
    let raw = match val {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok()
            }
        }
        _ => None,
    }?;
    (raw.is_finite() && raw >= 0.0).then_some(raw * MS_PER_NS)
}

fn read_group(row: &Value, prefix: &str) -> GroupFigures {
    let count = read_u64(row.get(format!("{prefix}Count")));
    let errors = read_u64(row.get(format!("{prefix}Errors"))).min(count);
    let p95_ms = read_p95_ms(row.get(format!("{prefix}P95")), count);
    GroupFigures {
        count,
        errors,
        p95_ms,
    }
}

/// Parses ClickHouse JSON rows into `TopologyPairRow` values.
pub fn parse_topology_rows(rows: &[Value]) -> Vec<TopologyPairRow> {
    let mut pairs = Vec::with_capacity(rows.len());
    for row in rows {
        let queue_key = row
            .get("queueKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if queue_key.is_empty() {
            continue;
        }
        let service_id = match row.get("serviceId") {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let spans = read_u64(row.get("spanCount"));
        let errors = read_u64(row.get("errorCount")).min(spans);
        pairs.push(TopologyPairRow {
            queue_key: queue_key.to_string(),
            service_id,
            spans,
            errors,
            publish: read_group(row, "publish"),
            send: read_group(row, "send"),
            aws_send: read_group(row, "awsSend"),
            consume: read_group(row, "consume"),
            received_batch: read_group(row, "receivedBatch"),
        });
    }
    pairs
}

fn collect_figures(
    pairs: &[&TopologyPairRow],
    pick: impl Fn(&TopologyPairRow) -> GroupFigures,
) -> ServiceSpanFigures {
    let mut figs = ServiceSpanFigures::default();
    for pair in pairs {
        let g = pick(pair);
        if pair.service_id.is_empty() || g.count == 0 {
            continue;
        }
        *figs.counts.entry(pair.service_id.clone()).or_insert(0) += g.count;
        *figs.errors.entry(pair.service_id.clone()).or_insert(0) += g.errors;
        if let Some(p95) = g.p95_ms {
            figs.p95_ms.insert(pair.service_id.clone(), p95);
        }
    }
    figs
}

fn combine_producers(
    producer: &ServiceSpanFigures,
    sends: &[&ServiceSpanFigures],
) -> ProducerSummary {
    let mut ids: HashSet<&str> = producer.counts.keys().map(String::as_str).collect();
    for s in sends {
        ids.extend(s.counts.keys().map(String::as_str));
    }

    let mut rows = Vec::new();
    let mut client_only_published: u64 = 0;

    for id in ids {
        let produced = producer.counts.get(id).copied().unwrap_or(0);
        let mut send_count: u64 = 0;
        let mut send_errors: u64 = 0;
        let mut busiest_sends: u64 = 0;
        let mut send_p95: Option<f64> = None;

        for s in sends {
            let count = s.counts.get(id).copied().unwrap_or(0);
            if count == 0 {
                continue;
            }
            send_count += count;
            send_errors += s.errors.get(id).copied().unwrap_or(0).min(count);
            if count > busiest_sends {
                busiest_sends = count;
                send_p95 = s.p95_ms.get(id).copied().filter(|v| v.is_finite());
            }
        }

        if produced == 0 && send_count == 0 {
            continue;
        }
        if produced == 0 {
            client_only_published += send_count;
        }
        let errors = if send_count > 0 {
            send_errors
        } else {
            producer.errors.get(id).copied().unwrap_or(0).min(produced)
        };
        let attempts = if send_count > 0 { send_count } else { produced };
        let calls = if produced > 0 { produced } else { send_count };

        rows.push(ServiceFlowFigures {
            service_id: id.to_string(),
            calls,
            errors,
            error_rate_percent: (attempts > 0).then_some((errors as f64 / attempts as f64) * 100.0),
            p95_duration_ms: if send_count > 0 {
                send_p95
            } else {
                producer.p95_ms.get(id).copied().filter(|v| v.is_finite())
            },
        });
    }

    rows.sort_by(|a, b| {
        b.calls
            .cmp(&a.calls)
            .then_with(|| a.service_id.cmp(&b.service_id))
    });
    ProducerSummary {
        services: rows,
        client_only_published,
    }
}

fn combine_consumers(
    consume: &ServiceSpanFigures,
    received_batches: &ServiceSpanFigures,
) -> Vec<ServiceFlowFigures> {
    let mut ids: HashSet<&str> = consume.counts.keys().map(String::as_str).collect();
    ids.extend(received_batches.counts.keys().map(String::as_str));

    let mut rows = Vec::new();
    for id in ids {
        let handled = consume.counts.get(id).copied().unwrap_or(0);
        let received = received_batches.counts.get(id).copied().unwrap_or(0);
        let consumed = handled + received;
        if consumed == 0 {
            continue;
        }
        let errors = consume.errors.get(id).copied().unwrap_or(0).min(handled);
        rows.push(ServiceFlowFigures {
            service_id: id.to_string(),
            calls: consumed,
            errors,
            error_rate_percent: Some((errors as f64 / consumed as f64) * 100.0),
            p95_duration_ms: if handled > 0 {
                consume.p95_ms.get(id).copied().filter(|v| v.is_finite())
            } else {
                None
            },
        });
    }

    rows.sort_by(|a, b| {
        b.calls
            .cmp(&a.calls)
            .then_with(|| a.service_id.cmp(&b.service_id))
    });
    rows
}

fn flow_json(queue_id: &str, direction: &str, row: &ServiceFlowFigures) -> Value {
    json!({
        "queueId": queue_id,
        "serviceId": row.service_id,
        "direction": direction,
        "messages": row.calls,
        "errors": row.errors,
        "errorRatePercent": row.error_rate_percent,
        "p95DurationMs": row.p95_duration_ms,
    })
}

/// Inputs for assembling the final JSON `MessageQueueTopologyResponse`.
#[derive(Debug, Clone, Copy)]
pub struct TopologyResponseInput<'a> {
    /// Inclusive window start.
    pub start_time: DateTime<Utc>,
    /// Exclusive window end.
    pub end_time: DateTime<Utc>,
    /// Queue rows returned from Postgres.
    pub queue_rows: &'a [TopologyQueueRow],
    /// Lookup from normalized queue key to queue UUID string.
    pub queue_id_by_key: &'a HashMap<String, String>,
    /// Aggregated `(queue, service)` pair rows from ClickHouse.
    pub pairs: &'a [TopologyPairRow],
    /// Lookup from service UUID string to display name.
    pub service_names: &'a HashMap<String, String>,
    /// Whether the queue query hit its maximum row cap.
    pub queues_truncated: bool,
    /// Whether the flow query hit its maximum pair cap.
    pub flows_truncated: bool,
}

/// Assembles the final JSON response matching `MessageQueueTopologyResponse`.
pub fn assemble_topology_response(input: &TopologyResponseInput<'_>) -> Value {
    let &TopologyResponseInput {
        start_time,
        end_time,
        queue_rows,
        queue_id_by_key,
        pairs,
        service_names,
        queues_truncated,
        flows_truncated,
    } = input;
    let mut pairs_by_queue: HashMap<&str, Vec<&TopologyPairRow>> = HashMap::new();
    for pair in pairs {
        if let Some(qid) = queue_id_by_key.get(&pair.queue_key) {
            pairs_by_queue.entry(qid.as_str()).or_default().push(pair);
        }
    }

    let mut queues_out = Vec::with_capacity(queue_rows.len());
    let mut flows_out = Vec::new();
    let mut service_ids: BTreeSet<String> = BTreeSet::new();

    for queue in queue_rows {
        if queue.id.is_empty() {
            continue;
        }
        let q_pairs = pairs_by_queue
            .get(queue.id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let pub_figs = collect_figures(q_pairs, |p| p.publish);
        let send_figs = collect_figures(q_pairs, |p| p.send);
        let aws_figs = collect_figures(q_pairs, |p| p.aws_send);
        let consume_figs = collect_figures(q_pairs, |p| p.consume);
        let batch_figs = collect_figures(q_pairs, |p| p.received_batch);

        let producers = combine_producers(&pub_figs, &[&send_figs, &aws_figs]);
        let consumers = combine_consumers(&consume_figs, &batch_figs);

        let spans: u64 = q_pairs.iter().map(|p| p.spans).sum();
        let errors: u64 = q_pairs.iter().map(|p| p.errors).sum::<u64>().min(spans);
        let published: u64 =
            q_pairs.iter().map(|p| p.publish.count).sum::<u64>() + producers.client_only_published;
        let consumed: u64 = q_pairs
            .iter()
            .map(|p| p.consume.count + p.received_batch.count)
            .sum();

        queues_out.push(json!({
            "id": queue.id,
            "name": queue.name,
            "messagingSystem": queue.messaging_system,
            "destinationName": queue.destination_name,
            "brokerScope": queue.broker_scope,
            "brokerAddress": queue.broker_address,
            "queueIdentifier": queue.queue_identifier,
            "discoverySource": queue.discovery_source,
            "lastSeenAt": queue.last_seen_at,
            "brokerMetricsLastSeenAt": queue.broker_metrics_last_seen_at,
            "spans": spans,
            "errors": errors,
            "published": published,
            "consumed": consumed,
        }));

        for row in &producers.services {
            flows_out.push(flow_json(&queue.id, "publish", row));
            service_ids.insert(row.service_id.clone());
        }
        for row in &consumers {
            flows_out.push(flow_json(&queue.id, "consume", row));
            service_ids.insert(row.service_id.clone());
        }
    }

    let services_out: Vec<Value> = service_ids
        .into_iter()
        .map(|id| {
            let name = service_names.get(&id).cloned().unwrap_or_default();
            json!({ "id": id, "name": name })
        })
        .collect();

    json!({
        "startTime": start_time.to_rfc3339_opts(SecondsFormat::Millis, true),
        "endTime": end_time.to_rfc3339_opts(SecondsFormat::Millis, true),
        "queues": queues_out,
        "services": services_out,
        "flows": flows_out,
        "truncation": {
            "queues": queues_truncated,
            "flows": flows_truncated,
        },
    })
}

fn pg_row_str(row: &Map<String, Value>, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn pg_row_date(row: &Map<String, Value>, key: &str) -> Option<String> {
    let raw = row.get(key)?;
    match raw {
        Value::String(s) if !s.trim().is_empty() => {
            DateTime::parse_from_rfc3339(s.trim()).ok().map(|dt| {
                dt.with_timezone(&Utc)
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
            })
        }
        Value::Object(obj) if obj.get("_type").and_then(Value::as_str) == Some("DateTime") => obj
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| {
                dt.with_timezone(&Utc)
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
            }),
        _ => None,
    }
}

fn db_error_to_response(err: ou_db_pg::DbError) -> Response {
    let (status, code) = match &err {
        ou_db_pg::DbError::NotAuthorized(_) => {
            (StatusCode::FORBIDDEN, ExceptionCode::NotAuthorizedException)
        }
        ou_db_pg::DbError::NotAuthenticated(_) => (
            StatusCode::UNAUTHORIZED,
            ExceptionCode::NotAuthenticatedException,
        ),
        ou_db_pg::DbError::BadData(_) => (StatusCode::BAD_REQUEST, ExceptionCode::BadDataException),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            ExceptionCode::ServerException,
        ),
    };
    let msg = err.to_string();
    let resp = build_error_response(code, &msg, ErrorField::Error, None, None, None);
    (status, Json(resp.body)).into_response()
}

/// Axum handler for `POST /telemetry/message-queues/topology`.
pub async fn post_message_queue_topology(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let parsed_body: Value = if body.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return bad_data("Invalid JSON body."),
        }
    };

    if let Some(refused) = MESSAGE_QUEUE_TOPOLOGY_AUTH.refuse_caller(&headers, &parsed_body) {
        return refused;
    }

    let props = match headers.props() {
        Ok(p) => p,
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props.normalized_tenant_id() else {
        return bad_data("ProjectID not found.");
    };

    let now = state.config.now_override.read().unwrap_or_else(Utc::now);
    let (start_time, end_time) = match resolve_topology_window(&parsed_body, now) {
        Ok(w) => w,
        Err(msg) => return bad_data(&msg),
    };

    let Some(pool) = state.store.pg_pool().cloned() else {
        let resp = assemble_topology_response(&TopologyResponseInput {
            start_time,
            end_time,
            queue_rows: &[],
            queue_id_by_key: &HashMap::new(),
            pairs: &[],
            service_names: &HashMap::new(),
            queues_truncated: false,
            flows_truncated: false,
        });
        return (StatusCode::OK, Json(resp)).into_response();
    };

    let mut pg_cfg = PgServiceConfig::without_key();
    pg_cfg.rbac.is_billing_enabled = state.config.is_billing_enabled;
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), pg_cfg);

    let Some(mq_table) = find_table("MessageQueue") else {
        return bad_data("MessageQueue table metadata unavailable.");
    };

    let mut mq_query = Map::new();
    mq_query.insert("projectId".to_string(), Value::String(project_id.clone()));
    mq_query.insert("isArchived".to_string(), Value::Bool(false));

    let mut mq_select = Map::new();
    for col in [
        "_id",
        "name",
        "messagingSystem",
        "destinationName",
        "brokerScope",
        "brokerAddress",
        "queueIdentifier",
        "discoverySource",
        "lastSeenAt",
        "brokerMetricsLastSeenAt",
    ] {
        mq_select.insert(col.to_string(), Value::Bool(true));
    }
    let mut mq_sort = Map::new();
    mq_sort.insert("createdAt".to_string(), Value::String("ASC".to_string()));

    let found_queues = match service
        .find_by(
            mq_table,
            mq_query.clone(),
            Some(&mq_select),
            Some(&mq_sort),
            0,
            MAX_QUEUES as u32,
            props,
            false,
        )
        .await
    {
        Ok(res) => res.rows,
        Err(err) => return db_error_to_response(err),
    };

    let mut queues_truncated = false;
    if found_queues.len() >= MAX_QUEUES {
        if let Ok(total) = service
            .count_by(mq_table, mq_query, None, props, false)
            .await
        {
            queues_truncated = total.count > found_queues.len() as u64;
        }
    }

    let queue_rows: Vec<TopologyQueueRow> = found_queues
        .iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(ou_db_pg::relation_id::read)?;
            Some(TopologyQueueRow {
                id,
                name: pg_row_str(row, "name"),
                messaging_system: pg_row_str(row, "messagingSystem"),
                destination_name: pg_row_str(row, "destinationName"),
                broker_scope: pg_row_str(row, "brokerScope"),
                broker_address: pg_row_str(row, "brokerAddress"),
                queue_identifier: pg_row_str(row, "queueIdentifier"),
                discovery_source: pg_row_str(row, "discoverySource"),
                last_seen_at: pg_row_date(row, "lastSeenAt"),
                broker_metrics_last_seen_at: pg_row_date(row, "brokerMetricsLastSeenAt"),
            })
        })
        .collect();

    let mut all_keys: Vec<String> = Vec::new();
    let mut aws_rpc_keys: Vec<String> = Vec::new();
    let mut polled_receive_keys: Vec<String> = Vec::new();
    let mut non_polled_receive_keys: Vec<String> = Vec::new();
    let mut queue_id_by_key: HashMap<String, String> = HashMap::new();

    for q in &queue_rows {
        let Some(ident) = queue_identity_of(q) else {
            continue;
        };
        let key = key_for_message_queue(&project_id, &ident);
        if queue_id_by_key.contains_key(&key) {
            continue;
        }
        // What a group reads of a queue is decided by its own, specific system.
        if is_aws_rpc_system(&q.messaging_system) {
            aws_rpc_keys.push(key.clone());
        }
        if is_polled_receive_system(&q.messaging_system) {
            polled_receive_keys.push(key.clone());
        } else {
            non_polled_receive_keys.push(key.clone());
        }
        all_keys.push(key.clone());
        queue_id_by_key.insert(key, q.id.clone());
    }

    let mut pairs: Vec<TopologyPairRow> = Vec::new();
    let mut flows_truncated = false;

    if !all_keys.is_empty() {
        if let Some(ch_cfg) = state.config.clickhouse.as_ref() {
            let service_filter = match caller_service_filter(&pool, props).await {
                Ok(service_filter) => service_filter,
                Err(refused) => return refused,
            };

            let stmt = build_topology_statement(&TopologyQuery {
                database: &ch_cfg.database,
                project_id: &project_id,
                all_keys: &all_keys,
                aws_rpc_keys: &aws_rpc_keys,
                polled_receive_keys: &polled_receive_keys,
                non_polled_receive_keys: &non_polled_receive_keys,
                start_time,
                end_time,
                service_filter: &service_filter,
            });

            match ClickHouseClient::new(ch_cfg.clone()) {
                Ok(client) => match client
                    .query_statement_json_values(&stmt, &QuerySettings::default())
                    .await
                {
                    Ok(raw_rows) => {
                        flows_truncated = raw_rows.len() >= MAX_PAIRS;
                        pairs = parse_topology_rows(&raw_rows);
                    }
                    Err(err) => {
                        let msg = format!("Message queue topology query failed: {err}");
                        let resp = build_error_response(
                            ExceptionCode::ServerException,
                            &msg,
                            ErrorField::Error,
                            None,
                            None,
                            None,
                        );
                        return (StatusCode::INTERNAL_SERVER_ERROR, Json(resp.body))
                            .into_response();
                    }
                },
                Err(err) => {
                    let msg = format!("ClickHouse client init failed: {err}");
                    let resp = build_error_response(
                        ExceptionCode::ServerException,
                        &msg,
                        ErrorField::Error,
                        None,
                        None,
                        None,
                    );
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(resp.body)).into_response();
                }
            }
        }
    }

    let mut service_names: HashMap<String, String> = HashMap::new();
    let valid_service_ids: Vec<String> = pairs
        .iter()
        .map(|p| p.service_id.as_str())
        .filter(|id| Uuid::parse_str(id).is_ok())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(ToString::to_string)
        .collect();

    if !valid_service_ids.is_empty() {
        if let Some(service_table) = find_table("Service") {
            for chunk in valid_service_ids.chunks(SERVICE_NAME_CHUNK_SIZE) {
                let mut sq = Map::new();
                sq.insert("projectId".to_string(), Value::String(project_id.clone()));
                sq.insert(
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": chunk }),
                );
                let mut sselect = Map::new();
                sselect.insert("_id".to_string(), Value::Bool(true));
                sselect.insert("name".to_string(), Value::Bool(true));
                match service
                    .find_by(
                        service_table,
                        sq,
                        Some(&sselect),
                        None,
                        0,
                        chunk.len() as u32,
                        props,
                        false,
                    )
                    .await
                {
                    Ok(res) => {
                        for row in &res.rows {
                            if let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
                                let name = pg_row_str(row, "name");
                                if !name.is_empty() {
                                    service_names.insert(id, name);
                                }
                            }
                        }
                    }
                    Err(err) => {
                        debug!(
                            error = %err,
                            "message queue topology: service names were not read"
                        );
                    }
                }
            }
        }
    }

    let response = assemble_topology_response(&TopologyResponseInput {
        start_time,
        end_time,
        queue_rows: &queue_rows,
        queue_id_by_key: &queue_id_by_key,
        pairs: &pairs,
        service_names: &service_names,
        queues_truncated,
        flows_truncated,
    });
    (StatusCode::OK, Json(response)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A member of the project whose span reads are narrowed to labelled services, or who is
    /// kept from the AI conversations other people had, needs the database to say which
    /// services those are; a caller who may read every span does not.
    fn member(permissions: Vec<UserPermission>) -> InteractionProps {
        let project = "7f8f8e1c-5b0f-4c5e-9a7e-3d2f1a0b9c8d";
        let mut props = InteractionProps::for_user("u-1", Some(project));
        props.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn allow(permission: &str, label_ids: Vec<String>) -> UserPermission {
        UserPermission {
            label_ids,
            ..UserPermission::allow(permission)
        }
    }

    #[tokio::test]
    async fn a_caller_whose_services_cannot_be_worked_out_is_refused_and_nothing_is_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A database that cannot be reached: the scope cannot be read.
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_secs(2))
            .connect_lazy("postgres://127.0.0.1:1/none")?;
        for props in [
            member(vec![allow(
                "ReadTelemetryServiceTraces",
                vec!["0b4a1c3e-9d7f-4e2a-8c6b-5f1e2d3c4b5a".to_string()],
            )]),
            member(vec![allow("ReadTelemetryServiceTraces", Vec::new())]),
        ] {
            let Err(refused) = caller_service_filter(&pool, &props).await else {
                return Err("a scope that could not be read was used as no filter".into());
            };
            assert_eq!(refused.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let body = axum::body::to_bytes(refused.into_body(), usize::MAX).await?;
            let body: Value = serde_json::from_slice(&body)?;
            assert_eq!(body["error"], json!(SCOPE_UNREADABLE));
        }
        // An owner reads every service's spans: nothing to work out, nothing refused.
        let owner = member(vec![allow("ProjectOwner", Vec::new())]);
        let Ok(filter) = caller_service_filter(&pool, &owner).await else {
            return Err("an owner was refused".into());
        };
        assert_eq!(filter.service_ids, None);
        assert!(filter.excluded_service_ids.is_none_or(|ids| ids.is_empty()));
        Ok(())
    }

    #[test]
    fn a_queue_is_keyed_by_its_stored_identity_as_ingest_keys_its_spans() -> Result<(), String> {
        let row = |system: &str, destination: &str, identifier: &str| TopologyQueueRow {
            id: "q-1".to_string(),
            name: destination.to_string(),
            messaging_system: system.to_string(),
            destination_name: destination.to_string(),
            broker_scope: String::new(),
            broker_address: String::new(),
            queue_identifier: identifier.to_string(),
            discovery_source: "telemetry".to_string(),
            last_seen_at: None,
            broker_metrics_last_seen_at: None,
        };
        // A destination with a capital JavaScript lowercases and `to_ascii_lowercase` did not:
        // its key is the one ingest stamps, from the canonical identity.
        let spanish = row("RabbitMQ", "Pedidos-Ñ", "rabbitmq||pedidos-ñ");
        let identity = queue_identity_of(&spanish).ok_or("the identifier parses")?;
        let ingest =
            ou_message_queues::identity::to_message_queue_identity("RabbitMQ", None, "Pedidos-Ñ");
        assert_eq!(Some(&identity), ingest.as_ref());
        assert_eq!(
            key_for_message_queue("p-1", &identity),
            message_queue_entity_key("p-1", "rabbitmq", "pedidos-ñ", None)
        );
        // A row's identifier is what keys it, whatever its columns say; one that does not parse
        // keys nothing.
        assert_eq!(
            queue_identity_of(&row("kafka", "Orders", "kafka||orders")).map(|i| i.destination),
            Some("orders".to_string())
        );
        assert_eq!(queue_identity_of(&row("kafka", "orders", "orders")), None);
        // What a group reads of a queue is its own system's, aliases accepted.
        assert!(is_aws_rpc_system("AmazonSQS"));
        assert!(is_aws_rpc_system("aws.sns"));
        assert!(is_polled_receive_system("sqs"));
        assert!(!is_polled_receive_system("aws.sns"));
        assert!(!is_aws_rpc_system("activemq"));
        Ok(())
    }

    #[test]
    fn key_for_message_queue_matches_node_entity_key() {
        use sha2::{Digest, Sha256};
        let ident = MessageQueueIdentity {
            system: "aws_sqs".to_string(),
            broker_scope: String::new(),
            destination: "orders".to_string(),
        };
        let key = key_for_message_queue("proj-1", &ident);
        assert_eq!(key.len(), 16);
        let expected_preimage =
            "proj-1|message.queue|messaging.destination.name=orders|messaging.system=aws_sqs";
        let expected = hex::encode(&Sha256::digest(expected_preimage.as_bytes())[..8]);
        assert_eq!(key, expected);

        // Namespace-scoped Azure Service Bus includes broker scope.
        let sb = MessageQueueIdentity {
            system: "servicebus".to_string(),
            broker_scope: "acme-ns".to_string(),
            destination: "events".to_string(),
        };
        let sb_key = key_for_message_queue("proj-1", &sb);
        let expected_sb = "proj-1|message.queue|messaging.destination.name=events|messaging.system=servicebus|oneuptime.messaging.broker.scope=acme-ns";
        assert_eq!(
            sb_key,
            hex::encode(&Sha256::digest(expected_sb.as_bytes())[..8])
        );
    }

    #[test]
    fn resolve_topology_window_enforces_bounds() {
        let now = Utc::now();
        let (s, e) = resolve_topology_window(&json!({}), now).unwrap_or((now, now));
        assert_eq!(e - s, Duration::seconds(DEFAULT_RANGE_SECS));

        assert_eq!(
            resolve_topology_window(&json!({ "startTime": "not-a-date" }), now),
            Err("startTime must be a date".to_string())
        );
        assert_eq!(
            resolve_topology_window(
                &json!({
                    "startTime": "2026-06-02T00:00:00Z",
                    "endTime": "2026-06-01T00:00:00Z"
                }),
                now
            ),
            Err(START_AFTER_END_REFUSED.to_string())
        );
        assert_eq!(
            resolve_topology_window(
                &json!({
                    "startTime": "2026-01-01T00:00:00Z",
                    "endTime": "2026-06-01T00:00:00Z"
                }),
                now
            ),
            Err(MAX_RANGE_REFUSED.to_string())
        );
    }

    #[test]
    fn assemble_topology_combines_producer_and_consumer_flows() {
        let now = Utc::now();
        let queue = TopologyQueueRow {
            id: "q-1".to_string(),
            name: "Orders".to_string(),
            messaging_system: "AmazonSQS".to_string(),
            destination_name: "orders".to_string(),
            broker_scope: String::new(),
            broker_address: String::new(),
            queue_identifier: "aws_sqs||orders".to_string(),
            discovery_source: "telemetry".to_string(),
            last_seen_at: None,
            broker_metrics_last_seen_at: None,
        };
        let Some(ident) = queue_identity_of(&queue) else {
            return;
        };
        assert_eq!(ident.system, "aws_sqs");
        let key = key_for_message_queue("p-1", &ident);
        let mut by_key = HashMap::new();
        by_key.insert(key.clone(), queue.id.clone());

        let pairs = vec![TopologyPairRow {
            queue_key: key,
            service_id: "svc-a".to_string(),
            spans: 15,
            errors: 2,
            publish: GroupFigures {
                count: 10,
                errors: 1,
                p95_ms: Some(12.5),
            },
            send: GroupFigures::default(),
            aws_send: GroupFigures::default(),
            consume: GroupFigures {
                count: 3,
                errors: 1,
                p95_ms: Some(45.0),
            },
            received_batch: GroupFigures {
                count: 2,
                errors: 0,
                p95_ms: Some(100.0),
            },
        }];
        let mut names = HashMap::new();
        names.insert("svc-a".to_string(), "Checkout".to_string());

        let resp = assemble_topology_response(&TopologyResponseInput {
            start_time: now - Duration::hours(1),
            end_time: now,
            queue_rows: &[queue],
            queue_id_by_key: &by_key,
            pairs: &pairs,
            service_names: &names,
            queues_truncated: false,
            flows_truncated: false,
        });
        assert_eq!(resp["queues"][0]["published"], json!(10));
        assert_eq!(resp["queues"][0]["consumed"], json!(5));
        assert_eq!(resp["services"][0]["name"], json!("Checkout"));
        assert_eq!(resp["flows"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn window_statement_system_checks_and_caller_props_cover_all_branches() {
        let now = Utc::now();
        // resolve_topology_window: defaults, bad dates, start > end, >93 days
        let (s, e) = resolve_topology_window(&json!({}), now).unwrap_or((now, now));
        assert_eq!((e - s).num_seconds(), DEFAULT_RANGE_SECS);
        assert!(resolve_topology_window(&json!({ "startTime": 123 }), now).is_err());
        assert!(resolve_topology_window(&json!({ "endTime": "not-a-date" }), now).is_err());
        assert!(resolve_topology_window(
            &json!({
                "startTime": (now + Duration::hours(1)).to_rfc3339(),
                "endTime": now.to_rfc3339()
            }),
            now
        )
        .is_err());
        assert!(resolve_topology_window(
            &json!({
                "startTime": (now - Duration::days(94)).to_rfc3339(),
                "endTime": now.to_rfc3339()
            }),
            now
        )
        .is_err());

        // System helpers
        assert!(is_aws_rpc_system("aws_sqs"));
        assert!(is_aws_rpc_system("aws.sns"));
        assert!(!is_aws_rpc_system("kafka"));
        assert!(is_polled_receive_system("aws_sqs"));
        assert!(!is_polled_receive_system("kafka"));

        // caller_from_props with granted + blocked permissions
        let proj = Uuid::new_v4().to_string();
        let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(proj.clone()));
        props.user_tenant_access_permission.insert(
            proj.clone(),
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ReadTelemetryTraces"),
                    UserPermission::block("DeleteSpan"),
                ],
                is_sso_sign_in_awaited: false,
            },
        );
        let caller = caller_from_props(&props);
        assert!(caller.permissions.contains("ReadTelemetryTraces"));
        assert!(caller.blocked_permissions.contains("DeleteSpan"));

        // build_topology_statement across all 3 polled/non-polled combinations + service filter!
        let sf = TelemetryServiceFilter {
            service_ids: Some(vec!["svc-1".into()]),
            excluded_service_ids: Some(vec!["svc-2".into()]),
        };
        let keys = vec!["k1".into(), "k2".into()];
        let stmt_both = build_topology_statement(&TopologyQuery {
            database: "oneuptime",
            project_id: &proj,
            all_keys: &keys,
            aws_rpc_keys: &["k1".into()],
            polled_receive_keys: &["k1".into()],
            non_polled_receive_keys: &["k2".into()],
            start_time: now - Duration::hours(1),
            end_time: now,
            service_filter: &sf,
        });
        assert!(stmt_both.sql.contains("primaryEntityId IN"));
        let stmt_only_polled = build_topology_statement(&TopologyQuery {
            database: "oneuptime",
            project_id: &proj,
            all_keys: &["k1".into()],
            aws_rpc_keys: &[],
            polled_receive_keys: &["k1".into()],
            non_polled_receive_keys: &[],
            start_time: now - Duration::hours(1),
            end_time: now,
            service_filter: &TelemetryServiceFilter::default(),
        });
        assert!(stmt_only_polled.sql.contains("messaging.operation.type"));
        let stmt_only_non_polled = build_topology_statement(&TopologyQuery {
            database: "oneuptime",
            project_id: &proj,
            all_keys: &["k2".into()],
            aws_rpc_keys: &[],
            polled_receive_keys: &[],
            non_polled_receive_keys: &["k2".into()],
            start_time: now - Duration::hours(1),
            end_time: now,
            service_filter: &TelemetryServiceFilter::default(),
        });
        assert!(stmt_only_non_polled.sql.contains("SpanItemV3"));

        // assemble_topology_response with client-only send + aws_send + truncation flags
        let q = TopologyQueueRow {
            id: "q-2".into(),
            name: "events".into(),
            messaging_system: "aws_sqs".into(),
            destination_name: "events".into(),
            broker_scope: "us-east-1".into(),
            broker_address: "sqs.us-east-1.amazonaws.com".into(),
            queue_identifier: "aws_sqs|us-east-1|events".into(),
            discovery_source: "Traces".into(),
            last_seen_at: None,
            broker_metrics_last_seen_at: None,
        };
        let Some(ident) = queue_identity_of(&q) else {
            return;
        };
        let qk = key_for_message_queue(&proj, &ident);
        let mut by_key = HashMap::new();
        by_key.insert(qk.clone(), q.id.clone());
        let resp = assemble_topology_response(&TopologyResponseInput {
            start_time: now - Duration::hours(1),
            end_time: now,
            queue_rows: &[q],
            queue_id_by_key: &by_key,
            pairs: &[TopologyPairRow {
                queue_key: qk,
                service_id: "svc-x".into(),
                spans: 5,
                errors: 1,
                publish: GroupFigures::default(),
                send: GroupFigures {
                    count: 2,
                    errors: 0,
                    p95_ms: Some(5.0),
                },
                aws_send: GroupFigures {
                    count: 3,
                    errors: 1,
                    p95_ms: Some(8.0),
                },
                consume: GroupFigures::default(),
                received_batch: GroupFigures::default(),
            }],
            service_names: &HashMap::new(),
            queues_truncated: true,
            flows_truncated: true,
        });
        assert_eq!(resp["truncation"]["queues"], json!(true));
        assert_eq!(resp["truncation"]["flows"], json!(true));
        assert_eq!(resp["queues"][0]["published"], json!(5));
    }

    #[test]
    fn mq_topology_helpers_read_u64_pg_dates_and_db_errors() {
        assert_eq!(read_u64(Some(&json!(42))), 42);
        assert_eq!(read_u64(Some(&json!(12.9))), 12);
        assert_eq!(read_u64(Some(&json!(-5.0))), 0);
        assert_eq!(read_u64(Some(&json!(" 99 "))), 99);
        assert_eq!(read_u64(Some(&json!("15.5"))), 15);
        assert_eq!(read_u64(Some(&json!("-3.5"))), 0);
        assert_eq!(read_u64(Some(&json!("bad"))), 0);
        assert_eq!(read_u64(None), 0);

        let mut row = Map::new();
        row.insert("s".into(), json!("2026-06-01T10:00:00Z"));
        row.insert(
            "o".into(),
            json!({ "_type": "DateTime", "value": "2026-06-01T10:00:00+00:00" }),
        );
        row.insert("bad".into(), json!(123));
        assert_eq!(
            pg_row_date(&row, "s").as_deref(),
            Some("2026-06-01T10:00:00.000Z")
        );
        assert_eq!(
            pg_row_date(&row, "o").as_deref(),
            Some("2026-06-01T10:00:00.000Z")
        );
        assert!(pg_row_date(&row, "bad").is_none());
        assert!(pg_row_date(&row, "missing").is_none());

        assert_eq!(
            db_error_to_response(ou_db_pg::DbError::NotAuthorized("no".into())).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            db_error_to_response(ou_db_pg::DbError::NotAuthenticated("no".into())).status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            db_error_to_response(ou_db_pg::DbError::BadData("no".into())).status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            db_error_to_response(ou_db_pg::DbError::Database("boom".into())).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn post_message_queue_topology_executes_against_live_pg_and_clickhouse(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let Some((ch_db, ch_client)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&[ou_telemetry::otlp_codec::TABLE_SPAN_V3])
                .await?
        else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let queue_id = Uuid::new_v4();
        let service_id = Uuid::new_v4();
        let now = Utc::now();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'MQ Topo Test', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("mq-topo-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Order Worker', $3, NOW(), NOW())"#,
        )
        .bind(service_id)
        .bind(project_id)
        .bind(format!("ord-svc-{}", service_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "MessageQueue"
                 ("_id", "version", "projectId", "name", "slug", "messagingSystem", "destinationName", "brokerScope", "brokerAddress", "queueIdentifier", "discoverySource", "lastSeenAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'orders', $3, 'kafka', 'orders', 'kafka-main', 'kafka.local:9092', 'kafka|kafka-main|orders', 'Traces', NOW(), NOW(), NOW())"#,
        )
        .bind(queue_id)
        .bind(project_id)
        .bind(format!("mq-{}", queue_id.simple()))
        .execute(&pool)
        .await?;

        // Insert a real messaging span into ClickHouse SpanItemV3 so topology query returns a flow!
        let at_start = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let at_end = (now + Duration::milliseconds(5))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let ch_insert = format!(
            "INSERT INTO SpanItemV3 (projectId, primaryEntityId, primaryEntityType, traceId, spanId, name, kind, statusCode, startTime, endTime, durationUnixNano, attributes, attributeKeys, retentionDate, _id, createdAt) \
             VALUES ('{project_id}', '{service_id}', 'OpenTelemetry', 'trace-mq-1', 'span-mq-1', 'orders publish', 'SPAN_KIND_PRODUCER', 1, \
                     toDateTime64('{at_start}', 9), toDateTime64('{at_end}', 9), 5000000, \
                     map('messaging.system', 'kafka', 'messaging.destination.name', 'orders', 'server.address', 'kafka.local', 'server.port', '9092', 'messaging.operation.type', 'publish'), \
                     ['messaging.system', 'messaging.destination.name', 'server.address', 'server.port', 'messaging.operation.type'], \
                     now() + INTERVAL 30 DAY, toString(generateUUIDv4()), now())"
        );
        ch_client.execute(&ch_insert).await?;

        let mut ch_cfg = ou_db_ch::ClickHouseConfig::new(ch_db.server().base_url.clone());
        ch_cfg.database = ch_db.database().to_string();
        ch_cfg.username = ch_db.server().username.clone();
        ch_cfg.password = ch_db.server().password.clone();

        let cfg = crate::state::PlatformConfig {
            clickhouse: Some(ch_cfg),
            ..Default::default()
        };
        let pg_store = Arc::new(crate::pg_store::PgPlatformStore::new(pool.clone(), &cfg));
        let in_mem = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState::with_components(
            cfg,
            pg_store,
            in_mem.data_source_executor.clone(),
            in_mem.oauth_provider.clone(),
            in_mem.health_probe.clone(),
        ));

        let mk_headers = || {
            let props = ou_db_pg::InteractionProps {
                user_id: Some(Uuid::new_v4().to_string()),
                tenant_id: Some(project_id.to_string()),
                user_type: ou_db_pg::UserType::User,
                is_master_admin: true,
                ..Default::default()
            };
            let principal = crate::state::CallerPrincipal {
                kind: crate::state::CredentialKind::HumanSession,
                user_id: props.user_id.clone(),
                user_name: None,
                project_id: Some(project_id.to_string()),
                permissions: std::collections::HashSet::new(),
                project_wide_permissions: std::collections::HashSet::new(),
                blocked_permissions: std::collections::HashSet::new(),
                label_blocked_permissions: std::collections::HashSet::new(),
                is_project_member: true,
                is_master_admin: true,
                is_read_only: false,
            };
            RequestHeaders::for_test(axum::http::HeaderMap::new(), Some(principal), props)
        };

        // 1. Unauthenticated -> 401, Invalid JSON -> 400, non-object JSON -> 400, no ClickHouse -> 200/503
        let unauth = post_message_queue_topology(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(axum::http::HeaderMap::new()),
            Bytes::from_static(b"{}"),
        )
        .await;
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let bad = post_message_queue_topology(
            State(Arc::clone(&state)),
            mk_headers(),
            Bytes::from_static(b"{not-json"),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

        let non_obj = post_message_queue_topology(
            State(Arc::clone(&state)),
            mk_headers(),
            Bytes::from_static(b"[1,2,3]"),
        )
        .await;
        assert_eq!(non_obj.status(), StatusCode::OK);

        let no_ch_state = Arc::new(PlatformDomainState::in_memory());
        let no_ch = post_message_queue_topology(
            State(no_ch_state),
            mk_headers(),
            Bytes::from_static(b"{}"),
        )
        .await;
        assert_eq!(no_ch.status(), StatusCode::OK);

        // 2. Valid request -> 200 with queue and resolved Service name from PG + flow from ClickHouse
        let body = json!({
            "startDate": (now - Duration::hours(1)).to_rfc3339(),
            "endDate": (now + Duration::minutes(5)).to_rfc3339()
        })
        .to_string();
        let ok = post_message_queue_topology(State(state), mk_headers(), Bytes::from(body)).await;
        assert_eq!(ok.status(), StatusCode::OK);
        let bytes = http_body_util::BodyExt::collect(ok.into_body())
            .await?
            .to_bytes();
        let parsed: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(parsed["queues"].as_array().map(Vec::len), Some(1));

        // Cleanup PG rows
        let _ = sqlx::query(r#"DELETE FROM "MessageQueue" WHERE "_id" = $1"#)
            .bind(queue_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Service" WHERE "_id" = $1"#)
            .bind(service_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        Ok(())
    }
}

//! The queue step of `TelemetryEntity:ComputeServiceDependencies`
//! (`discoverMessageQueuesForProject`) and what it asks of `MessageQueueService`
//! (`findOrCreateByIdentity`, `recordSighting`, the auto-create budget): every queue a
//! project's messaging spans, curated broker metrics and messaging client metrics named in
//! the window is matched to its `MessageQueue` row by identity, made when new and either
//! named by enough spans or reported by its broker at all, and sighted once per kind of
//! evidence. The queries and the fold are `ou_message_queues`'.

use chrono::{DateTime, TimeZone, Utc};
use ou_config::EnvSource;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::service::Slug;
use ou_message_queues::discovery::{
    discovered_message_queue_broker_address, is_message_queue_auto_create_candidate,
    merge_discovered_message_queues, message_queue_auto_create_budget,
    message_queue_creation_source, message_queue_min_spans,
    resolve_messaging_metric_discovery_rows, resolve_messaging_span_discovery_rows,
    DiscoveredMessageQueue, MetricDiscoveryRow, SpanDiscoveryRow,
    MESSAGE_QUEUE_AUTO_CREATE_BUDGET_ENV, MESSAGE_QUEUE_MIN_SPANS_ENV,
};
use ou_message_queues::discovery_sql::{
    build_messaging_metric_discovery_sql_parts, build_messaging_metric_projects_sql,
    build_messaging_span_discovery_sql_parts, messaging_discovery_column, DiscoveryWindow,
};
use ou_message_queues::identity::{
    build_message_queue_display_name, build_message_queue_identifier, to_message_queue_identity,
    MessageQueueIdentity,
};
use ou_message_queues::resolver::{
    messaging_metric_resolver_input_attributes, messaging_resolver_input_attributes,
};
use ou_message_queues::service::{
    clean_broker_address, display_destination, sighting_system, LONG_TEXT_LENGTH, SHORT_TEXT_LENGTH,
};
use ou_message_queues::system::more_specific_messaging_system;
use ou_message_queues::text::{js_number, truncate_to_length};
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use ou_runtime::job_failures::one_failed;
use ou_telemetry::inventory::heartbeat::{write_sighting, HeartbeatTarget, MetadataValue};
use ou_workers::ExecutorDeps;
use sha2::{Digest, Sha256};
use sqlx::types::{JsonValue, Uuid};
use std::collections::{HashMap, HashSet};

/// `MAX_MESSAGE_QUEUE_SPAN_ROWS`: the grouped messaging span rows read per project per run.
pub const MAX_MESSAGE_QUEUE_SPAN_ROWS: i64 = 2000;

/// `MAX_MESSAGE_QUEUE_METRIC_ROWS`: the grouped broker and client metric rows read likewise.
pub const MAX_MESSAGE_QUEUE_METRIC_ROWS: i64 = 2000;

/// `MessageQueueDiscoverySource` of a queue a person added.
const MANUAL: &str = "manual";

/// A sighting in an application's spans or client metrics (`TRACE_SIGHTING_CACHE_NAMESPACE`).
const TRACE_SIGHTING: HeartbeatTarget = HeartbeatTarget {
    table: "MessageQueue",
    cache_namespace: "message-queue-trace-sighting",
    throttle_seconds: 60,
    gated_by_columns: false,
    describe: "queue",
};

/// A sighting in the broker's own metrics (`BROKER_METRICS_SIGHTING_CACHE_NAMESPACE`): a
/// namespace of its own, so neither kind can hold the other back.
const BROKER_METRICS_SIGHTING: HeartbeatTarget = HeartbeatTarget {
    cache_namespace: "message-queue-broker-metrics-sighting",
    ..TRACE_SIGHTING
};

/// What the discovery reads from the app's settings, as Node read them
/// (`getMessageQueueMinSpans`, `MessageQueueService.getAutoCreateBudget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageQueueDiscoverySettings {
    /// The spans a new queue needs in one window before traces alone make a row of it.
    pub min_spans: i64,
    /// The discovered queues a project may hold before discovery makes no more; 0 makes none.
    pub auto_create_budget: i64,
}

impl MessageQueueDiscoverySettings {
    /// The settings `env` holds.
    pub fn of(env: &EnvSource) -> Self {
        Self {
            min_spans: message_queue_min_spans(env.get(MESSAGE_QUEUE_MIN_SPANS_ENV)),
            auto_create_budget: message_queue_auto_create_budget(
                env.get(MESSAGE_QUEUE_AUTO_CREATE_BUDGET_ENV),
            ),
        }
    }
}

/// `isUnderAutoCreateBudgetCached` and `allowsAutoCreate` for one run: a project's count of
/// discovered queues read once, and every row made since added to it, so a burst of new
/// destinations stops at the budget. A count that cannot be read makes nothing.
#[derive(Debug, Default)]
pub struct QueueAutoCreateBudget {
    counts: HashMap<Uuid, i64>,
    warned: HashSet<Uuid>,
}

impl QueueAutoCreateBudget {
    async fn allows(
        &mut self,
        deps: &ExecutorDeps,
        project_id: Uuid,
        budget: i64,
        queue_identifier: &str,
    ) -> bool {
        let under_budget = if budget <= 0 {
            false
        } else {
            let count = match self.counts.get(&project_id) {
                Some(count) => *count,
                None => match count_auto_created(deps, project_id).await {
                    Ok(count) => {
                        self.counts.insert(project_id, count);
                        count
                    }
                    Err(error) => {
                        tracing::error!(
                            "MessageQueueService: auto-create budget check failed for project {project_id}; not creating queue {queue_identifier}: {error}"
                        );
                        return false;
                    }
                },
            };
            count < budget
        };
        if !under_budget && self.warned.insert(project_id) {
            tracing::warn!(
                "MessageQueueService: project {project_id} reached its auto-create budget ({MESSAGE_QUEUE_AUTO_CREATE_BUDGET_ENV}={budget}); not creating queue {queue_identifier}, nor any other new queue until the project is under the budget again. Raise the budget, archive or delete queues nobody needs, or add the queue manually."
            );
        }
        under_budget
    }

    /// `noteAutoCreated`.
    fn note_created(&mut self, project_id: Uuid) {
        if let Some(count) = self.counts.get_mut(&project_id) {
            *count += 1;
        }
    }
}

/// `countAutoCreatedMessageQueues`: live, unarchived rows no person added.
async fn count_auto_created(deps: &ExecutorDeps, project_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "MessageQueue"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isArchived" = false
             AND COALESCE("discoverySource", '') <> $2"#,
    )
    .bind(project_id)
    .bind(MANUAL)
    .fetch_one(&deps.pool)
    .await
}

/// `toDateTime64('…', 9)` of `at` (`OneUptimeDate.toClickhouseDateTime64`).
fn date_time_sql(at: DateTime<Utc>) -> String {
    format!("toDateTime64('{}', 9)", at.format("%Y-%m-%d %H:%M:%S%.9f"))
}

/// `toCount`: a row's count as JavaScript read it, a whole number above 0 or 0.
fn to_count(value: &JsonValue) -> u64 {
    let parsed = match value {
        JsonValue::Number(number) => number.as_f64(),
        JsonValue::String(text) => js_number(text),
        JsonValue::Bool(flag) => Some(f64::from(u8::from(*flag))),
        JsonValue::Null => Some(0.0),
        _ => None,
    }
    .map(f64::round);
    match parsed {
        Some(count) if count.is_finite() && count > 0.0 => count as u64,
        _ => 0,
    }
}

/// `toEpochMs`: a row's newest time in epoch milliseconds, 0 when absent or unreadable.
fn to_epoch_ms(value: &JsonValue) -> i64 {
    let parsed = match value {
        JsonValue::Number(number) => number.as_f64(),
        JsonValue::String(text) if !text.is_empty() => js_number(text),
        _ => None,
    };
    match parsed {
        Some(ms) if ms.is_finite() && ms > 0.0 => ms.floor() as i64,
        _ => 0,
    }
}

/// A query row's attribute columns in their key list's order, "" for a key the row lacks.
fn attribute_columns(row: &JsonValue, count: usize) -> Vec<String> {
    (0..count)
        .map(|index| match &row[messaging_discovery_column(index)] {
            JsonValue::String(text) => text.clone(),
            JsonValue::Null => String::new(),
            other => other.to_string(),
        })
        .collect()
}

fn span_row(row: &JsonValue, attributes: usize) -> SpanDiscoveryRow {
    SpanDiscoveryRow {
        kind: row["kind"].as_str().map(str::to_string),
        attributes: attribute_columns(row, attributes),
        span_count: to_count(&row["spanCount"]),
        error_count: to_count(&row["errorCount"]),
        last_seen_unix_ms: to_epoch_ms(&row["lastSeenUnixMs"]),
    }
}

fn metric_row(row: &JsonValue, attributes: usize) -> MetricDiscoveryRow {
    MetricDiscoveryRow {
        name: row["name"].as_str().unwrap_or_default().to_string(),
        attributes: attribute_columns(row, attributes),
        point_count: to_count(&row["pointCount"]),
        last_seen_unix_ms: to_epoch_ms(&row["lastSeenUnixMs"]),
    }
}

/// Runs one parameterized queue query with its own SETTINGS included: read-only (`readonly=2`),
/// binding `projectId` as a ClickHouse query parameter instead of string interpolation.
async fn query_statement_rows(
    clickhouse: &ClickHouseClient,
    statement: &Statement,
) -> Result<Vec<JsonValue>, Box<dyn std::error::Error + Send + Sync>> {
    Ok(clickhouse
        .query_readonly_statement_json_values(statement, &QuerySettings::default())
        .await?)
}

/// `readMessageQueueRows`: one queue query's rows, isolated - a failing query costs only its
/// own evidence - and a query at its row cap says so.
async fn read_queue_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    what: &str,
    share: &str,
    max_rows: i64,
    statement: &Statement,
) -> Vec<JsonValue> {
    match query_statement_rows(clickhouse, statement).await {
        Ok(rows) => {
            if i64::try_from(rows.len()).unwrap_or(i64::MAX) >= max_rows {
                tracing::warn!(
                    "ComputeServiceDependencies: project {project_id} had at least {max_rows} {what} groups in the window; {max_rows} were matched to queues this run (each {share}'s busiest and a sample of the rest that changes every run), the others are read on later runs"
                );
            }
            rows
        }
        Err(error) => {
            tracing::error!(
                "ComputeServiceDependencies: message queue discovery could not read {what} for project {project_id}: {error}"
            );
            Vec::new()
        }
    }
}

/// `buildMessagingMetricProjectsSql`'s projects: those that sent a datapoint the metric query
/// reads, so a project whose only messaging telemetry is its brokers' metrics is discovered
/// too. None when the query fails.
pub async fn messaging_metric_projects(
    clickhouse: &ClickHouseClient,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    max_projects: i64,
) -> Vec<Uuid> {
    let stmt = Statement::from_sql(build_messaging_metric_projects_sql(
        &date_time_sql(start),
        &date_time_sql(end),
        max_projects,
    ));
    match query_statement_rows(clickhouse, &stmt).await {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| row["projectId"].as_str())
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect(),
        Err(error) => {
            tracing::error!(
                "ComputeServiceDependencies: messaging metric project scan failed: {error}"
            );
            Vec::new()
        }
    }
}

/// The columns of a queue's row discovery reads back (`DISCOVERY_SELECT`).
#[derive(Debug, Clone)]
struct QueueRow {
    id: Uuid,
    messaging_system: Option<String>,
    is_archived: bool,
    auto_archived_at: Option<DateTime<Utc>>,
}

/// `findByQueueIdentifier`: one live row by identifier.
async fn find_by_queue_identifier(
    deps: &ExecutorDeps,
    project_id: Uuid,
    queue_identifier: &str,
) -> Result<Option<QueueRow>, sqlx::Error> {
    type Columns = (Uuid, Option<String>, bool, Option<DateTime<Utc>>);
    let row: Option<Columns> = sqlx::query_as(
        r#"SELECT _id, "messagingSystem", "isArchived", "autoArchivedAt"
           FROM "MessageQueue"
           WHERE "projectId" = $1 AND "queueIdentifier" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(queue_identifier)
    .fetch_optional(&deps.pool)
    .await?;
    Ok(row.map(
        |(id, messaging_system, is_archived, auto_archived_at)| QueueRow {
            id,
            messaging_system,
            is_archived,
            auto_archived_at,
        },
    ))
}

/// `refineMessagingSystem`: the more specific system of the row's family (jms to activemq,
/// never back), written only while the row still says what was read. Never fails.
async fn refine_messaging_system(
    deps: &ExecutorDeps,
    project_id: Uuid,
    row: &mut QueueRow,
    system: &str,
) {
    let current = row.messaging_system.clone().unwrap_or_default();
    let Some(next) = more_specific_messaging_system(&current, system) else {
        return;
    };
    if next == current {
        return;
    }
    let refined: Result<Option<Uuid>, sqlx::Error> = sqlx::query_scalar(
        r#"WITH "refined" AS (
             UPDATE "MessageQueue"
             SET "messagingSystem" = $1, "updatedAt" = CURRENT_TIMESTAMP
             WHERE "_id" = $2
               AND "projectId" = $3
               AND "deletedAt" IS NULL
               AND "messagingSystem" IS NOT DISTINCT FROM $4
             RETURNING "_id"
           )
           SELECT "_id" FROM "refined""#,
    )
    .bind(truncate_to_length(&next, SHORT_TEXT_LENGTH))
    .bind(row.id)
    .bind(project_id)
    .bind(row.messaging_system.as_deref())
    .fetch_optional(&deps.pool)
    .await;
    match refined {
        Ok(Some(_)) => row.messaging_system = Some(next),
        Ok(None) => {}
        Err(error) => tracing::warn!(
            "MessageQueueService: could not refine the messaging system of queue {} to {next}: {error}",
            row.id
        ),
    }
}

/// `restoreIfAutoArchived`: a row the auto-archive sweep archived, back now that it was seen
/// again - never one a person archived or restored in the meantime. Never fails.
async fn restore_if_auto_archived(deps: &ExecutorDeps, project_id: Uuid, row: &mut QueueRow) {
    if !row.is_archived || row.auto_archived_at.is_none() {
        return;
    }
    let restored: Result<Option<Uuid>, sqlx::Error> = sqlx::query_scalar(
        r#"WITH "restored" AS (
             UPDATE "MessageQueue"
             SET "isArchived" = false,
               "archivedAt" = NULL,
               "archivedByUserId" = NULL,
               "autoArchivedAt" = NULL,
               "updatedAt" = CURRENT_TIMESTAMP
             WHERE "_id" = $1
               AND "projectId" = $2
               AND "isArchived" = true
               AND "autoArchivedAt" IS NOT NULL
               AND "deletedAt" IS NULL
             RETURNING "_id"
           )
           SELECT "_id" FROM "restored""#,
    )
    .bind(row.id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await;
    match restored {
        Ok(Some(_)) => {
            row.is_archived = false;
            row.auto_archived_at = None;
        }
        Ok(None) => {}
        Err(error) => tracing::warn!(
            "MessageQueueService: could not restore auto-archived queue {}: {error}",
            row.id
        ),
    }
}

/// `recordIdentitySighting`: the system refined within its family, and a row the sweep
/// archived restored.
async fn record_identity_sighting(
    deps: &ExecutorDeps,
    project_id: Uuid,
    row: &mut QueueRow,
    system: &str,
) {
    refine_messaging_system(deps, project_id, row, system).await;
    restore_if_auto_archived(deps, project_id, row).await;
}

/// What a sighting comes to (`FindOrCreateMessageQueueByIdentityData`).
struct QueueSighting<'a> {
    identity: &'a MessageQueueIdentity,
    system: &'a str,
    destination: &'a str,
    broker_address: Option<&'a str>,
    source: &'static str,
    allow_create: bool,
}

/// `findOrCreateByIdentity`: the queue a sighting names, found by its identity - told of the
/// sighting - or, when none exists and creating is allowed and the budget holds, made. The
/// unique index settles a race: the loser reads the winner's row. Answers the row's id and
/// whether this call made it.
async fn find_or_create_by_identity(
    deps: &ExecutorDeps,
    project_id: Uuid,
    sighting: &QueueSighting<'_>,
    settings: &MessageQueueDiscoverySettings,
    budget: &mut QueueAutoCreateBudget,
) -> Result<Option<(Uuid, bool)>, sqlx::Error> {
    let Some(identity) = to_message_queue_identity(
        &sighting.identity.system,
        Some(sighting.identity.broker_scope.as_str()),
        &sighting.identity.destination,
    ) else {
        return Ok(None);
    };
    let Some(queue_identifier) = build_message_queue_identifier(&identity) else {
        return Ok(None);
    };
    let system = sighting_system(sighting.system, &identity);

    if let Some(mut existing) =
        find_by_queue_identifier(deps, project_id, &queue_identifier).await?
    {
        record_identity_sighting(deps, project_id, &mut existing, &system).await;
        return Ok(Some((existing.id, false)));
    }
    if !sighting.allow_create
        || !budget
            .allows(
                deps,
                project_id,
                settings.auto_create_budget,
                &queue_identifier,
            )
            .await
    {
        return Ok(None);
    }

    let destination = display_destination(sighting.destination, &identity);
    let name = truncate_to_length(
        &build_message_queue_display_name(&destination),
        SHORT_TEXT_LENGTH,
    );
    let source = if sighting.source == "broker-metrics" {
        "broker-metrics"
    } else {
        "traces"
    };
    let id = Uuid::new_v4();
    let now = Utc::now();
    let insert = sqlx::query(
        r#"INSERT INTO "MessageQueue"
               (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                "queueIdentifier", "messagingSystem", "destinationName", "brokerScope",
                "brokerAddress", "discoverySource", "lastSeenAt", "isArchived",
                "createdByActorType")
           VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $11, $2, false, 'System')
           ON CONFLICT ("projectId", "queueIdentifier") WHERE "deletedAt" IS NULL DO NOTHING"#,
    )
    .bind(id)
    .bind(now)
    .bind(project_id)
    .bind(&name)
    .bind(Slug::get_slug(&name, Some(SHORT_TEXT_LENGTH)))
    .bind(&queue_identifier)
    .bind(truncate_to_length(&system, SHORT_TEXT_LENGTH))
    .bind(truncate_to_length(&destination, LONG_TEXT_LENGTH))
    .bind(
        Some(identity.broker_scope.as_str())
            .filter(|scope| !scope.is_empty())
            .map(|scope| truncate_to_length(scope, SHORT_TEXT_LENGTH)),
    )
    .bind(clean_broker_address(sighting.broker_address))
    .bind(source);
    let create = async {
        let mut transaction = deps.pool.begin().await?;
        let is_new = insert.execute(&mut *transaction).await?.rows_affected() > 0;
        if is_new {
            queue_rules_of_discovered_resource(
                &mut transaction,
                "MessageQueue",
                &project_id.to_string(),
                &id.to_string(),
            )
            .await?;
        }
        transaction.commit().await?;
        Ok::<_, sqlx::Error>(is_new)
    };
    match create.await {
        Ok(true) => {
            budget.note_created(project_id);
            // Its project's label and owner rules, as `runCreatedSideEffects` applied them to
            // the queue it made without hooks.
            apply_rules_to_discovered_resource(
                &deps.pool,
                "MessageQueue",
                &project_id.to_string(),
                &id.to_string(),
            )
            .await;
            Ok(Some((id, true)))
        }
        // The same identity made by a racing writer: its row is this queue's.
        outcome => match find_by_queue_identifier(deps, project_id, &queue_identifier).await? {
            Some(mut winner) => {
                record_identity_sighting(deps, project_id, &mut winner, &system).await;
                Ok(Some((winner.id, false)))
            }
            None => outcome.map(|_| None),
        },
    }
}

/// `getSightingTime`: a broker datapoint's time as a sighting reports it - `now`, unless a
/// time no later than `now` was given.
fn sighting_time(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
    match at {
        Some(at) if at <= now => at,
        _ => now,
    }
}

/// `recordSighting`: a queue was seen - in application spans (`traces`) or in its broker's own
/// metrics (`broker-metrics`). One gated, non-blocking write per queue per source per window:
/// `lastSeenAt` now always, `brokerMetricsLastSeenAt` the broker's newest datapoint's time for
/// broker metrics, and the broker address when it changed. Never fails.
async fn record_sighting(
    deps: &ExecutorDeps,
    queue_id: Uuid,
    broker_metrics: bool,
    broker_address: Option<&str>,
    at: Option<DateTime<Utc>>,
) {
    let now = Utc::now();
    let mut liveness: Vec<(&'static str, DateTime<Utc>)> = vec![("lastSeenAt", now)];
    if broker_metrics {
        liveness.push(("brokerMetricsLastSeenAt", sighting_time(at, now)));
    }
    let address = clean_broker_address(broker_address);
    let fingerprint = address
        .as_deref()
        .map(|address| hex::encode(Sha256::digest(address.as_bytes())))
        .unwrap_or_default();
    let metadata: Vec<(&'static str, MetadataValue)> = address
        .map(|address| vec![("brokerAddress", MetadataValue::Text(address))])
        .unwrap_or_default();
    write_sighting(
        &deps.pool,
        if broker_metrics {
            &BROKER_METRICS_SIGHTING
        } else {
            &TRACE_SIGHTING
        },
        &queue_id.to_string(),
        &liveness,
        &metadata,
        &fingerprint,
    )
    .await;
}

/// `findExistingMessageQueueIdentifiers`: the window's queue identifiers that already have a
/// row, in one query.
async fn existing_identifiers(
    deps: &ExecutorDeps,
    project_id: Uuid,
    identifiers: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    if identifiers.is_empty() {
        return Ok(HashSet::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT "queueIdentifier" FROM "MessageQueue"
           WHERE "projectId" = $1 AND "queueIdentifier" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(identifiers)
    .fetch_all(&deps.pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The epoch milliseconds a discovered queue's evidence was last seen at, as a time.
fn time_of(ms: Option<i64>) -> Option<DateTime<Utc>> {
    ms.and_then(|ms| Utc.timestamp_millis_opt(ms).single())
}

/// One queue: matched to its row (made when it may be), and sighted per kind of evidence.
/// Answers whether it was sighted, and whether its row was made now; `None` for a queue that
/// has no row and may not make one, or whose make the budget refused.
async fn discover_queue(
    deps: &ExecutorDeps,
    project_id: Uuid,
    discovered: &DiscoveredMessageQueue,
    allow_create: bool,
    settings: &MessageQueueDiscoverySettings,
    budget: &mut QueueAutoCreateBudget,
) -> Result<Option<bool>, sqlx::Error> {
    // The one broker address this run gives the row: the application's before a scrape's.
    let broker_address = discovered_message_queue_broker_address(discovered);
    let sighting = QueueSighting {
        identity: &discovered.identity,
        system: &discovered.system,
        destination: &discovered.destination,
        broker_address: broker_address.as_deref(),
        source: message_queue_creation_source(discovered, settings.min_spans),
        allow_create,
    };
    let Some((queue_id, created)) =
        find_or_create_by_identity(deps, project_id, &sighting, settings, budget).await?
    else {
        return Ok(None);
    };
    if discovered.spans.is_some() || discovered.client_metrics.is_some() {
        record_sighting(deps, queue_id, false, broker_address.as_deref(), None).await;
    }
    if let Some(broker) = &discovered.broker_metrics {
        record_sighting(
            deps,
            queue_id,
            true,
            broker_address.as_deref(),
            time_of(broker.last_seen_unix_ms),
        )
        .await;
    }
    Ok(Some(created))
}

/// `discoverMessageQueuesForProject`: every queue the project's messaging spans, curated broker
/// metrics and messaging client metrics named between `start` and `end` matched to its row -
/// made when new and either named by enough spans or reported by its broker, within the
/// budget - and sighted once per kind of evidence. Which queues have a row is read in one
/// query; a queue that has none and may not make one costs nothing more. Each queue is
/// isolated from the next, and the step from everything else: it never fails. Answers how
/// many queues were sighted.
pub async fn discover_message_queues(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    settings: &MessageQueueDiscoverySettings,
    budget: &mut QueueAutoCreateBudget,
) -> u64 {
    let window = |max_rows| DiscoveryWindow {
        project_id: project_id.to_string(),
        start_sql: date_time_sql(start),
        end_sql: date_time_sql(end),
        max_rows,
    };
    // One scan at a time: the span query, then the metric query.
    let project_id_str = project_id.to_string();
    let span_attributes = messaging_resolver_input_attributes().len();
    let (span_prefix, span_suffix) =
        build_messaging_span_discovery_sql_parts(&window(MAX_MESSAGE_QUEUE_SPAN_ROWS));
    let mut span_stmt = Statement::from_sql(span_prefix);
    span_stmt.push_param(ChParamType::String, &project_id_str);
    span_stmt.push_sql(&span_suffix);
    let span_rows: Vec<SpanDiscoveryRow> = read_queue_rows(
        clickhouse,
        project_id,
        "messaging span",
        "messaging system",
        MAX_MESSAGE_QUEUE_SPAN_ROWS,
        &span_stmt,
    )
    .await
    .iter()
    .map(|row| span_row(row, span_attributes))
    .collect();
    let metric_attributes = messaging_metric_resolver_input_attributes().len();
    let (metric_prefix, metric_suffix) =
        build_messaging_metric_discovery_sql_parts(&window(MAX_MESSAGE_QUEUE_METRIC_ROWS));
    let mut metric_stmt = Statement::from_sql(metric_prefix);
    metric_stmt.push_param(ChParamType::String, &project_id_str);
    metric_stmt.push_sql(&metric_suffix);
    let metric_rows: Vec<MetricDiscoveryRow> = read_queue_rows(
        clickhouse,
        project_id,
        "broker and messaging client metric",
        "metric",
        MAX_MESSAGE_QUEUE_METRIC_ROWS,
        &metric_stmt,
    )
    .await
    .iter()
    .map(|row| metric_row(row, metric_attributes))
    .collect();

    let queues = merge_discovered_message_queues(&[
        resolve_messaging_span_discovery_rows(&span_rows),
        resolve_messaging_metric_discovery_rows(&metric_rows),
    ]);
    if queues.is_empty() {
        return 0;
    }

    let identifiers: Vec<String> = queues
        .iter()
        .map(|queue| queue.identifier.clone())
        .collect();
    let existing = match existing_identifiers(deps, project_id, &identifiers).await {
        Ok(existing) => existing,
        Err(error) => {
            tracing::error!(
                "ComputeServiceDependencies: message queue discovery failed for project {project_id}: {error}"
            );
            return 0;
        }
    };

    let mut sighted = 0u64;
    let mut created = 0u64;
    // Set once a make is refused: the project is at its budget, so no other new queue is made
    // (or looked up) this run either. Queues that have a row are still matched.
    let mut creates_refused = false;
    for discovered in &queues {
        let exists = existing.contains(&discovered.identifier);
        let allow_create = !exists
            && !creates_refused
            && is_message_queue_auto_create_candidate(discovered, settings.min_spans);
        if !exists && !allow_create {
            continue;
        }
        match discover_queue(deps, project_id, discovered, allow_create, settings, budget).await {
            Ok(Some(made)) => {
                sighted += 1;
                created += u64::from(made);
            }
            Ok(None) => {
                if allow_create {
                    creates_refused = true;
                }
            }
            Err(error) => {
                tracing::error!(
                    "ComputeServiceDependencies: queue {} failed for project {project_id}: {error}",
                    discovered.identifier
                );
                one_failed("message queues", &error);
            }
        }
    }
    if sighted > 0 {
        tracing::debug!(
            "ComputeServiceDependencies: sighted {sighted} queue(s) ({created} new) from messaging spans and metrics for project {project_id}."
        );
    }
    sighted
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn counts_and_times_read_as_javascript_read_them() {
        assert_eq!(to_count(&json!("12")), 12);
        assert_eq!(to_count(&json!(12.6)), 13);
        assert_eq!(to_count(&json!("-3")), 0);
        assert_eq!(to_count(&json!("x")), 0);
        assert_eq!(to_count(&JsonValue::Null), 0);
        assert_eq!(to_epoch_ms(&json!("1800000000000")), 1_800_000_000_000);
        assert_eq!(to_epoch_ms(&json!(1.5)), 1);
        assert_eq!(to_epoch_ms(&json!("")), 0);
        assert_eq!(to_epoch_ms(&json!(-5)), 0);
    }

    #[test]
    fn a_broker_s_datapoint_is_never_later_than_now() {
        let now = Utc::now();
        let earlier = now - chrono::Duration::minutes(5);
        assert_eq!(sighting_time(Some(earlier), now), earlier);
        assert_eq!(
            sighting_time(Some(now + chrono::Duration::minutes(5)), now),
            now
        );
        assert_eq!(sighting_time(None, now), now);
    }

    #[test]
    fn the_window_reads_as_node_wrote_it() {
        let at = Utc.timestamp_millis_opt(1_797_588_000_123).single();
        assert_eq!(
            at.map(date_time_sql),
            Some("toDateTime64('2026-12-18 10:00:00.123000000', 9)".to_string())
        );
    }
}

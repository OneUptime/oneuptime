//! The databases services call, found from their spans (`discoverDatabaseServersForProject`
//! of `ComputeServiceDependencies.ts`): each database the project's database `CLIENT` spans
//! called in the window is matched to its `DatabaseServer` row - made when it is new, busy
//! enough, named by host and of a server engine, within the project's budget - and that row
//! is seen (`lastSeenAt`). With the parts of `DatabaseServerService.findOrCreateByEndpoint`,
//! `DatabaseServerEndpointService` and `AutoCreateBudget` this path takes.
//!
//! The endpoint a row is found or made under is the one ingest keyed the spans with: the
//! query groups the spans by the attributes the resolver reads, and each group goes through
//! the same resolver ([`resolve_endpoint_rows`]), so a database's pages find the calls that
//! made it. Nothing here fails the dependency edges' run: a database that fails is logged,
//! and the next one is tried.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_databases::discovery::{
    resolve_endpoint_rows, DiscoveredEndpoint, EndpointRow, DEFAULT_MIN_CALLS,
};
use ou_databases::endpoint::{
    identifier, server_display_name, DatabaseEndpoint, Named, Scope, INSTANCE_NAME_ATTRIBUTE,
    NAMESPACE_ATTRIBUTE, NETWORK_SCOPED_NAME_SUFFIXES,
};
use ou_databases::evidence::{decide as decide_engine, rename_for, Evidence, NameSource};
use ou_databases::resolver::{ADDRESS_ATTRIBUTES, PORT_ATTRIBUTES, SYSTEM_ATTRIBUTES};
use ou_databases::system::{display_name as engine_display_name, normalize as normalize_engine};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::service::Slug;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{
    create_feed_item, FeedItem, FeedTable, RecordPage, BLUE_500, GRAY_500, GREEN_500,
};
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_model_hooks::DashboardUrl;
use ou_workers::ExecutorDeps;
use sqlx::types::{JsonValue, Uuid};
use sqlx::Row;
use std::collections::{HashMap, HashSet};

/// `MAX_DATABASE_ENDPOINT_ROWS`: the grouped rows read for one project in one run, those of
/// host names first, then the busiest.
pub const MAX_DATABASE_ENDPOINT_ROWS: usize = 500;

/// `DATABASE_SERVER_MIN_CALLS_ENV`.
pub const MIN_CALLS_SETTING: &str = "DATABASE_SERVER_MIN_CALLS";

/// The setting of how many discovered databases a project may hold before discovery makes no
/// more on its own.
pub const AUTO_CREATE_BUDGET_SETTING: &str = "DATABASE_SERVER_AUTO_CREATE_BUDGET";

/// `DEFAULT_AUTO_CREATE_BUDGET`.
pub const DEFAULT_AUTO_CREATE_BUDGET: i64 = 500;

/// `DatabaseServerDiscoverySource.ClientSpans`.
pub const CLIENT_SPANS: &str = "client-spans";

/// `DatabaseServerDiscoverySource.Manual`.
const MANUAL: &str = "manual";

/// `DATABASE_ENDPOINT_SQL_MARKER`: tells the query apart in logs.
const SQL_MARKER: &str = "oneuptime:database-endpoint-discovery";

/// The seconds the query may run, as the dependency queries beside it.
const QUERY_SECONDS: u64 = 60;

/// `ENDPOINT_MATCH_REFRESH_SECONDS`: an endpoint's `lastMatchedAt` moves at most this often.
const ENDPOINT_MATCH_REFRESH_SECONDS: i64 = 60 * 60;

/// `LAST_SEEN_THROTTLE_SECONDS`: a database's `lastSeenAt` moves at most this often.
const LAST_SEEN_THROTTLE_SECONDS: i64 = 60;

/// `WORKLOAD_GONE_MINUTES`: a workload discovery has not seen for this long is gone.
const WORKLOAD_GONE_MINUTES: i64 = 60;

/// `DATABASE_CONNECTION_SPAN_NAMES`: spans that manage a connection, which are no query.
const CONNECTION_SPAN_NAMES: [&str; 18] = [
    "pg.connect",
    "pg-pool.connect",
    "connect",
    "redis-connect",
    "redis.dial",
    "sql.connector.connect",
    "sql.conn.reset_session",
    "PDO::__construct",
    "PDO::connect",
    "oracledb.getConnection",
    "oracledb.Pool.getConnection",
    "oracledb.createPool",
    "oracledb.ProtocolMessage",
    "oracledb.DataTypeMessage",
    "oracledb.AuthMessage",
    "oracledb.FastAuthMessage",
    "oracledb.LogOffMessage",
    "oracledb.Connection.close",
];

/// `PRIVATE_IP_ADDRESS_PATTERN`: private, link-local and mapped addresses, at the start of
/// the address or after a URL, user or bracket boundary.
const PRIVATE_IP_ADDRESS_PATTERN: &str = concat!(
    "(?:^|[/@:]|\\[)",
    "(?:",
    "0*10[.]",
    "|0*192[.]0*168[.]",
    "|0*172[.]0*(?:1[6-9]|2[0-9]|3[01])[.]",
    "|0*100[.]0*(?:6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])[.]",
    "|0*169[.]0*254[.]",
    "|f[cd][0-9a-f]{0,2}:",
    "|fe[89ab][0-9a-f]:",
    "|[0:]*:ffff:",
    ")",
);

/// `PLAIN_HOST_ADDRESS_PATTERN`: a plain `host[:port]`.
const PLAIN_HOST_ADDRESS_PATTERN: &str = "^[a-z0-9_-]+(?:[.][a-z0-9_-]+)*(?::[0-9]*)?$";

/// `ORDINAL_SUFFIX_PATTERN`: a StatefulSet pod's name, `mongo-0`.
const ORDINAL_SUFFIX_PATTERN: &str = "-[0-9]+$";

/// `NON_BLANK_TEXT_PATTERN`: not blank, as JavaScript's `trim` sees it.
const NON_BLANK_TEXT_PATTERN: &str = "[^\\t\\n\\v\\f\\r \\x{A0}\\x{1680}\\x{2000}-\\x{200A}\\x{2028}\\x{2029}\\x{202F}\\x{205F}\\x{3000}\\x{FEFF}]";

/// What a feed item of an engine's correction says beside (`writeEngineCorrectedFeed`).
const ENGINE_CORRECTED_MORE: &str = "Client libraries of wire-compatible databases report the engine they speak to, so a database first seen in application traces can be named after the wrong engine. A stronger source - a container image, a collector receiver or the Database Agent - corrects it. A fork (MariaDB, Valkey, ScyllaDB ...) refines the engine it forks when a source at least as strong names it, or its container image does; application traces alone never override an image or a collector. An engine a person chose is never changed.";

/// A database's feed.
pub(crate) const DATABASE_SERVER_FEED: FeedTable = FeedTable {
    table: "DatabaseServerFeed",
    record_column: "databaseServerId",
    event_type_column: "databaseServerFeedEventType",
};

/// A database's page (`getDatabaseServerMarkdownLink`).
const DATABASE_PAGE: RecordPage = RecordPage {
    table: "DatabaseServer",
    label: "Database",
    route: "databases",
};

/// What the discovery reads from the app's settings, as Node read them
/// (`getDatabaseServerMinCalls`, `DatabaseServerService.getAutoCreateBudget`): a whole number,
/// at least 1 and at least 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatabaseDiscoverySettings {
    /// The queries a new database needs in one window before its spans make a row of it.
    pub min_calls: u64,
    /// The discovered databases a project may hold before discovery makes no more; 0 makes
    /// none.
    pub auto_create_budget: i64,
}

impl DatabaseDiscoverySettings {
    /// The settings `env` holds.
    pub fn of(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let default_min_calls = i64::try_from(DEFAULT_MIN_CALLS).unwrap_or(i64::MAX);
        let min_calls = env
            .parse_int(
                MIN_CALLS_SETTING,
                default_min_calls,
                None,
                None,
                &mut warnings,
            )
            .max(1);
        let auto_create_budget = env
            .parse_int(
                AUTO_CREATE_BUDGET_SETTING,
                DEFAULT_AUTO_CREATE_BUDGET,
                None,
                None,
                &mut warnings,
            )
            .max(0);
        for warning in warnings {
            tracing::warn!("{}: {}", warning.key, warning.message);
        }
        Self {
            min_calls: u64::try_from(min_calls).unwrap_or(DEFAULT_MIN_CALLS),
            auto_create_budget,
        }
    }
}

/// `escapeSql`: a text inside a ClickHouse string literal.
fn escape_sql(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "\\'")
}

/// `firstNonEmptyAttributeSql`: the first of `keys` a span holds and is not empty, else `''`.
fn first_non_empty_attribute_sql(keys: &[&str]) -> String {
    let mut branches: Vec<String> = keys
        .iter()
        .map(|key| {
            let attribute = format!("attributes['{}']", escape_sql(key));
            format!("{attribute} != '', {attribute}")
        })
        .collect();
    branches.push("''".to_string());
    format!("multiIf({})", branches.join(", "))
}

/// `databaseInstanceSql`: the SQL Server instance a span names beside its address.
fn database_instance_sql() -> String {
    let instance = format!("attributes['{}']", escape_sql(INSTANCE_NAME_ATTRIBUTE));
    let namespace = format!("attributes['{}']", escape_sql(NAMESPACE_ATTRIBUTE));
    format!(
        "multiIf({instance} != '', {instance}, position({namespace}, '|') > 0, splitByChar('|', {namespace})[1], '')"
    )
}

/// `databaseCallerContextSql`: as much of the caller as changes what the address in
/// `address_sql` means, and nothing else, so a thousand callers of one public endpoint are
/// one group: its namespace for a single-label host (or a StatefulSet member's name), a flag
/// of whether it runs in Kubernetes for a two-label host, and its cluster for a name or an
/// address every cluster or network has its own of. An address that is no plain
/// `host[:port]` keeps them all.
fn caller_context_sql(address_sql: &str) -> [String; 3] {
    let address = format!("lower({address_sql})");
    let host_part = format!("splitByChar(':', {address})[1]");
    let labels = format!("splitByChar('.', {host_part})");
    let label_count = format!("length({labels})");
    let plain = format!(
        "match({address}, '{}')",
        escape_sql(PLAIN_HOST_ADDRESS_PATTERN)
    );
    let namespace = "attributes['resource.k8s.namespace.name']";
    let cluster = "attributes['resource.k8s.cluster.name']";
    let network_scoped = NETWORK_SCOPED_NAME_SUFFIXES
        .iter()
        .map(|suffix| format!("endsWith({host_part}, '{}')", escape_sql(suffix)))
        .collect::<Vec<_>>()
        .join(" OR ");
    [
        format!(
            "if(NOT {plain} OR {label_count} = 1 OR ({label_count} = 2 AND match({labels}[1], '{}')), {namespace}, '')",
            escape_sql(ORDINAL_SUFFIX_PATTERN)
        ),
        format!(
            "if({plain} AND {label_count} = 2, match({namespace}, '{}'), 0)",
            escape_sql(NON_BLANK_TEXT_PATTERN)
        ),
        format!(
            "if(NOT {plain} OR {label_count} <= 2 OR has({labels}, 'svc') OR {network_scoped} OR match({address}, '{}'), {cluster}, '')",
            escape_sql(PRIVATE_IP_ADDRESS_PATTERN)
        ),
    ]
}

/// `databaseQuerySpanSql`: a span that is a query, not one that manages a connection (one
/// with no name is a query).
fn query_span_sql() -> String {
    let names = CONNECTION_SPAN_NAMES
        .iter()
        .map(|name| format!("'{}'", escape_sql(&name.to_lowercase())))
        .collect::<Vec<_>>()
        .join(", ");
    format!("NOT has([{names}], lower(trimBoth(ifNull(name, ''))))")
}

/// `toDateTime64('…', 9)` of `at`.
fn date_time_sql(at: DateTime<Utc>) -> String {
    format!("toDateTime64('{}', 9)", at.format("%Y-%m-%d %H:%M:%S%.9f"))
}

/// `buildDatabaseEndpointSql`: one row per engine, address, port, instance and as much of
/// the caller as matters, with the queries made, over the window's `CLIENT` spans that name
/// an engine and an address. A real user monitoring client's spans are never read: a key
/// copied out of a page must not be able to add a database. Host names come before
/// addresses, then the busiest, so the rows that may make a database survive the cap.
pub fn endpoint_sql(
    project_id: &Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    max_rows: usize,
) -> String {
    fn key_list(keys: &[&str]) -> String {
        format!(
            "[{}]",
            keys.iter()
                .map(|key| format!("'{}'", escape_sql(key)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
    let [caller_namespace, caller_in_kubernetes, caller_cluster] =
        caller_context_sql("serverAddress");
    let address = "lower(serverAddress)";
    let host_part = format!("splitByChar(':', {address})[1]");
    let ip_literal = format!(
        "(isIPv4String({host_part}) OR isIPv6String({address}) OR isIPv6String(extract({address}, '{}')))",
        escape_sql(r"^\[([^\]]*)\]")
    );
    format!(
        "/* {SQL_MARKER} */ \
         SELECT \
           {system} AS dbSystem, \
           {address_attribute} AS serverAddress, \
           {port} AS serverPort, \
           {instance} AS dbInstance, \
           {caller_namespace} AS callerNamespace, \
           {caller_in_kubernetes} AS callerInKubernetes, \
           {caller_cluster} AS callerCluster, \
           countIf({query_span}) AS callCount \
         FROM SpanItemV3 \
         WHERE projectId = '{project}' \
           AND startTime >= {start} \
           AND startTime < {end} \
           AND kind = 'SPAN_KIND_CLIENT' \
           AND hasAny(attributeKeys, {system_keys}) \
           AND hasAny(attributeKeys, {address_keys}) \
           AND (ifNull(primaryEntityType, '') != 'RealUserMonitor' AND NOT has(attributeKeys, 'resource.oneuptime.rum.client.kind')) \
           AND dbSystem != '' \
           AND serverAddress != '' \
         GROUP BY dbSystem, serverAddress, serverPort, dbInstance, callerNamespace, callerInKubernetes, callerCluster \
         ORDER BY {ip_literal} ASC, callCount DESC \
         LIMIT {limit}",
        system = first_non_empty_attribute_sql(&SYSTEM_ATTRIBUTES),
        address_attribute = first_non_empty_attribute_sql(&ADDRESS_ATTRIBUTES),
        port = first_non_empty_attribute_sql(&PORT_ATTRIBUTES),
        instance = database_instance_sql(),
        query_span = query_span_sql(),
        project = escape_sql(&project_id.to_string()),
        start = date_time_sql(start),
        end = date_time_sql(end),
        system_keys = key_list(&SYSTEM_ATTRIBUTES),
        address_keys = key_list(&ADDRESS_ATTRIBUTES),
        limit = max_rows.max(1),
    )
}

/// `AutoCreateBudget`: whether a project may have one more discovered database, read once a
/// run and again after each one made, so a burst of new databases stops at the budget. A
/// count that cannot be read makes nothing this run.
#[derive(Debug, Default)]
pub struct AutoCreateBudget {
    under_budget: HashMap<Uuid, bool>,
}

impl AutoCreateBudget {
    /// `allowsCreate`.
    async fn allows_create(&mut self, deps: &ExecutorDeps, project_id: Uuid, budget: i64) -> bool {
        if let Some(cached) = self.under_budget.get(&project_id) {
            return *cached;
        }
        let under_budget = if budget <= 0 {
            false
        } else {
            // `countAutoCreatedDatabaseServers`: live, unarchived rows no person added.
            match sqlx::query_scalar::<_, i64>(
                r#"SELECT COUNT(*) FROM "DatabaseServer"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND "isArchived" = false
                     AND COALESCE("discoverySource", '') <> $2"#,
            )
            .bind(project_id)
            .bind(MANUAL)
            .fetch_one(&deps.pool)
            .await
            {
                Ok(count) => count < budget,
                Err(error) => {
                    tracing::error!(
                        "DatabaseServer auto-create budget check failed for project {project_id}; not creating databases this run: {error}"
                    );
                    false
                }
            }
        };
        self.under_budget.insert(project_id, under_budget);
        under_budget
    }

    /// `recordCreate`: the count moved, so it is read again before the next one.
    fn record_create(&mut self, project_id: Uuid) {
        self.under_budget.remove(&project_id);
    }
}

/// The columns of a database's row the discovery reads (`DISCOVERY_SELECT`).
#[derive(Debug, Clone)]
struct DatabaseServerRow {
    id: Uuid,
    project_id: Uuid,
    name: Option<String>,
    db_system: Option<String>,
    db_system_source: Option<String>,
    discovery_source: Option<String>,
    server_address: Option<String>,
    server_port: Option<i32>,
    kubernetes_namespace: Option<String>,
    workload_name: Option<String>,
    is_archived: bool,
    auto_archived_at: Option<DateTime<Utc>>,
    workload_identifier: Option<String>,
    workload_last_seen_at: Option<DateTime<Utc>>,
}

impl DatabaseServerRow {
    /// `isWorkloadGone`: a workload's row its workload has not been seen of for an hour.
    fn is_workload_gone(&self, now: DateTime<Utc>) -> bool {
        if self.workload_identifier.is_none() {
            return false;
        }
        self.workload_last_seen_at
            .is_none_or(|seen| seen < now - ChronoDuration::minutes(WORKLOAD_GONE_MINUTES))
    }

    /// `isRetiredFor(row, ClientSpans)` (`isRetiredWorkloadRow`): a row discovery archived
    /// after its workload went away, which application traces neither bring back nor see.
    fn is_retired(&self, now: DateTime<Utc>) -> bool {
        self.is_archived && self.auto_archived_at.is_some() && self.is_workload_gone(now)
    }
}

/// An endpoint's row in `DatabaseServerEndpoint` (`DatabaseServerEndpointOwner`).
#[derive(Debug, Clone)]
struct EndpointOwner {
    endpoint_id: Uuid,
    database_server_id: Uuid,
    source: Option<String>,
    last_matched_at: Option<DateTime<Utc>>,
}

/// `findDatabaseEndpointOwners`: which of `endpoints` already belong to a database, in one
/// query for the whole run.
async fn endpoint_owners(
    deps: &ExecutorDeps,
    project_id: Uuid,
    endpoints: &[String],
) -> Result<HashMap<String, Uuid>, sqlx::Error> {
    if endpoints.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT endpoint, "databaseServerId" FROM "DatabaseServerEndpoint"
           WHERE "projectId" = $1 AND endpoint = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(endpoints)
    .fetch_all(&deps.pool)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some((
                row.try_get::<String, _>("endpoint").ok()?,
                row.try_get::<Uuid, _>("databaseServerId").ok()?,
            ))
        })
        .collect())
}

/// `findOwnerByEndpoint`.
async fn find_owner(
    deps: &ExecutorDeps,
    project_id: Uuid,
    endpoint: &str,
) -> Result<Option<EndpointOwner>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT _id, "databaseServerId", source, "lastMatchedAt" FROM "DatabaseServerEndpoint"
           WHERE "projectId" = $1 AND endpoint = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(endpoint.trim())
    .fetch_optional(&deps.pool)
    .await?;
    Ok(row.and_then(|row| {
        Some(EndpointOwner {
            endpoint_id: row.try_get("_id").ok()?,
            database_server_id: row.try_get("databaseServerId").ok()?,
            source: row.try_get("source").ok().flatten(),
            last_matched_at: row.try_get("lastMatchedAt").ok().flatten(),
        })
    }))
}

/// `findByIdInProject`.
async fn find_row(
    deps: &ExecutorDeps,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<DatabaseServerRow>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT _id, "projectId", name, "dbSystem", "dbSystemSource", "discoverySource",
                  "serverAddress", "serverPort", "kubernetesNamespace", "workloadName",
                  "isArchived", "autoArchivedAt", "workloadIdentifier", "workloadLastSeenAt"
           FROM "DatabaseServer"
           WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await?;
    Ok(row.and_then(|row| {
        Some(DatabaseServerRow {
            id: row.try_get("_id").ok()?,
            project_id: row.try_get("projectId").ok()?,
            name: row.try_get("name").ok().flatten(),
            db_system: row.try_get("dbSystem").ok().flatten(),
            db_system_source: row.try_get("dbSystemSource").ok().flatten(),
            discovery_source: row.try_get("discoverySource").ok().flatten(),
            server_address: row.try_get("serverAddress").ok().flatten(),
            server_port: row.try_get("serverPort").ok().flatten(),
            kubernetes_namespace: row.try_get("kubernetesNamespace").ok().flatten(),
            workload_name: row.try_get("workloadName").ok().flatten(),
            is_archived: row.try_get("isArchived").unwrap_or(false),
            auto_archived_at: row.try_get("autoArchivedAt").ok().flatten(),
            workload_identifier: row.try_get("workloadIdentifier").ok().flatten(),
            workload_last_seen_at: row.try_get("workloadLastSeenAt").ok().flatten(),
        })
    }))
}

/// `markEndpointMatched`: telemetry just matched the endpoint to its database, so its
/// `lastMatchedAt` moves, at most once an hour. A workload's endpoint is left alone: its
/// time says when its workload last named it.
async fn mark_endpoint_matched(deps: &ExecutorDeps, owner: &EndpointOwner, now: DateTime<Utc>) {
    if owner.source.as_deref() == Some("workload") {
        return;
    }
    let refresh_before = now - ChronoDuration::seconds(ENDPOINT_MATCH_REFRESH_SECONDS);
    if owner
        .last_matched_at
        .is_some_and(|matched| matched > refresh_before)
    {
        return;
    }
    if let Err(error) =
        sqlx::query(r#"UPDATE "DatabaseServerEndpoint" SET "lastMatchedAt" = $1 WHERE _id = $2"#)
            .bind(now)
            .bind(owner.endpoint_id)
            .execute(&deps.pool)
            .await
    {
        tracing::warn!(
            "DatabaseServerEndpointService: could not record a match of endpoint {}: {error}",
            owner.endpoint_id
        );
    }
}

/// `restoreIfAutoArchived`: a database discovery archived for being quiet is restored when it
/// is seen again, and its feed says so. A person's archive, or a restore of their own in the
/// meantime, stands.
async fn restore_if_auto_archived(deps: &ExecutorDeps, row: &DatabaseServerRow) -> bool {
    if !row.is_archived || row.auto_archived_at.is_none() {
        return false;
    }
    let restored = sqlx::query(
        r#"UPDATE "DatabaseServer"
           SET "isArchived" = false, "archivedAt" = NULL, "archivedByUserId" = NULL,
               "autoArchivedAt" = NULL, "updatedAt" = CURRENT_TIMESTAMP
           WHERE _id = $1 AND "projectId" = $2 AND "isArchived" = true
             AND "autoArchivedAt" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(row.id)
    .bind(row.project_id)
    .execute(&deps.pool)
    .await;
    match restored {
        Ok(done) if done.rows_affected() > 0 => {
            let link = database_link(deps, row.project_id, row.id).await;
            let info = FeedMarkdown::template(
                &[
                    "♻️ ",
                    " was restored from the archive automatically - it was seen again after being archived for inactivity.",
                ],
                &[MarkdownArg::Markdown(&link)],
            );
            create_feed_item(
                &deps.service,
                DATABASE_SERVER_FEED,
                FeedItem {
                    record_id: row.id.to_string(),
                    project_id: row.project_id.to_string(),
                    event_type: "DatabaseServerRestored".to_string(),
                    feed_info_in_markdown: info.into_string(),
                    display_color: Some(BLUE_500.to_string()),
                    ..FeedItem::default()
                },
            )
            .await;
            true
        }
        Ok(_) => false,
        Err(error) => {
            tracing::warn!(
                "DatabaseServerService: could not restore auto-archived database {}: {error}",
                row.id
            );
            false
        }
    }
}

/// `getDatabaseServerMarkdownLink`: `[Database <name>](<its page>)`.
pub(crate) async fn database_link(
    deps: &ExecutorDeps,
    project_id: Uuid,
    id: Uuid,
) -> ou_markdown::MarkdownText {
    let dashboard = DashboardUrl::from_env(&deps.env);
    let project = project_id.to_string();
    let record = id.to_string();
    match DATABASE_PAGE
        .markdown_link(&deps.service, &dashboard, &project, &record)
        .await
    {
        Ok(link) => link,
        Err(error) => {
            tracing::warn!(
                "DatabaseServerService: could not read database {id} for its feed: {error}"
            );
            FeedMarkdown::template(
                &["[Database](", ")"],
                &[MarkdownArg::Text(
                    &DATABASE_PAGE.link(&dashboard, &project, &record),
                )],
            )
        }
    }
}

/// `recordSighting`: an application called the database, so its `lastSeenAt` moves, at most
/// once a minute. Whether its collector reports is not this call's to say.
async fn record_sighting(deps: &ExecutorDeps, id: Uuid, now: DateTime<Utc>) {
    let seen_before = now - ChronoDuration::seconds(LAST_SEEN_THROTTLE_SECONDS);
    if let Err(error) = sqlx::query(
        r#"UPDATE "DatabaseServer" SET "lastSeenAt" = $1
           WHERE _id = $2 AND "deletedAt" IS NULL
             AND ("lastSeenAt" IS NULL OR "lastSeenAt" < $3)"#,
    )
    .bind(now)
    .bind(id)
    .bind(seen_before)
    .execute(&deps.pool)
    .await
    {
        tracing::warn!(
            "DatabaseServerService: could not record a sighting of database {id}: {error}"
        );
    }
}

/// What a claim of an endpoint came to (`DatabaseServerEndpointClaimResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claim {
    Claimed,
    AlreadyOwnedByThis,
    OwnedByOther,
}

/// `claimEndpoint`: makes an endpoint the database's, never taking it from another. Of two
/// writers racing for it, the unique index lets one through, and the other hears who won.
async fn claim_endpoint(
    deps: &ExecutorDeps,
    project_id: Uuid,
    database_server_id: Uuid,
    endpoint: &str,
    is_primary: bool,
    now: DateTime<Utc>,
) -> Result<Claim, sqlx::Error> {
    let classify = |owner: &EndpointOwner| {
        if owner.database_server_id == database_server_id {
            Claim::AlreadyOwnedByThis
        } else {
            Claim::OwnedByOther
        }
    };
    if let Some(owner) = find_owner(deps, project_id, endpoint).await? {
        let claim = classify(&owner);
        if claim == Claim::AlreadyOwnedByThis {
            mark_endpoint_matched(deps, &owner, now).await;
        }
        return Ok(claim);
    }
    let inserted = sqlx::query(
        r#"INSERT INTO "DatabaseServerEndpoint"
               (_id, "createdAt", "updatedAt", version, "projectId", "databaseServerId",
                endpoint, "isPrimary", source, "lastMatchedAt", "createdByActorType")
           VALUES ($1, $2, $2, 1, $3, $4, $5, $6, 'auto', $2, 'System')
           ON CONFLICT ("projectId", endpoint) DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(database_server_id)
    .bind(endpoint)
    .bind(is_primary)
    .execute(&deps.pool)
    .await?;
    if inserted.rows_affected() > 0 {
        return Ok(Claim::Claimed);
    }
    // Lost the race, or a deleted alias still holds the name: whoever holds it now says.
    Ok(find_owner(deps, project_id, endpoint)
        .await?
        .map_or(Claim::OwnedByOther, |owner| classify(&owner)))
}

/// `claimSiblingEndpoints`: the other members of one managed cluster become aliases of its
/// row - only those that mean one database everywhere, and only while nothing owns them.
async fn claim_sibling_endpoints(
    deps: &ExecutorDeps,
    project_id: Uuid,
    database_server_id: Uuid,
    endpoints: &[&DatabaseEndpoint],
    owners: &mut HashMap<String, Uuid>,
    now: DateTime<Utc>,
) {
    for endpoint in endpoints {
        let formatted = endpoint.format();
        if owners.contains_key(&formatted) || endpoint.scope() != Scope::Global {
            continue;
        }
        match claim_endpoint(deps, project_id, database_server_id, &formatted, false, now).await {
            Ok(Claim::OwnedByOther) => {}
            Ok(_) => {
                owners.insert(formatted, database_server_id);
            }
            Err(error) => tracing::error!(
                "ComputeServiceDependencies: claiming endpoint {formatted} for database {database_server_id} failed: {error}"
            ),
        }
    }
}

/// `applyDatabaseSystemEvidence` with what application traces call the database: the
/// engine the evidence decides is written - only while the engine and its evidence are still
/// what was read, and with the name discovery generated for the old engine renamed - and a
/// change of engine is told in the database's feed. Never fails: a failure is logged.
async fn apply_engine_evidence(deps: &ExecutorDeps, row: &DatabaseServerRow, system: &str) {
    let Some(current) = row
        .db_system
        .as_deref()
        .filter(|current| !current.is_empty())
    else {
        return;
    };
    let current_evidence = Evidence::of_row(
        row.db_system_source.as_deref(),
        row.discovery_source.as_deref(),
    );
    let Some((decided, evidence)) = decide_engine(
        Some(current),
        current_evidence,
        system,
        Evidence::ClientSpans,
    ) else {
        return;
    };
    let engine_changed = normalize_engine(current).as_deref() != Some(decided.as_str());
    let renamed = if engine_changed {
        rename_for(
            &NameSource {
                name: row.name.as_deref(),
                db_system: row.db_system.as_deref(),
                server_address: row.server_address.as_deref(),
                server_port: row.server_port.map(i64::from),
                kubernetes_namespace: row.kubernetes_namespace.as_deref(),
                workload_name: row.workload_name.as_deref(),
            },
            &decided,
        )
    } else {
        None
    };
    // `writeDatabaseSystemIfUnchanged`: recording stronger evidence of the same engine is
    // bookkeeping, and moves neither the engine nor `updatedAt`.
    let written = sqlx::query_scalar::<_, String>(
        r#"WITH written AS (
               UPDATE "DatabaseServer"
               SET "dbSystemSource" = $1,
                   "dbSystem" = COALESCE($2, "dbSystem"),
                   name = CASE WHEN $3::text IS NOT NULL AND name IS NOT DISTINCT FROM $4
                               THEN $3 ELSE name END,
                   "updatedAt" = CASE WHEN $2::text IS NULL THEN "updatedAt"
                                      ELSE CURRENT_TIMESTAMP END
               WHERE _id = $5 AND "projectId" = $6 AND "deletedAt" IS NULL
                 AND "dbSystem" IS NOT DISTINCT FROM $7
                 AND "dbSystemSource" IS NOT DISTINCT FROM $8
               RETURNING name
           )
           SELECT name FROM written"#,
    )
    .bind(evidence.as_str())
    .bind(engine_changed.then_some(decided.as_str()))
    .bind(renamed.as_deref())
    .bind(row.name.as_deref())
    .bind(row.id)
    .bind(row.project_id)
    .bind(current)
    .bind(row.db_system_source.as_deref())
    .fetch_optional(&deps.pool)
    .await;
    match written {
        // Another writer changed the engine or its evidence since the row was read: theirs
        // stands, and is theirs to tell.
        Ok(None) => {}
        Ok(Some(_)) if engine_changed => {
            tracing::info!(
                "DatabaseServerService: database {} is now identified as {decided} (was {current}), from {} evidence.",
                row.id,
                evidence.as_str()
            );
            let link = database_link(deps, row.project_id, row.id).await;
            let now_shown = engine_display_name(&decided);
            let was_shown = engine_display_name(current);
            let info = FeedMarkdown::template(
                &[
                    "🔎 ",
                    " is now identified as **",
                    "** (it was shown as ",
                    "), from ",
                    ".",
                ],
                &[
                    MarkdownArg::Markdown(&link),
                    MarkdownArg::Text(&now_shown),
                    MarkdownArg::Text(&was_shown),
                    MarkdownArg::Text(evidence.label()),
                ],
            );
            create_feed_item(
                &deps.service,
                DATABASE_SERVER_FEED,
                FeedItem {
                    record_id: row.id.to_string(),
                    project_id: row.project_id.to_string(),
                    event_type: "DatabaseServerUpdated".to_string(),
                    feed_info_in_markdown: info.into_string(),
                    more_information_in_markdown: Some(ENGINE_CORRECTED_MORE.to_string()),
                    display_color: Some(GRAY_500.to_string()),
                    ..FeedItem::default()
                },
            )
            .await;
        }
        Ok(Some(_)) => {}
        Err(error) => tracing::warn!(
            "DatabaseServerService: could not update the engine of database {}: {error}",
            row.id
        ),
    }
}

/// `findOrCreateByEndpoint(…, allowCreate: false)` for client spans: the row that owns the
/// endpoint, matched now, its engine weighed against the one the spans name, and restored
/// when discovery archived it while its workload is still there. None for an endpoint nothing owns, and for the archived row of a workload that is
/// gone, which application traces neither restore nor see.
async fn find_owner_row(
    deps: &ExecutorDeps,
    project_id: Uuid,
    endpoint: &str,
    system: &str,
    now: DateTime<Utc>,
) -> Result<Option<DatabaseServerRow>, sqlx::Error> {
    let Some(owner) = find_owner(deps, project_id, endpoint).await? else {
        return Ok(None);
    };
    let row = find_row(deps, project_id, owner.database_server_id).await?;
    if row.as_ref().is_some_and(|row| row.is_retired(now)) {
        return Ok(None);
    }
    mark_endpoint_matched(deps, &owner, now).await;
    if let Some(row) = &row {
        // `recordOwnerSighting`: the engine reported is weighed, then the row is restored.
        apply_engine_evidence(deps, row, system).await;
        if !row.is_workload_gone(now) {
            restore_if_auto_archived(deps, row).await;
        }
    }
    Ok(row)
}

/// `createEndpointDatabaseServer` for client spans: the row of a database applications call,
/// named after its address (or its managed cluster), seen now, with the endpoint as its
/// primary one. A row the same engine family and endpoint already has (a racing writer's) is
/// found instead; a new row that loses its endpoint to another database is removed before
/// anybody saw it, and that database's row is answered.
async fn create_row(
    deps: &ExecutorDeps,
    project_id: Uuid,
    discovered: &DiscoveredEndpoint,
    now: DateTime<Utc>,
) -> Result<Option<(DatabaseServerRow, bool)>, sqlx::Error> {
    let system: String = discovered.system.chars().take(100).collect();
    if system.is_empty() || discovered.endpoint.scope() != Scope::Global {
        return Ok(None);
    }
    let formatted = discovered.endpoint.format();
    let database_identifier: String = identifier(&system, &discovered.endpoint)
        .chars()
        .take(500)
        .collect();
    let name: String = discovered
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| server_display_name(&system, Named::Endpoint(&discovered.endpoint)))
        .chars()
        .take(100)
        .collect();
    let server_address: String = discovered.endpoint.host.chars().take(500).collect();
    let id = Uuid::new_v4();
    let inserted = sqlx::query(
        r#"INSERT INTO "DatabaseServer"
               (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                "databaseIdentifier", "dbSystem", "serverAddress", "serverPort",
                "discoverySource", "lastSeenAt", "isArchived", "createdByActorType")
           VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $2, false, 'System')
           ON CONFLICT ("projectId", "databaseIdentifier") DO NOTHING"#,
    )
    .bind(id)
    .bind(now)
    .bind(project_id)
    .bind(&name)
    .bind(Slug::get_slug(&name, Some(100)))
    .bind(&database_identifier)
    .bind(&system)
    .bind(&server_address)
    .bind(discovered.endpoint.port.map(i32::from))
    .bind(CLIENT_SPANS)
    .execute(&deps.pool)
    .await?;
    let created_here = inserted.rows_affected() > 0;
    let row = if created_here {
        find_row(deps, project_id, id).await?
    } else {
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "DatabaseServer"
               WHERE "projectId" = $1 AND "databaseIdentifier" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&database_identifier)
        .fetch_optional(&deps.pool)
        .await?;
        match existing {
            Some(existing) => find_row(deps, project_id, existing).await?,
            None => None,
        }
    };
    let Some(row) = row else {
        return Ok(None);
    };
    if !created_here && row.is_retired(now) {
        return Ok(None);
    }
    let claim = match claim_endpoint(deps, project_id, row.id, &formatted, true, now).await {
        Ok(claim) => claim,
        Err(error) => {
            if created_here {
                delete_orphan(deps, project_id, row.id).await;
            }
            return Err(error);
        }
    };
    if claim == Claim::OwnedByOther {
        if created_here {
            delete_orphan(deps, project_id, row.id).await;
        }
        return Ok(find_owner_row(deps, project_id, &formatted, &system, now)
            .await?
            .map(|owner| (owner, false)));
    }
    if created_here {
        write_created_feed(deps, &row, &database_identifier, &formatted).await;
        // And its project's label and owner rules, as `runCreatedSideEffects` applied them to
        // the row that won its endpoint.
        apply_rules_to_discovered_resource(
            &deps.pool,
            "DatabaseServer",
            &project_id.to_string(),
            &row.id.to_string(),
        )
        .await;
    } else {
        restore_if_auto_archived(deps, &row).await;
    }
    Ok(Some((row, created_here)))
}

/// `deleteOrphanedDatabaseServer`: a row made here that lost its endpoint, removed before
/// anybody saw it.
async fn delete_orphan(deps: &ExecutorDeps, project_id: Uuid, id: Uuid) {
    if let Err(error) =
        sqlx::query(r#"DELETE FROM "DatabaseServer" WHERE _id = $1 AND "projectId" = $2"#)
            .bind(id)
            .bind(project_id)
            .execute(&deps.pool)
            .await
    {
        tracing::warn!("DatabaseServerService: could not delete orphaned database {id}: {error}");
    }
}

/// `writeDatabaseServerCreatedFeed` for a database application traces found: what found it,
/// and the endpoint they called.
async fn write_created_feed(
    deps: &ExecutorDeps,
    row: &DatabaseServerRow,
    database_identifier: &str,
    endpoint: &str,
) {
    let link = database_link(deps, row.project_id, row.id).await;
    let info = FeedMarkdown::template(
        &[
            "🤖 ",
            " was created automatically: detected from application traces calling ",
            ".",
        ],
        &[MarkdownArg::Markdown(&link), MarkdownArg::Text(endpoint)],
    );
    let created_by = FeedMarkdown::as_markdown(
        "**Created by**: No user. OneUptime created this database on its own.",
    );
    let how = FeedMarkdown::as_markdown(
        "**How it was created**: Instrumented applications sent database CLIENT spans (OpenTelemetry) that call this server, often enough in a 15-minute window, so OneUptime registered the server they call.",
    );
    let discovered_from = FeedMarkdown::as_markdown("**Discovered from**: Application traces");
    let identifier_line = FeedMarkdown::template(
        &["**Database identifier**: `", "`"],
        &[MarkdownArg::Text(database_identifier)],
    );
    let more = FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&created_by),
            MarkdownArg::Markdown(&how),
            MarkdownArg::Markdown(&discovered_from),
            MarkdownArg::Markdown(&identifier_line),
        ],
        "\n\n",
    );
    create_feed_item(
        &deps.service,
        DATABASE_SERVER_FEED,
        FeedItem {
            record_id: row.id.to_string(),
            project_id: row.project_id.to_string(),
            event_type: "DatabaseServerCreated".to_string(),
            feed_info_in_markdown: info.into_string(),
            more_information_in_markdown: Some(more.into_string()),
            display_color: Some(GREEN_500.to_string()),
            ..FeedItem::default()
        },
    )
    .await;
}

/// What matching one discovered database came to (`DatabaseEndpointMatch`).
#[derive(Debug, Default)]
struct Matched {
    rows: Vec<DatabaseServerRow>,
    created: bool,
    over_budget: bool,
}

/// `matchDatabaseServerForEndpoint`: one discovered database's row(s). Endpoints a row owns
/// are looked up without leave to make one, and when they all belong to one row its other
/// members join it; an endpoint nothing owns is made a row only when the create policy and
/// the project's budget allow, named after its managed cluster when it is one.
async fn match_database(
    deps: &ExecutorDeps,
    project_id: Uuid,
    discovered: &DiscoveredEndpoint,
    owners: &mut HashMap<String, Uuid>,
    settings: &DatabaseDiscoverySettings,
    budget: &mut AutoCreateBudget,
    now: DateTime<Utc>,
) -> Result<Matched, sqlx::Error> {
    let endpoints = discovered.endpoints();
    let mut owner_ids: HashSet<Uuid> = HashSet::new();
    let mut owned: Vec<String> = Vec::new();
    for endpoint in &endpoints {
        let formatted = endpoint.format();
        if let Some(owner) = owners.get(&formatted) {
            owner_ids.insert(*owner);
            owned.push(formatted);
        }
    }

    if !owned.is_empty() {
        let mut rows: Vec<DatabaseServerRow> = Vec::new();
        for endpoint in &owned {
            if let Some(row) =
                find_owner_row(deps, project_id, endpoint, &discovered.system, now).await?
            {
                if !rows.iter().any(|seen| seen.id == row.id) {
                    rows.push(row);
                }
            }
        }
        if let ([row], 1) = (rows.as_slice(), owner_ids.len()) {
            claim_sibling_endpoints(deps, project_id, row.id, &endpoints, owners, now).await;
        }
        return Ok(Matched {
            rows,
            ..Matched::default()
        });
    }

    if !discovered.may_create(settings.min_calls) {
        return Ok(Matched::default());
    }
    if !budget
        .allows_create(deps, project_id, settings.auto_create_budget)
        .await
    {
        return Ok(Matched {
            over_budget: true,
            ..Matched::default()
        });
    }
    let Some((row, created)) = create_row(deps, project_id, discovered, now).await? else {
        return Ok(Matched::default());
    };
    if created {
        budget.record_create(project_id);
    }
    owners.insert(discovered.endpoint.format(), row.id);
    claim_sibling_endpoints(deps, project_id, row.id, &endpoints, owners, now).await;
    Ok(Matched {
        rows: vec![row],
        created,
        over_budget: false,
    })
}

/// `discoverDatabaseServersForProject`: every database the project's database `CLIENT` spans
/// called between `start` and `end` matched to its row, made when it may be, and seen once.
/// The members of one managed cluster are one database. Never fails: a database that fails
/// is logged and the next one tried. Answers how many rows were seen.
pub async fn discover_database_servers(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    settings: &DatabaseDiscoverySettings,
    budget: &mut AutoCreateBudget,
) -> u64 {
    let sql = endpoint_sql(&project_id, start, end, MAX_DATABASE_ENDPOINT_ROWS);
    let rows = match clickhouse
        .query_readonly_json_rows::<JsonValue>(&sql, QUERY_SECONDS)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "ComputeServiceDependencies: database endpoint discovery failed for project {project_id}: {error}"
            );
            return 0;
        }
    };
    if rows.len() >= MAX_DATABASE_ENDPOINT_ROWS {
        tracing::warn!(
            "ComputeServiceDependencies: project {project_id} called at least {MAX_DATABASE_ENDPOINT_ROWS} database endpoint groups in the window; only the first {MAX_DATABASE_ENDPOINT_ROWS} (host names before IP addresses, then the busiest) were matched to databases this run"
        );
    }
    let rows: Vec<EndpointRow> = rows.iter().map(EndpointRow::of_json).collect();
    let discovered = resolve_endpoint_rows(&rows);
    if discovered.is_empty() {
        return 0;
    }

    let mut every_endpoint: Vec<String> = discovered
        .iter()
        .flat_map(|found| found.endpoints().into_iter().map(DatabaseEndpoint::format))
        .collect();
    every_endpoint.sort();
    every_endpoint.dedup();
    let mut owners = match endpoint_owners(deps, project_id, &every_endpoint).await {
        Ok(owners) => owners,
        Err(error) => {
            tracing::error!(
                "ComputeServiceDependencies: database endpoint discovery failed for project {project_id}: {error}"
            );
            return 0;
        }
    };

    let now = Utc::now();
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut created = 0u64;
    let mut over_budget = 0u64;
    for found in &discovered {
        match match_database(deps, project_id, found, &mut owners, settings, budget, now).await {
            Ok(matched) => {
                over_budget += u64::from(matched.over_budget);
                created += u64::from(matched.created);
                // A row several endpoints belong to is seen once.
                for row in matched.rows {
                    if seen.insert(row.id) {
                        record_sighting(deps, row.id, now).await;
                    }
                }
            }
            Err(error) => tracing::error!(
                "ComputeServiceDependencies: database endpoint {} failed for project {project_id}: {error}",
                found.endpoint.format()
            ),
        }
    }
    if over_budget > 0 {
        tracing::warn!(
            "ComputeServiceDependencies: {over_budget} new database endpoint(s) called by client spans were not created because project {project_id} reached its auto-create budget ({AUTO_CREATE_BUDGET_SETTING})"
        );
    }
    if !seen.is_empty() {
        tracing::debug!(
            "ComputeServiceDependencies: sighted {} database(s) ({created} new) from client spans for project {project_id}.",
            seen.len()
        );
    }
    u64::try_from(seen.len()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn the_query_reads_one_project_s_client_spans_in_the_window_and_groups_what_matters() {
        let project = Uuid::nil();
        let sql = endpoint_sql(
            &project,
            at("2026-09-24T09:45:00Z"),
            at("2026-09-24T10:00:00Z"),
            321,
        );
        for part in [
            "/* oneuptime:database-endpoint-discovery */",
            "FROM SpanItemV3",
            "projectId = '00000000-0000-0000-0000-000000000000'",
            "startTime >= toDateTime64('2026-09-24 09:45:00.000000000', 9)",
            "startTime < toDateTime64('2026-09-24 10:00:00.000000000', 9)",
            "kind = 'SPAN_KIND_CLIENT'",
            "hasAny(attributeKeys, ['db.system.name', 'db.system'])",
            "hasAny(attributeKeys, ['server.address', 'net.peer.name', 'network.peer.address', 'net.sock.peer.addr'])",
            "multiIf(attributes['db.system.name'] != '', attributes['db.system.name'], attributes['db.system'] != '', attributes['db.system'], '') AS dbSystem",
            "NOT has(attributeKeys, 'resource.oneuptime.rum.client.kind')",
            "GROUP BY dbSystem, serverAddress, serverPort, dbInstance, callerNamespace, callerInKubernetes, callerCluster",
            "callCount DESC",
            "LIMIT 321",
            "'pg-pool.connect'",
            "'pdo::__construct'",
        ] {
            assert!(sql.contains(part), "{part} in {sql}");
        }
        assert!(endpoint_sql(
            &project,
            at("2026-09-24T09:45:00Z"),
            at("2026-09-24T10:00:00Z"),
            0
        )
        .contains("LIMIT 1"));
    }

    #[test]
    fn a_text_in_the_query_cannot_end_its_literal() {
        assert_eq!(escape_sql(r"a'b\c"), r"a\'b\\c");
        assert!(caller_context_sql("serverAddress")[2].contains(r"(?:^|[/@:]|\\[)"));
    }

    #[test]
    fn the_settings_are_read_as_node_read_them() {
        let read = |pairs: &[(&str, &str)]| {
            DatabaseDiscoverySettings::of(&EnvSource::from_pairs(pairs.iter().copied()))
        };
        assert_eq!(
            read(&[]),
            DatabaseDiscoverySettings {
                min_calls: 10,
                auto_create_budget: 500
            }
        );
        let set = read(&[
            (MIN_CALLS_SETTING, " 25 "),
            (AUTO_CREATE_BUDGET_SETTING, "7"),
        ]);
        assert_eq!((set.min_calls, set.auto_create_budget), (25, 7));
        // Below the least, the least: 0 calls is 1, and a budget below 0 makes no database.
        let low = read(&[(MIN_CALLS_SETTING, "0"), (AUTO_CREATE_BUDGET_SETTING, "-5")]);
        assert_eq!((low.min_calls, low.auto_create_budget), (1, 0));
        let junk = read(&[
            (MIN_CALLS_SETTING, "many"),
            (AUTO_CREATE_BUDGET_SETTING, "1.5"),
        ]);
        assert_eq!((junk.min_calls, junk.auto_create_budget), (10, 500));
    }

    #[test]
    fn a_workload_s_row_is_retired_only_once_archived_and_its_workload_gone() {
        let now = at("2026-09-24T10:00:00Z");
        let row = DatabaseServerRow {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            name: None,
            db_system: Some("postgresql".to_string()),
            db_system_source: None,
            discovery_source: Some(CLIENT_SPANS.to_string()),
            server_address: None,
            server_port: None,
            kubernetes_namespace: None,
            workload_name: None,
            is_archived: true,
            auto_archived_at: Some(at("2026-09-20T10:00:00Z")),
            workload_identifier: Some("postgresql|kubernetes:prod/shop/statefulset/pg".to_string()),
            workload_last_seen_at: Some(at("2026-09-20T10:00:00Z")),
        };
        assert!(row.is_retired(now));
        let fresh = DatabaseServerRow {
            workload_last_seen_at: Some(at("2026-09-24T09:30:00Z")),
            ..row.clone()
        };
        assert!(!fresh.is_retired(now));
        let endpoint_row = DatabaseServerRow {
            workload_identifier: None,
            ..row.clone()
        };
        assert!(!endpoint_row.is_retired(now));
        let by_a_person = DatabaseServerRow {
            auto_archived_at: None,
            ..row
        };
        assert!(!by_a_person.is_retired(now));
    }
}

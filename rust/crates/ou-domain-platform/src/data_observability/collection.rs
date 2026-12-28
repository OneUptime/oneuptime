//! Table health collected by OneUptime's own workers (Node's `DataObservabilityRunner.ts`,
//! `DataObservabilityJobs.ts` and `DatabaseConnectionGuard.ts` at `9d77202ce4e`).
//!
//! A self-managed database with a connection string saved on its store is collected here; one
//! read by a probe or a Database Agent is collected by them and never here, so its credentials
//! never have to leave the customer's network. Every five minutes the schedule claims the stores
//! that are due and queues a job for each (`DataObservability:CollectStore`, deduplicated by the
//! store); the job collects the store, runs its due checks in the same session, and records what
//! it found.
//!
//! Before a worker connects, every host the connection string can reach is held to the egress
//! guard every HTTP data source is: no loopback, link-local or metadata address anywhere, and no
//! private address where the server keeps off them (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, or
//! billing).

use crate::data_observability::check_ingest::{record_check_results, IngestStore};
use crate::data_observability::check_planner::plan_due_checks;
use crate::data_observability::dataverse_tables::read_watched_dataverse_tables;
use crate::data_observability::engines::bigquery::{
    build_bigquery_connection_string, BigQueryConnection,
};
use crate::data_observability::engines::mongodb::read_mongo_uri;
use crate::data_observability::metric_rows::MetricRowsWriter;
use crate::data_observability::skipped_tables::read_skipped_tables;
use crate::data_observability::storage_paths::{
    collect_storage_paths, is_object_store_kind, read_watched_paths, CloudStore,
};
use crate::data_observability::table_health::{
    collect_table_health_with_transport, default_collector_transport,
    query_history_lookback_in_seconds, TableHealthCollectOptions,
};
use crate::data_observability::table_health_ingest::{
    record_failure, record_snapshot, IngestContext, TableHealthIngestResult, WatchedTableRoom,
};
use crate::data_security::kinds::name_in_cloud;
use crate::data_security::response::NO_CLOUDS_ON_THIS_SERVER;
use crate::security_data_hooks::common::worker_job;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use hickory_resolver::Resolver;
use ou_cache::CacheBackend;
use ou_crypto::try_read_stored_value;
use ou_data_source_reader::dataverse::read_dataverse_connection;
use ou_data_source_reader::sql_server::SqlServerTarget;
use ou_db_pg::data_store_kinds::{collector_engine_of_kind, DATA_OBSERVABILITY_KINDS};
use ou_db_pg::PgService;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_http_kit::egress::{check_address, ip_literal};
use ou_http_kit::{Hosts, SsrfPolicy};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_oracle_reader::OracleSettings;
use ou_runtime::job_places::WaitsOutside;
use ou_security_connectors::ConnectorTransport;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

/// The job that collects one store.
pub const COLLECT_STORE_JOB: &str = "DataObservability:CollectStore";
/// The most stores one claim takes.
pub const STORES_CLAIMED_PER_CLAIM: i64 = 500;
/// The most stores one run of the schedule claims.
pub const MOST_STORES_CLAIMED_PER_RUN: i64 = 10_000;
/// How long one run goes on claiming.
pub const CLAIM_RUN_BUDGET: std::time::Duration = std::time::Duration::from_secs(2 * 60);
/// How long a claimed store is held for its collector before it is due again.
pub const TABLE_HEALTH_CLAIM_IN_MINUTES: i64 = 15;

/// The bucket kinds whose watched paths a cloud connection lists.
pub const OBJECT_STORE_KINDS: [&str; 3] = [
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];
/// A BigQuery dataset's kind.
pub const BIGQUERY_DATASET_KIND: &str = "Google BigQuery Dataset";

/// Why a store with no connection string is not collected.
pub const NO_CONNECTION_STRING: &str = "No connection string is saved on this store. Save one, or have a probe collect it with an environment variable.";

/// `CLAIM_DUE_WORKER_STORES_STATEMENT`: the stores due for a collection on a worker, oldest due
/// first - never collected first of all - each held in the same statement (its next collection
/// moved [`TABLE_HEALTH_CLAIM_IN_MINUTES`] on, until the collection sets its real one), a store
/// another claim is holding skipped.
const CLAIM_DUE_WORKER_STORES_STATEMENT: &str = r#"WITH "due" AS (
  SELECT ds."_id" AS "_id", ds."projectId" AS "projectId", ds."nextTableHealthCollectionAt" AS "dueAt"
  FROM "DataStore" ds
  WHERE ds."deletedAt" IS NULL
    AND ds."isArchived" = false
    AND ds."isTableHealthEnabled" = true
    AND ds."projectId" IS NOT NULL
    AND (ds."nextTableHealthCollectionAt" IS NULL OR ds."nextTableHealthCollectionAt" <= $1::timestamptz)
    AND (
      (ds."kind" = ANY($2::text[]) AND ds."connectionString" IS NOT NULL
        AND ds."scanProbeId" IS NULL AND ds."tableHealthDatabaseServerId" IS NULL)
      OR (ds."kind" = $3 AND ds."connectionString" IS NULL AND ds."cloudConnectionId" IS NOT NULL)
      OR (ds."kind" = ANY($4::text[]) AND ds."watchedPaths" IS NOT NULL AND ds."cloudConnectionId" IS NOT NULL)
    )
  ORDER BY ds."nextTableHealthCollectionAt" ASC NULLS FIRST, ds."_id" ASC
  LIMIT $5
  FOR NO KEY UPDATE OF ds SKIP LOCKED
),
"claimed" AS (
  UPDATE "DataStore" AS ds
  SET "nextTableHealthCollectionAt" = $6::timestamptz
  FROM "due"
  WHERE ds."_id" = "due"."_id"
  RETURNING ds."_id"
)
SELECT "due"."_id" AS "_id", "due"."projectId" AS "projectId"
FROM "due"
INNER JOIN "claimed" ON "claimed"."_id" = "due"."_id"
ORDER BY "due"."dueAt" ASC NULLS FIRST, "due"."_id" ASC"#;

/// A store due for a collection on a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueStoreCollection {
    /// Its project.
    pub project_id: Uuid,
    /// The store.
    pub data_store_id: Uuid,
}

/// `claimDueStores`: up to `limit` due stores, oldest due first, each held so the next claim
/// skips it.
pub async fn claim_due_stores(
    pool: &PgPool,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<DueStoreCollection>, sqlx::Error> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    let kinds: Vec<String> = DATA_OBSERVABILITY_KINDS
        .iter()
        .map(|k| k.to_string())
        .collect();
    let buckets: Vec<String> = OBJECT_STORE_KINDS.iter().map(|k| k.to_string()).collect();
    let rows = sqlx::query(CLAIM_DUE_WORKER_STORES_STATEMENT)
        .bind(now)
        .bind(&kinds)
        .bind(BIGQUERY_DATASET_KIND)
        .bind(&buckets)
        .bind(limit)
        .bind(now + Duration::minutes(TABLE_HEALTH_CLAIM_IN_MINUTES))
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(DueStoreCollection {
                project_id: row.try_get("projectId")?,
                data_store_id: row.try_get("_id")?,
            })
        })
        .collect()
}

/// The job that collects `store`, deduplicated by the store, keeping the latest asked for
/// (`queueTableHealthCollection`).
pub fn collect_store_job(store: &DueStoreCollection) -> EnqueueJob {
    worker_job(
        COLLECT_STORE_JOB,
        json!({
            "projectId": store.project_id.to_string(),
            "dataStoreId": store.data_store_id.to_string(),
        }),
        std::time::Duration::ZERO,
        Some(format!(
            "data-observability-collect-{}",
            store.data_store_id
        )),
    )
}

/// `queueTableHealthCollectionForEach`: each due store's collection; how many the queue took.
/// One a collection already waits for counts as queued.
pub async fn queue_collections(pool: &PgPool, stores: &[DueStoreCollection]) -> usize {
    let queue = PgJobQueue::new(pool.clone());
    for (queued, store) in stores.iter().enumerate() {
        if let Err(error) = queue.enqueue(&collect_store_job(store)).await {
            tracing::error!(
                "DataObservability: could not queue the collection of {} stores: {error}",
                stores.len()
            );
            return queued;
        }
    }
    stores.len()
}

/// `claimAndQueueDueStores`: one run of the schedule - claims the due stores
/// [`STORES_CLAIMED_PER_CLAIM`] at a time and queues each claim's collections, until none is
/// left due, [`MOST_STORES_CLAIMED_PER_RUN`] or [`CLAIM_RUN_BUDGET`] is reached, or the run's
/// deadline passes. A store claimed is always queued. Returns how many were queued.
pub async fn claim_and_queue_due_stores(
    pool: &PgPool,
    has_deadline_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<i64, sqlx::Error> {
    let started = std::time::Instant::now();
    let mut queued: i64 = 0;
    while queued < MOST_STORES_CLAIMED_PER_RUN {
        if has_deadline_passed() {
            tracing::info!(
                "DataObservability: the run's deadline passed with {queued} collections queued; the stores still due are left to the next run."
            );
            return Ok(queued);
        }
        let asked = STORES_CLAIMED_PER_CLAIM.min(MOST_STORES_CLAIMED_PER_RUN - queued);
        let due = claim_due_stores(pool, asked, Utc::now()).await?;
        // A claim the queue refuses ends the run: its stores are held, and claimed again once
        // the hold lapses.
        if !due.is_empty() && queue_collections(pool, &due).await < due.len() {
            return Ok(queued);
        }
        queued += i64::try_from(due.len()).unwrap_or(0);
        if i64::try_from(due.len()).unwrap_or(0) < asked {
            return Ok(queued);
        }
        if started.elapsed() >= CLAIM_RUN_BUDGET {
            tracing::info!(
                "DataObservability: queued {queued} collections, as many as one run has time for; the stores still due are left to the next run."
            );
            return Ok(queued);
        }
    }
    tracing::info!(
        "DataObservability: queued {queued} collections, the most one run claims; the stores still due are left to the next run."
    );
    Ok(queued)
}

/// `host` as a driver names it: without the brackets of an IPv6 address.
fn bare_host(host: &str) -> &str {
    let bare = host.strip_prefix('[').unwrap_or(host);
    bare.strip_suffix(']').unwrap_or(bare)
}

/// Where OneUptime itself may open a database connection.
#[async_trait]
pub trait DatabaseHostGuard: Send + Sync + std::fmt::Debug {
    /// Why `host` may not be reached, in the egress guard's words; none when it may.
    async fn refusal(&self, host: &str) -> Option<String>;

    /// The addresses `host` may be dialed at, or why it may not be reached. A session dials one
    /// of these and never the name again, so a name that resolves elsewhere a moment later (DNS
    /// rebinding) is never reached. By default, `host`'s addresses once [`Self::refusal`] lets it
    /// through; the egress guard answers with the very addresses it checked.
    async fn approved_addresses(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        if let Some(refusal) = self.refusal(host).await {
            return Err(refusal);
        }
        let bare = bare_host(host);
        if let Some(ip) = ip_literal(bare) {
            return Ok(vec![ip]);
        }
        tokio::net::lookup_host((bare, 0))
            .await
            .map(|found| found.map(|address| address.ip()).collect())
            .map_err(|error| format!("Could not resolve database host {bare}: {error}"))
    }
}

/// The egress guard, as every HTTP data source is held to it (`DataSourceEgressGuard`).
#[derive(Debug, Clone, Copy)]
pub struct EgressDatabaseHostGuard {
    /// Whether private addresses are kept off (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, billing).
    pub block_private_addresses: bool,
}

const DATABASE_LABEL: &str = "Database";

#[async_trait]
impl DatabaseHostGuard for EgressDatabaseHostGuard {
    async fn refusal(&self, host: &str) -> Option<String> {
        self.approved_addresses(host).await.err()
    }

    async fn approved_addresses(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        if host.is_empty() {
            return Err(format!("{DATABASE_LABEL} host is required."));
        }
        let bare = bare_host(host);
        let block = self.block_private_addresses;
        if let Some(ip) = ip_literal(bare) {
            return match check_address(ip, block) {
                Some(blocked) => Err(format!(
                    "{DATABASE_LABEL} host {bare} is not allowed: {}.",
                    blocked.reason
                )),
                None => Ok(vec![ip]),
            };
        }
        // What a host resolved to is said only where private networks are not kept off.
        let detail = !block;
        let unreachable = format!("{DATABASE_LABEL} host {bare} could not be reached.");
        // A name of the cluster's own or a forbidden one (`localhost`, a metadata service) is
        // refused before DNS, as every other outbound caller refuses it (`validate_hostname`).
        let names = SsrfPolicy {
            opaque_errors: false,
            ..SsrfPolicy::egress(block)
        };
        if let Err(error) = names.validate_hostname(bare) {
            tracing::debug!("EgressGuard: {bare} refused before DNS - {error}");
            return Err(if detail {
                format!("{DATABASE_LABEL} host {bare} is not allowed: {error}.")
            } else {
                unreachable
            });
        }
        let lower = DATABASE_LABEL.to_lowercase();
        let addresses: Vec<IpAddr> = match tokio::net::lookup_host((bare, 0)).await {
            Ok(found) => found.map(|address| address.ip()).collect(),
            Err(error) => {
                tracing::debug!("EgressGuard: could not resolve {bare} - {error}");
                return Err(if detail {
                    format!("Could not resolve {lower} host {bare}: {error}")
                } else {
                    unreachable
                });
            }
        };
        if addresses.is_empty() {
            return Err(if detail {
                format!("Could not resolve {lower} host {bare}.")
            } else {
                unreachable
            });
        }
        let refusal = addresses.iter().find_map(|ip| {
            check_address(*ip, block).map(|blocked| {
                if detail {
                    format!(
                        "{DATABASE_LABEL} host {bare} resolves to {ip}, which is not allowed: {}.",
                        blocked.reason
                    )
                } else {
                    tracing::debug!(
                        "EgressGuard: {bare} resolved to a blocked address {ip} - {}.",
                        blocked.reason
                    );
                    unreachable.clone()
                }
            })
        });
        match refusal {
            Some(refusal) => Err(refusal),
            None => Ok(addresses),
        }
    }
}

/// The addresses the egress guard approved for each host a connection string reaches: what a
/// session dials, never the host names again.
#[derive(Debug, Clone, Default)]
pub struct ApprovedHosts<'a> {
    addresses: BTreeMap<String, Vec<IpAddr>>,
    /// Who approved them, to be asked about a host that a server sends its client on to.
    guard: Option<&'a dyn DatabaseHostGuard>,
}

impl ApprovedHosts<'_> {
    /// `host`'s approved addresses, `host` as a driver names it.
    pub fn addresses_of(&self, host: &str) -> Option<&[IpAddr]> {
        self.addresses
            .get(&bare_host(host).to_ascii_lowercase())
            .map(Vec::as_slice)
    }

    /// Approves `addresses` for `host`.
    pub fn approve(&mut self, host: &str, addresses: Vec<IpAddr>) {
        self.addresses
            .insert(bare_host(host).to_ascii_lowercase(), addresses);
    }
}

/// The addresses approved for a host, or those the guard approves now for one that the connection
/// string does not name.
#[async_trait]
impl Hosts for ApprovedHosts<'_> {
    async fn addresses(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
        let approved = match (self.addresses_of(host), self.guard) {
            (Some(approved), _) => approved.to_vec(),
            (None, Some(guard)) => guard.approved_addresses(host).await?,
            (None, None) => Vec::new(),
        };
        if approved.is_empty() {
            return Err(format!("Database host {host} could not be reached."));
        }
        Ok(approved)
    }
}

const SOCKET_PATH_REFUSAL: &str = "A database reached through a local socket cannot be connected from OneUptime's servers. Connect it through a probe.";

/// The query or conninfo parameters sqlx/libpq reads as local files (certificates, keys,
/// CRLs, password/service files) on the machine that connects. On a probe that machine is the
/// customer's own; on OneUptime's servers it is OneUptime's, so here each is refused before the
/// driver connects.
const POSTGRES_FILE_PARAMETERS: &[&str] = &[
    "sslrootcert",
    "ssl-root-cert",
    "ssl-ca",
    "sslcert",
    "ssl-cert",
    "sslkey",
    "ssl-key",
    "sslcrl",
    "sslcrldir",
    "sslpassword",
    "passfile",
    "pgpassfile",
    "service",
    "servicefile",
];

const POSTGRES_FILE_REFUSAL: &str = "sslrootcert, sslcert and sslkey name files on the machine that connects, so OneUptime's servers cannot use them. Use sslmode=verify-full to check the server against public certificate authorities, or connect it through a probe.";

const POSTGRES_OPTIONS_REFUSAL: &str = "The PostgreSQL options parameter cannot override server session settings on OneUptime's servers. Connect the database through a probe if custom startup options are required.";

const MYSQL_FILE_PARAMETERS: &[&str] = &[
    "sslca", "ssl-ca", "sslcert", "ssl-cert", "sslkey", "ssl-key",
];

const MYSQL_FILE_REFUSAL: &str = "ssl-ca, ssl-cert and ssl-key name files on the machine that connects, so OneUptime's servers cannot use them. Use ssl-mode=VERIFY_IDENTITY to check the server against public certificate authorities, or connect it through a probe.";

const ORACLE_WALLET_REFUSAL: &str = "An Oracle wallet_location names a folder on the machine that connects, so OneUptime's servers cannot use it. Connect it through a probe.";

/// The options of a MongoDB connection string that name files on the machine that connects.
const MONGO_FILE_PARAMETERS: &[&str] = &[
    "tlscafile",
    "tlscertificatekeyfile",
    "tlscrlfile",
    "sslca",
    "sslpemkeyfile",
];

const MONGO_FILE_REFUSAL: &str = "tlsCAFile, tlsCertificateKeyFile and tlsCRLFile name files on the machine that connects, so OneUptime's servers cannot use them. Connect it through a probe.";

/// Those that have the driver connect elsewhere than to the hosts the string names.
const MONGO_ROUTE_PARAMETERS: &[&str] = &[
    "proxyhost",
    "proxyport",
    "proxyusername",
    "proxypassword",
    "srvservicename",
];

const MONGO_ROUTE_REFUSAL: &str = "OneUptime's servers connect only to the hosts a MongoDB connection string names, so it cannot set proxyHost or srvServiceName. Connect it through a probe.";

/// The ways to sign in that use the string's own user and password, or nothing at all. The others
/// sign in as the machine that connects.
const MONGO_SIGN_INS: &[&str] = &[
    "DEFAULT",
    "SCRAM-SHA-1",
    "SCRAM-SHA-256",
    "PLAIN",
    "MONGODB-X509",
];

const MONGO_SIGN_IN_REFUSAL: &str = "OneUptime's servers sign in to MongoDB only with a user name and password: SCRAM-SHA-256, SCRAM-SHA-1 or PLAIN. Connect it through a probe to sign in another way.";

/// Why OneUptime's servers cannot do what an option of a MongoDB connection string asks for, if
/// one does. The options are taken apart as the driver does it: an option's name is read in any
/// case, its value may be percent-encoded, and only `&` ends one.
fn mongo_options_refusal(connection_string: &str) -> Option<&'static str> {
    let (_, options) = connection_string.split_once('?')?;
    options.split('&').find_map(|option| {
        let (name, value) = option.split_once('=').unwrap_or((option, ""));
        let name = name.to_lowercase();
        let value = percent_encoding::percent_decode_str(value).decode_utf8_lossy();
        match name.as_str() {
            name if MONGO_FILE_PARAMETERS.contains(&name) => Some(MONGO_FILE_REFUSAL),
            name if MONGO_ROUTE_PARAMETERS.contains(&name) => Some(MONGO_ROUTE_REFUSAL),
            "authmechanism" if MONGO_SIGN_INS.contains(&value.as_ref()) => None,
            "authmechanism" | "authmechanismproperties" => Some(MONGO_SIGN_IN_REFUSAL),
            _ => None,
        }
    })
}

/// Strictly parses libpq `key=value` / `key = 'escaped\'value'` conninfo strings, preserving
/// every occurrence of every key (lowercased) so repeated `host=`, `hostaddr=`, or file-reading
/// parameters cannot slip past validation. Returns `Err` on malformed syntax (unterminated quote,
/// unterminated escape, or stray token without `=`).
pub fn parse_libpq_pairs(value: &str) -> Result<Vec<(String, String)>, String> {
    let chars: Vec<char> = value.chars().collect();
    let mut pairs = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let key_start = i;
        while i < chars.len() && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '_' | '-'))
        {
            i += 1;
        }
        if i == key_start {
            return Err("Malformed PostgreSQL connection string.".to_string());
        }
        let key: String = chars[key_start..i]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if chars.get(i) != Some(&'=') {
            return Err("Malformed PostgreSQL connection string.".to_string());
        }
        i += 1;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if chars.get(i) == Some(&'\'') {
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '\\' {
                    if i + 1 >= chars.len() {
                        return Err(
                            "Malformed PostgreSQL connection string: unterminated escape."
                                .to_string(),
                        );
                    }
                    val.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if chars[i] == '\'' {
                    i += 1;
                    closed = true;
                    break;
                }
                val.push(chars[i]);
                i += 1;
            }
            if !closed {
                return Err(
                    "Malformed PostgreSQL connection string: unterminated quoted value."
                        .to_string(),
                );
            }
        } else {
            while i < chars.len() && !chars[i].is_whitespace() {
                if chars[i] == '\\' {
                    if i + 1 >= chars.len() {
                        return Err(
                            "Malformed PostgreSQL connection string: unterminated escape."
                                .to_string(),
                        );
                    }
                    val.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                val.push(chars[i]);
                i += 1;
            }
        }
        pairs.push((key, val));
    }
    Ok(pairs)
}

/// Whether a PostgreSQL `options` parameter carries `-c` or `--` GUC/session-override flags
/// (allowing benign router tags such as Neon's `endpoint=ep-...`).
fn has_unsafe_postgres_options(options_value: &str) -> bool {
    options_value.split_whitespace().any(|token| {
        token == "-c"
            || token.starts_with("-c")
            || token.starts_with("--")
            || token.eq_ignore_ascii_case("-W")
    })
}

/// Returns the effective (last) explicit `hostaddr` in a PostgreSQL/Redshift connection string,
/// if any, so callers can enforce that `PgConnectOptions::hostaddr` is only ever populated from
/// guard-approved addresses.
pub(crate) fn last_postgres_hostaddr(connection_string: &str) -> Result<Option<String>, String> {
    let value = connection_string.trim();
    if value.contains("://") {
        let url = url::Url::parse(value).map_err(|e| e.to_string())?;
        Ok(named_hosts(&url, &["hostaddr"])
            .into_iter()
            .flat_map(|v| v.split(',').map(str::to_string).collect::<Vec<_>>())
            .rfind(|v| !v.is_empty()))
    } else {
        let pairs = parse_libpq_pairs(value)?;
        Ok(pairs
            .into_iter()
            .filter(|(k, _)| k == "hostaddr")
            .flat_map(|(_, v)| v.split(',').map(str::to_string).collect::<Vec<_>>())
            .rfind(|v| !v.is_empty()))
    }
}

/// Validates a PostgreSQL/Redshift connection string (refusing file-reading parameters, socket
/// paths, and unsafe `options=`) and verifies every host/hostaddr named in the string is approved
/// in `approved` before the driver parses the string.
pub(crate) fn verify_postgres_hosts_approved(
    engine: &str,
    connection_string: &str,
    approved: &ApprovedHosts<'_>,
) -> Result<(), String> {
    let hosts = database_connection_hosts(engine, connection_string)?;
    for host in &hosts {
        if approved.addresses_of(host).is_none_or(<[IpAddr]>::is_empty) {
            return Err(format!("Database host {host} could not be reached."));
        }
    }
    Ok(())
}

/// Resolves the guard-approved IP addresses for dialing a parsed `PgConnectOptions`, ensuring
/// any explicit `hostaddr` and every host named in `connection_string` was approved.
pub(crate) fn resolve_postgres_approved_addresses<'a>(
    engine: &str,
    connection_string: &str,
    options: &sqlx::postgres::PgConnectOptions,
    approved: &'a ApprovedHosts<'_>,
) -> Result<&'a [IpAddr], String> {
    verify_postgres_hosts_approved(engine, connection_string, approved)?;
    if options.get_socket().is_some() {
        return Err(SOCKET_PATH_REFUSAL.to_string());
    }
    if let Some(addr) = last_postgres_hostaddr(connection_string)? {
        return approved
            .addresses_of(&addr)
            .filter(|addrs| !addrs.is_empty())
            .ok_or_else(|| format!("Database host {addr} could not be reached."));
    }
    let host = options.get_host();
    approved
        .addresses_of(host)
        .filter(|addrs| !addrs.is_empty())
        .ok_or_else(|| format!("Database host {host} could not be reached."))
}

/// Whether a connection string sets any of these parameters, in any case: the driver reads each
/// as it connects.
fn names_any(url: &url::Url, names: &[&str]) -> bool {
    url.query_pairs()
        .any(|(key, _)| names.iter().any(|name| key.eq_ignore_ascii_case(name)))
}

/// The query parameters of a connection string that name where its driver connects: each of them,
/// repeated or not, in any ASCII case, since the driver takes the last.
fn named_hosts(url: &url::Url, names: &[&str]) -> Vec<String> {
    url.query_pairs()
        .filter(|(key, _)| names.iter().any(|name| key.eq_ignore_ascii_case(name)))
        .map(|(_, host)| host.into_owned())
        .collect()
}

/// `getDatabaseConnectionHosts`: every host a connection string can reach, as its driver reads
/// it - query-string overrides, libpq `key=value` parameters, and host lists included.
pub fn database_connection_hosts(
    engine: &str,
    connection_string: &str,
) -> Result<Vec<String>, String> {
    let value = connection_string.trim();
    match engine {
        "postgresql" | "redshift" => {
            let hosts = if value.contains("://") {
                let url = url::Url::parse(value).map_err(|e| e.to_string())?;
                if names_any(&url, POSTGRES_FILE_PARAMETERS) {
                    return Err(POSTGRES_FILE_REFUSAL.to_string());
                }
                // `options[NAME]=VALUE` is the driver's other way to write `options=-c NAME=VALUE`.
                if url.query_pairs().any(|(k, v)| {
                    k.starts_with("options[")
                        || (k.eq_ignore_ascii_case("options") && has_unsafe_postgres_options(&v))
                }) {
                    return Err(POSTGRES_OPTIONS_REFUSAL.to_string());
                }
                // `sqlx`'s `PgConnectOptions::from_url` parses a socket path in the URL authority
                // into `options.socket`, and a subsequent `?host=` query parameter does not clear
                // `options.socket`. Always decode and reject authority socket paths even when
                // `?host=` is present.
                let authority =
                    percent_encoding::percent_decode_str(url.host_str().unwrap_or_default())
                        .decode_utf8_lossy()
                        .into_owned();
                if authority
                    .split(',')
                    .any(|host| host.trim_start().starts_with('/'))
                {
                    return Err(SOCKET_PATH_REFUSAL.to_string());
                }
                // The driver connects to hostaddr, whatever host says, and to the URL's own host
                // only when no host is named after it.
                let mut hosts = named_hosts(&url, &["hostaddr"]);
                let after = named_hosts(&url, &["host"]);
                if after.is_empty() {
                    hosts.push(authority);
                }
                hosts.extend(after);
                hosts
            } else {
                let pairs = parse_libpq_pairs(value)?;
                if pairs.iter().any(|(key, _)| {
                    POSTGRES_FILE_PARAMETERS
                        .iter()
                        .any(|param| key.eq_ignore_ascii_case(param))
                }) {
                    return Err(POSTGRES_FILE_REFUSAL.to_string());
                }
                if pairs
                    .iter()
                    .any(|(key, val)| key == "options" && has_unsafe_postgres_options(val))
                {
                    return Err(POSTGRES_OPTIONS_REFUSAL.to_string());
                }
                let mut hosts: Vec<String> = pairs
                    .iter()
                    .filter(|(key, _)| key == "hostaddr")
                    .map(|(_, val)| val.clone())
                    .collect();
                hosts.extend(
                    pairs
                        .iter()
                        .filter(|(key, _)| key == "host")
                        .map(|(_, val)| val.clone()),
                );
                if hosts.is_empty() {
                    hosts.push(String::new());
                }
                hosts
            };
            let split_hosts: Vec<String> = hosts
                .iter()
                .flat_map(|host| host.split(','))
                .map(str::to_string)
                .collect();
            if split_hosts
                .iter()
                .any(|host| host.trim_start().starts_with('/'))
            {
                return Err(SOCKET_PATH_REFUSAL.to_string());
            }
            Ok(split_hosts)
        }
        "mysql" => {
            let normalized = match value.get(..8) {
                Some(prefix) if prefix.eq_ignore_ascii_case("mariadb:") => {
                    format!("mysql:{}", &value[8..])
                }
                _ => value.to_string(),
            };
            let url = url::Url::parse(&normalized).map_err(|e| e.to_string())?;
            if names_any(&url, MYSQL_FILE_PARAMETERS) {
                return Err(MYSQL_FILE_REFUSAL.to_string());
            }
            // The driver reads a socket's path from the query, as Node's read every parameter.
            if !named_hosts(&url, &["socket", "socketPath"]).is_empty() {
                return Err(SOCKET_PATH_REFUSAL.to_string());
            }
            let mut hosts = named_hosts(&url, &["host"]);
            hosts.push(url.host_str().unwrap_or_default().to_string());
            Ok(hosts)
        }
        "sqlserver" => {
            let target = SqlServerTarget::read(value)?;
            match target.refusal() {
                Some(refusal) => Err(refusal.to_string()),
                None => Ok(vec![target.host]),
            }
        }
        "oracle" => {
            let place = OracleSettings::read(value)?.connect_string;
            if place.names_a_wallet() {
                return Err(ORACLE_WALLET_REFUSAL.to_string());
            }
            Ok(place.addresses().map(|at| at.host.clone()).collect())
        }
        "mongodb" => {
            if let Some(refusal) = mongo_options_refusal(value) {
                return Err(refusal.to_string());
            }
            let Some(uri) = read_mongo_uri(value) else {
                return Err("Not a valid MongoDB connection string.".to_string());
            };
            let hosts: Vec<String> = uri.hosts.into_iter().map(|h| h.host).collect();
            for host in &hosts {
                let decoded = percent_encoding::percent_decode_str(host)
                    .decode_utf8_lossy()
                    .into_owned();
                if decoded.starts_with('/') || decoded.to_ascii_lowercase().ends_with(".sock") {
                    return Err(SOCKET_PATH_REFUSAL.to_string());
                }
            }
            Ok(hosts)
        }
        "dataverse" => {
            let conn = read_dataverse_connection(value).map_err(|e| e.into_message())?;
            Ok(vec![conn.host])
        }
        _ => Ok(Vec::new()),
    }
}

/// `assertDatabaseConnectionAllowed`, with what it approved: every host the connection string
/// can reach held to the guard, and the addresses each may be dialed at; or why one may not.
pub async fn database_connection_approval<'a>(
    guard: &'a dyn DatabaseHostGuard,
    engine: &str,
    connection_string: &str,
) -> Result<ApprovedHosts<'a>, String> {
    let mut hosts = database_connection_hosts(engine, connection_string)?;
    // An SRV name says where it points only when asked.
    if engine == "mongodb" && read_mongo_uri(connection_string).is_some_and(|u| u.is_srv) {
        let resolver = Resolver::builder_tokio()
            .map_err(|e| format!("Could not initialize DNS resolver for MongoDB SRV lookup: {e}"))?
            .build()
            .map_err(|e| format!("Could not build DNS resolver for MongoDB SRV lookup: {e}"))?;
        let seed_hosts = hosts.clone();
        for host in seed_hosts {
            let srv_name = format!("_mongodb._tcp.{host}.");
            let lookup = resolver
                .srv_lookup(&srv_name)
                .await
                .map_err(|e| format!("Could not resolve MongoDB SRV records for {host}: {e}"))?;
            for record in lookup.answers() {
                if let hickory_resolver::proto::rr::RData::SRV(srv) = &record.data {
                    let target = srv.target.to_utf8();
                    let target = target.trim_end_matches('.').to_string();
                    if !target.is_empty() {
                        hosts.push(target);
                    }
                }
            }
        }
    }
    let mut approved = ApprovedHosts {
        guard: Some(guard),
        ..ApprovedHosts::default()
    };
    for host in hosts {
        let addresses = guard.approved_addresses(&host).await?;
        if addresses.is_empty() {
            return Err(format!("Database host {host} could not be reached."));
        }
        approved.approve(&host, addresses);
    }
    Ok(approved)
}

/// `assertDatabaseConnectionAllowed`.
#[cfg(any(test, feature = "testkit"))]
pub async fn database_connection_refusal(
    guard: &dyn DatabaseHostGuard,
    engine: &str,
    connection_string: &str,
) -> Option<String> {
    database_connection_approval(guard, engine, connection_string)
        .await
        .err()
}

/// What a store's collection needs.
#[derive(Clone)]
pub struct CollectionContext<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Where a store's collection keeps which of its tables it asked last.
    pub cache: &'a dyn CacheBackend,
    /// Where metric rows go.
    pub writer: &'a dyn MetricRowsWriter,
    /// How many more tables a project may watch.
    pub watched_tables: &'a dyn WatchedTableRoom,
    /// Where the server may open a database connection.
    pub guard: &'a dyn DatabaseHostGuard,
    /// The key connection strings are kept encrypted with, and the one before it.
    pub encryption_secret: &'a str,
    /// The previous encryption key, while a rotation is under way.
    pub previous_encryption_secret: Option<&'a str>,
    /// Outbound HTTP transport for HTTP engines (`GuardedTransport` in prod, `FakeApi` in tests).
    /// When `None`, defaults to [`default_collector_transport`].
    pub transport: Option<Arc<dyn ConnectorTransport>>,
    /// What signs in to the customers' clouds, whose buckets are read.
    pub clouds: Option<&'a Clouds>,
}

impl std::fmt::Debug for CollectionContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CollectionContext")
            .field("has_transport", &self.transport.is_some())
            .field("has_clouds", &self.clouds.is_some())
            .finish_non_exhaustive()
    }
}

async fn load_cloud_connection_settings(
    ctx: &CollectionContext<'_>,
    project_id: Uuid,
    cloud_connection_id: Uuid,
) -> Result<Option<ConnectionSettings>, String> {
    let Some(row) = sqlx::query(
        r#"SELECT "_id", "provider", "isEnabled", "config", "secrets"
           FROM "CloudConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cloud_connection_id)
    .bind(project_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let is_enabled: Option<bool> = row.try_get("isEnabled").map_err(|e| e.to_string())?;
    if is_enabled == Some(false) {
        return Ok(None);
    }
    let provider: String = row
        .try_get::<Option<String>, _>("provider")
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let config: Option<Value> = row.try_get("config").map_err(|e| e.to_string())?;
    let secrets: String = row
        .try_get::<Option<String>, _>("secrets")
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let settings = ConnectionSettings::from_row(
        project_id,
        cloud_connection_id,
        &provider,
        config.as_ref(),
        &secrets,
        ctx.encryption_secret,
        ctx.previous_encryption_secret,
    )
    .map_err(|e| e.message)?;
    Ok(Some(settings))
}

struct WatchedPathStore<'a> {
    project_id: Uuid,
    store_id: Uuid,
    store_name: &'a str,
    name_in_cloud: &'a str,
    kind: &'a str,
    cloud_connection_id: Option<Uuid>,
    cloud_account_number: Option<&'a str>,
    region: Option<&'a str>,
    watched_paths_raw: Option<&'a str>,
}

/// Says on the store why nothing of it was read.
async fn not_collected(
    ctx: &CollectionContext<'_>,
    store_id: Uuid,
    why: &str,
) -> Result<Option<TableHealthIngestResult>, String> {
    let recorded = record_failure(ctx.pool, store_id, why).await;
    recorded.map(|()| None).map_err(|e| e.to_string())
}

async fn collect_watched_paths(
    ctx: &CollectionContext<'_>,
    store: WatchedPathStore<'_>,
) -> Result<Option<TableHealthIngestResult>, String> {
    let paths = read_watched_paths(store.watched_paths_raw);
    if paths.is_empty() {
        return Ok(None);
    }
    let settings = match store.cloud_connection_id {
        Some(conn_id) => load_cloud_connection_settings(ctx, store.project_id, conn_id).await?,
        None => None,
    };
    let Some(settings) = settings else {
        let why = "This bucket's cloud connection is off or gone.";
        return not_collected(ctx, store.store_id, why).await;
    };
    let Some(clouds) = ctx.clouds else {
        return not_collected(ctx, store.store_id, NO_CLOUDS_ON_THIS_SERVER).await;
    };
    let cloud_store = CloudStore {
        clouds,
        settings: &settings,
        kind: store.kind,
        name: store.name_in_cloud,
        region: store.region.unwrap_or_default(),
        account_number: store.cloud_account_number.unwrap_or_default(),
    };
    let open = |container: &str| cloud_store.open(container);
    let (kind, name) = (Some(store.kind), store.name_in_cloud);
    let collected = collect_storage_paths(kind, name, &paths, open, Utc::now()).await;
    let mut snapshot = match collected {
        Ok(snapshot) => snapshot,
        Err(refusal) => return not_collected(ctx, store.store_id, &refusal).await,
    };
    let ingest_store = IngestStore {
        id: store.store_id,
        project_id: store.project_id,
        name: store.store_name.to_string(),
        kind: store.kind.to_string(),
    };
    let ingest = IngestContext {
        pool: ctx.pool,
        service: ctx.service,
        writer: ctx.writer,
        watched_tables: ctx.watched_tables,
    };
    let result = record_snapshot(&ingest, &ingest_store, &mut snapshot).await?;
    Ok(Some(result))
}

async fn read_cloud_big_query_connection(
    ctx: &CollectionContext<'_>,
    project_id: Uuid,
    cloud_connection_id: Option<Uuid>,
    cloud_account_number: Option<&str>,
    dataset: &str,
    region: Option<&str>,
) -> Result<Option<String>, String> {
    let (Some(conn_id), Some(gcp_project)) = (
        cloud_connection_id,
        cloud_account_number
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) else {
        return Ok(None);
    };
    if dataset.trim().is_empty() {
        return Ok(None);
    }
    let Some(settings) = load_cloud_connection_settings(ctx, project_id, conn_id).await? else {
        return Ok(None);
    };
    let sa_json = {
        let primary = settings.secret_text("serviceAccountJson");
        if primary.is_empty() {
            settings.secret_text("serviceAccountKey")
        } else {
            primary
        }
    };
    if sa_json.is_empty() {
        return Ok(None);
    }
    Ok(Some(build_bigquery_connection_string(
        &BigQueryConnection {
            project_id: gcp_project.to_string(),
            dataset: dataset.to_string(),
            location: region
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            service_account_json: sa_json,
        },
    )))
}

fn read_stored_connection_string(
    stored: Option<&str>,
    secret: &str,
    previous: Option<&str>,
) -> Result<Option<String>, ou_crypto::CryptoError> {
    let Some(raw) = stored.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let plain = try_read_stored_value(raw, secret, previous)?;
    Ok((!plain.trim().is_empty()).then_some(plain))
}

/// `DataObservabilityRunner.collectStore`: one store collected, its due checks run in the same
/// session, and what it found recorded; none when the store is not this server's to collect.
pub async fn collect_store(
    ctx: &CollectionContext<'_>,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<Option<TableHealthIngestResult>, String> {
    let Some(row) = sqlx::query(
        r#"SELECT "_id", "name", "kind", "connectionString", "scanExclusions", "scanProbeId",
                  "tableHealthDatabaseServerId", "isTableHealthEnabled", "isArchived",
                  "cloudConnectionId", "cloudAccountNumber", "providerResourceId", "region",
                  "tableHealthCollectedAt", "tableHealthSkippedTables",
                  "watchedPaths", "watchedTables"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let read = |e: sqlx::Error| e.to_string();
    let is_archived: Option<bool> = row.try_get("isArchived").map_err(read)?;
    let is_enabled: Option<bool> = row.try_get("isTableHealthEnabled").map_err(read)?;
    if is_archived == Some(true) || is_enabled == Some(false) {
        return Ok(None);
    }
    // A probe's store is collected by its probe, and a Database Agent's by its agent.
    let probe: Option<Uuid> = row.try_get("scanProbeId").map_err(read)?;
    let agent: Option<Uuid> = row.try_get("tableHealthDatabaseServerId").map_err(read)?;
    if probe.is_some() || agent.is_some() {
        return Ok(None);
    }
    let kind: String = row.try_get("kind").map_err(read)?;
    let name: String = row
        .try_get::<Option<String>, _>("name")
        .map_err(read)?
        .unwrap_or_default();
    let cloud_connection_id: Option<Uuid> = row.try_get("cloudConnectionId").map_err(read)?;
    let cloud_account_number: Option<String> = row.try_get("cloudAccountNumber").map_err(read)?;
    let region: Option<String> = row.try_get("region").map_err(read)?;
    let cloud_id: Option<String> = row.try_get("providerResourceId").map_err(read)?;
    // By its id: people may call the store something else.
    let asked_for = name_in_cloud(&kind, cloud_id.as_deref().unwrap_or_default());
    let asked_for = asked_for.unwrap_or(&name);

    if is_object_store_kind(Some(&kind)) {
        let watched_paths: Option<String> = row.try_get("watchedPaths").map_err(read)?;
        return collect_watched_paths(
            ctx,
            WatchedPathStore {
                project_id,
                store_id: data_store_id,
                store_name: &name,
                name_in_cloud: asked_for,
                kind: &kind,
                cloud_connection_id,
                cloud_account_number: cloud_account_number.as_deref(),
                region: region.as_deref(),
                watched_paths_raw: watched_paths.as_deref(),
            },
        )
        .await;
    }

    let Some(engine) = collector_engine_of_kind(Some(&kind)) else {
        return Ok(None);
    };
    let stored: Option<String> = row.try_get("connectionString").map_err(read)?;
    let decrypted = match read_stored_connection_string(
        stored.as_deref(),
        ctx.encryption_secret,
        ctx.previous_encryption_secret,
    ) {
        Ok(plain) => plain,
        Err(error) => {
            return not_collected(
                ctx,
                data_store_id,
                &format!("The store's connection string could not be read: {error}"),
            )
            .await;
        }
    };
    let connection_string = match decrypted {
        Some(conn) => Some(conn),
        None if engine == "bigquery" => {
            read_cloud_big_query_connection(
                ctx,
                project_id,
                cloud_connection_id,
                cloud_account_number.as_deref(),
                asked_for,
                region.as_deref(),
            )
            .await?
        }
        None => None,
    };
    let Some(connection_string) = connection_string else {
        let error = if engine == "bigquery" {
            "This dataset's Google Cloud connection is off, gone, or holds no service account key. Turn it on, or save a connection on the store."
        } else {
            NO_CONNECTION_STRING
        };
        return not_collected(ctx, data_store_id, error).await;
    };

    // The store's checks that are due run in the same session.
    let now = Utc::now();
    let plan = plan_due_checks(ctx.pool, ctx.service, ctx.cache, data_store_id, engine, now)
        .await
        .map_err(read)?;
    let exclusions: Vec<String> = row
        .try_get::<Option<Value>, _>("scanExclusions")
        .map_err(read)?
        .and_then(|value| {
            value.as_array().map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
        })
        .unwrap_or_default();
    let last_collected_at: Option<DateTime<Utc>> =
        row.try_get("tableHealthCollectedAt").map_err(read)?;
    let raw_skipped: Option<Value> = row.try_get("tableHealthSkippedTables").map_err(read)?;
    let raw_watched: Option<Value> = row.try_get("watchedTables").map_err(read)?;
    let options = TableHealthCollectOptions {
        exclusions,
        checks: plan.planned.clone(),
        freshness_reads: plan.freshness_reads.clone(),
        freshness_max_bytes_scanned: plan.freshness_max_bytes_scanned,
        wait_when_busy: plan.wait_when_busy,
        query_history_lookback_in_seconds: query_history_lookback_in_seconds(
            last_collected_at,
            now,
        ),
        skipped_tables: read_skipped_tables(raw_skipped.as_ref(), now),
        watched_tables: read_watched_dataverse_tables(raw_watched.as_ref()),
        ..TableHealthCollectOptions::new()
    };
    let transport = ctx
        .transport
        .clone()
        .unwrap_or_else(default_collector_transport);
    // The session dials the addresses the guard approved, never the host names again.
    let collected = match database_connection_approval(ctx.guard, engine, &connection_string).await
    {
        Err(refusal) => Err(refusal),
        Ok(approved) => {
            collect_table_health_with_transport(
                engine,
                &connection_string,
                &approved,
                &options,
                transport,
            )
            .outside()
            .await
        }
    };
    let mut snapshot = match collected {
        Ok(snapshot) => snapshot,
        Err(error) => {
            record_failure(ctx.pool, data_store_id, &error)
                .await
                .map_err(read)?;
            return Ok(None);
        }
    };
    let store = IngestStore {
        id: data_store_id,
        project_id,
        name,
        kind,
    };
    let ingest = IngestContext {
        pool: ctx.pool,
        service: ctx.service,
        writer: ctx.writer,
        watched_tables: ctx.watched_tables,
    };
    let result = record_snapshot(&ingest, &store, &mut snapshot).await?;
    let mut results = plan.refused;
    results.extend(snapshot.check_results.take().unwrap_or_default());
    record_check_results(
        ctx.pool,
        ctx.writer,
        &store,
        &results,
        snapshot.collected_at,
    )
    .await?;
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn every_host_a_connection_string_reaches_is_read_as_its_driver_reads_it() {
        assert_eq!(
            database_connection_hosts("postgresql", "postgres://u:p@db.example.com:5432/shop"),
            Ok(vec!["db.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts(
                "postgresql",
                "postgres://u:p@good.example.com/db?host=evil.internal"
            ),
            Ok(vec!["evil.internal".to_string()])
        );
        assert_eq!(
            database_connection_hosts("postgresql", "host=a.example.com,b.example.com dbname=x"),
            Ok(vec![
                "a.example.com".to_string(),
                "b.example.com".to_string()
            ])
        );
        assert_eq!(
            database_connection_hosts("postgresql", "postgres:///db?host=/var/run/postgresql"),
            Err(SOCKET_PATH_REFUSAL.to_string())
        );
        assert_eq!(
            database_connection_hosts("mysql", "mariadb://u:p@maria.example.com:3306/app"),
            Ok(vec!["maria.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts("mysql", "mysql://u:p@x/app?socketPath=/tmp/mysql.sock"),
            Err(SOCKET_PATH_REFUSAL.to_string())
        );
        // Every parameter the driver reads a host from, and every time it is named.
        assert_eq!(
            database_connection_hosts(
                "postgresql",
                "postgres://u:p@good.example.com/db?hostaddr=10.1.2.3"
            ),
            Ok(vec!["10.1.2.3".to_string(), "good.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts(
                "postgresql",
                "postgres://u:p@x/db?host=good.example.com&host=evil.internal"
            ),
            Ok(vec![
                "good.example.com".to_string(),
                "evil.internal".to_string()
            ])
        );
        assert_eq!(
            database_connection_hosts("mysql", "mysql://u:p@x/app?socket=/tmp/mysql.sock"),
            Err(SOCKET_PATH_REFUSAL.to_string())
        );
        assert_eq!(
            database_connection_hosts("mysql", "mysql://u:p@x.example.com/app?host=y.example.com"),
            Ok(vec![
                "y.example.com".to_string(),
                "x.example.com".to_string()
            ])
        );
    }

    #[test]
    fn certificate_files_a_connection_string_names_are_refused_before_the_driver_connects() {
        for connection_string in [
            "postgres://u:p@db.example.com/shop?sslmode=verify-full&sslrootcert=/no/such/root.crt",
            "postgres://u:p@db.example.com/shop?ssl-root-cert=/no/such/root.crt",
            "postgres://u:p@db.example.com/shop?ssl-ca=/no/such/root.crt",
            "postgres://u:p@db.example.com/shop?sslcert=/no/such/client.crt&sslkey=/no/such/client.key",
            "postgres://u:p@db.example.com/shop?ssl%72ootcert=/no/such/root.crt",
            "postgres://u:p@db.example.com/shop?SSLKEY=/no/such/client.key",
            "  postgres://u:p@db.example.com/shop?ssl-key=/no/such/client.key  ",
        ] {
            for engine in ["postgresql", "redshift"] {
                assert_eq!(
                    database_connection_hosts(engine, connection_string),
                    Err(POSTGRES_FILE_REFUSAL.to_string()),
                    "{connection_string}"
                );
            }
        }
        for connection_string in [
            "mysql://u:p@db.example.com/app?ssl-ca=/no/such/ca.pem",
            "mysql://u:p@db.example.com/app?sslca=/no/such/ca.pem",
            "mariadb://u:p@db.example.com/app?ssl-cert=/no/such/client.pem&ssl-key=/no/such/client.key",
            "mysql://u:p@db.example.com/app?SSLKEY=/no/such/client.key",
        ] {
            assert_eq!(
                database_connection_hosts("mysql", connection_string),
                Err(MYSQL_FILE_REFUSAL.to_string()),
                "{connection_string}"
            );
        }
        assert_eq!(
            database_connection_hosts(
                "postgresql",
                "postgres://u:p@db.example.com/shop?sslmode=verify-full"
            ),
            Ok(vec!["db.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts(
                "mysql",
                "mysql://u:p@db.example.com/app?ssl-mode=VERIFY_IDENTITY"
            ),
            Ok(vec!["db.example.com".to_string()])
        );
    }

    #[tokio::test]
    async fn a_certificate_file_is_refused_before_any_host_is_looked_up() {
        let guard = EgressDatabaseHostGuard {
            block_private_addresses: true,
        };
        assert_eq!(
            database_connection_refusal(
                &guard,
                "postgresql",
                "postgres://u:p@db.example.com/shop?sslrootcert=/no/such/root.crt"
            )
            .await,
            Some(POSTGRES_FILE_REFUSAL.to_string())
        );
        assert_eq!(
            database_connection_refusal(
                &guard,
                "mysql",
                "mysql://u:p@db.example.com/app?ssl-ca=/no/such/ca.pem"
            )
            .await,
            Some(MYSQL_FILE_REFUSAL.to_string())
        );
    }

    #[tokio::test]
    async fn loopback_and_metadata_addresses_are_never_reached() {
        let guard = EgressDatabaseHostGuard {
            block_private_addresses: false,
        };
        assert_eq!(
            database_connection_refusal(&guard, "postgresql", "postgres://u:p@127.0.0.1:5432/db")
                .await,
            Some("Database host 127.0.0.1 is not allowed: loopback address.".to_string())
        );
        assert_eq!(
            database_connection_refusal(&guard, "mysql", "mysql://u:p@169.254.169.254/db").await,
            Some("Database host 169.254.169.254 is not allowed: link-local address (cloud metadata range).".to_string())
        );
        assert_eq!(
            database_connection_refusal(&guard, "postgresql", "postgres://u:p@10.0.0.5/db").await,
            None
        );
        let saas = EgressDatabaseHostGuard {
            block_private_addresses: true,
        };
        assert_eq!(
            database_connection_refusal(&saas, "postgresql", "postgres://u:p@10.0.0.5/db").await,
            Some("Database host 10.0.0.5 is not allowed: private network address.".to_string())
        );
        assert_eq!(
            database_connection_refusal(&saas, "postgresql", "postgres:///db").await,
            Some("Database host is required.".to_string())
        );
    }

    #[tokio::test]
    async fn a_name_every_outbound_caller_refuses_is_refused_before_dns() {
        // Refused for what it names, not for what DNS did not answer.
        let guard = EgressDatabaseHostGuard {
            block_private_addresses: false,
        };
        let refusal = guard
            .approved_addresses("metadata.google.internal")
            .await
            .err()
            .unwrap_or_default();
        assert!(
            refusal.starts_with("Database host metadata.google.internal is not allowed:"),
            "{refusal}"
        );
        // A cluster's own names, where private networks are kept off.
        let saas = EgressDatabaseHostGuard {
            block_private_addresses: true,
        };
        for name in [
            "kubernetes.default.svc",
            "orders-db.prod.svc.cluster.local",
            "redis",
        ] {
            assert_eq!(
                saas.approved_addresses(name).await,
                Err(format!("Database host {name} could not be reached.")),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn the_addresses_approved_are_the_ones_checked() {
        let guard = EgressDatabaseHostGuard {
            block_private_addresses: false,
        };
        let approved =
            database_connection_approval(&guard, "postgresql", "postgres://u:p@10.0.0.5:5432/db")
                .await;
        let ten: IpAddr = [10, 0, 0, 5].into();
        assert_eq!(
            approved
                .as_ref()
                .ok()
                .and_then(|hosts| hosts.addresses_of("10.0.0.5")),
            Some(&[ten][..])
        );
        // Every host a connection string reaches, as the driver names it.
        let approved = database_connection_approval(
            &guard,
            "postgresql",
            "postgres://u:p@10.0.0.5/db?host=10.0.0.6",
        )
        .await;
        let six: IpAddr = [10, 0, 0, 6].into();
        assert_eq!(
            approved
                .as_ref()
                .ok()
                .and_then(|hosts| hosts.addresses_of("10.0.0.6")),
            Some(&[six][..])
        );
        let mut hosts = ApprovedHosts::default();
        hosts.approve("[::1]", vec![IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])]);
        assert!(hosts.addresses_of("::1").is_some());
        assert!(hosts.addresses_of("DB.example.com").is_none());
    }

    #[test]
    fn postgres_keyword_value_file_params_hostaddr_and_socket_bypasses_are_refused() {
        // File-reading parameters in libpq keyword=value form (any case, spacing, or quoting).
        for conn in [
            "host=db.example.com sslrootcert=/etc/passwd sslmode=verify-ca",
            "host=db.example.com sslkey=/proc/self/environ",
            "host=db.example.com SSLROOTCERT='/etc/passwd'",
            "host=db.example.com sslcert=/tmp/client.crt",
            "host=db.example.com sslcrl=/tmp/crl.pem",
            "host=db.example.com sslcrldir=/tmp",
            "host=db.example.com sslpassword=secret",
            "host=db.example.com passfile=/etc/shadow",
            "host=db.example.com pgpassfile=/etc/shadow",
            "host=db.example.com service=prod",
            "host=db.example.com servicefile=/etc/pg_service.conf",
            "host=db.example.com ssl-root-cert=/etc/passwd",
            // Repeated key where a later benign/empty occurrence tries to hide an earlier one.
            "host=db.example.com sslrootcert=/etc/passwd sslrootcert=''",
            "postgres://u:p@db.example.com/db?sslcrl=/etc/passwd",
            "postgres://u:p@db.example.com/db?service=prod",
            "postgres://u:p@db.example.com/db?pgpassfile=/etc/passwd",
        ] {
            for engine in ["postgresql", "redshift"] {
                assert_eq!(
                    database_connection_hosts(engine, conn),
                    Err(POSTGRES_FILE_REFUSAL.to_string()),
                    "{engine}: {conn}"
                );
            }
        }

        // Unsafe PostgreSQL options GUC overrides are refused, while benign router tags pass.
        for bad_opt in [
            "host=db.example.com options='-c default_transaction_read_only=off'",
            "host=db.example.com options='--default_transaction_read_only=off'",
            "postgres://u:p@db.example.com/db?options=-c%20local_preload_libraries%3D/tmp/x.so",
        ] {
            assert_eq!(
                database_connection_hosts("postgresql", bad_opt),
                Err(POSTGRES_OPTIONS_REFUSAL.to_string()),
                "{bad_opt}"
            );
        }
        assert_eq!(
            database_connection_hosts(
                "postgresql",
                "postgres://u:p@ep-cool.us-east-2.aws.neon.tech/db?options=endpoint%3Dep-cool"
            ),
            Ok(vec!["ep-cool.us-east-2.aws.neon.tech".to_string()])
        );

        // Every host= and hostaddr= (including uppercase, spaces around `=`, quotes, repeated keys).
        assert_eq!(
            database_connection_hosts("postgresql", "host=db.example.com hostaddr=169.254.169.254"),
            Ok(vec![
                "169.254.169.254".to_string(),
                "db.example.com".to_string(),
            ])
        );
        assert_eq!(
            database_connection_hosts("postgresql", "host=db.example.com host=127.0.0.1"),
            Ok(vec!["db.example.com".to_string(), "127.0.0.1".to_string()])
        );
        assert_eq!(
            database_connection_hosts("postgresql", "HOST=127.0.0.1"),
            Ok(vec!["127.0.0.1".to_string()])
        );
        assert_eq!(
            database_connection_hosts(
                "postgresql",
                "host = '127.0.0.1' HOSTADDR = '169.254.169.254'"
            ),
            Ok(vec!["169.254.169.254".to_string(), "127.0.0.1".to_string()])
        );
        assert_eq!(
            database_connection_hosts(
                "postgresql",
                "postgres://u:p@db.example.com/db?HOSTADDR=169.254.169.254"
            ),
            Ok(vec![
                "169.254.169.254".to_string(),
                "db.example.com".to_string(),
            ])
        );

        // Unix socket paths (quoted, escaped, in a comma list, or percent-encoded in the URL
        // authority even when `?host=` overrides the TCP host) are refused.
        for (engine, sock) in [
            ("postgresql", "host='/var/run/postgresql' dbname=app"),
            ("postgresql", "host=/var/run/postgresql dbname=app"),
            (
                "postgresql",
                "host=db.example.com,/var/run/postgresql dbname=app",
            ),
            ("postgresql", "host = '\\/var/run/postgresql' dbname=app"),
            (
                "postgresql",
                "postgres://u:p@%2fvar%2frun%2fpostgresql/postgres?host=public.example.com",
            ),
            (
                "postgresql",
                "postgres://u:p@%2Fvar%2Frun%2Fpostgresql/postgres?host=public.example.com&hostaddr=93.184.216.34",
            ),
            (
                "postgresql",
                "postgres://u:p@%20%2fvar%2frun%2fpostgresql/postgres?host=public.example.com",
            ),
            (
                "redshift",
                "redshift://u:p@%2fvar%2frun%2fpostgresql/dev?host=public.example.com",
            ),
            ("mongodb", "mongodb://%2Ftmp%2Fmongodb-27017.sock/app"),
        ] {
            assert_eq!(
                database_connection_hosts(engine, sock),
                Err(SOCKET_PATH_REFUSAL.to_string()),
                "{engine}: {sock}"
            );
        }

        // Defense-in-depth: `resolve_postgres_approved_addresses` also refuses any
        // `PgConnectOptions` carrying an explicit Unix socket even if the host was approved.
        let mut approved = ApprovedHosts::default();
        approved.approve(
            "public.example.com",
            vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                93, 184, 216, 34,
            ))],
        );
        let socket_opts = sqlx::postgres::PgConnectOptions::new_without_pgpass()
            .host("public.example.com")
            .socket("/var/run/postgresql");
        assert_eq!(
            resolve_postgres_approved_addresses(
                "postgresql",
                "postgres://u:p@public.example.com/postgres",
                &socket_opts,
                &approved,
            ),
            Err(SOCKET_PATH_REFUSAL.to_string())
        );

        // Unterminated quote in libpq conninfo fails closed.
        assert!(database_connection_hosts("postgresql", "host='127.0.0.1").is_err());
    }

    #[tokio::test]
    async fn postgres_keyword_value_ssrf_is_refused_by_egress_guard() {
        let guard = EgressDatabaseHostGuard {
            block_private_addresses: true,
        };
        for payload in [
            "host=db.example.com sslrootcert=/etc/passwd",
            "host=db.example.com hostaddr=169.254.169.254",
            "host=db.example.com host=127.0.0.1",
            "HOST=127.0.0.1",
            "host='/var/run/postgresql'",
            "postgres://u:p@%2fvar%2frun%2fpostgresql/postgres?host=public.example.com",
            "dbname=only_db_no_host",
        ] {
            assert!(
                database_connection_refusal(&guard, "postgresql", payload)
                    .await
                    .is_some(),
                "must refuse: {payload}"
            );
        }

        // EgressDatabaseHostGuard edge cases (empty, private allowed vs blocked, localhost, unresolvable).
        assert!(guard.approved_addresses("").await.is_err());
        assert!(guard.refusal("127.0.0.1").await.is_some());
        assert!(guard.approved_addresses("localhost").await.is_err());
        assert!(guard
            .approved_addresses("nonexistent.invalid.oneuptime.test")
            .await
            .is_err());
        let open_guard = EgressDatabaseHostGuard {
            block_private_addresses: false,
        };
        assert_eq!(
            open_guard.approved_addresses("10.0.0.1").await.ok(),
            Some(vec![IpAddr::from([10, 0, 0, 1])])
        );
        assert!(open_guard.approved_addresses("127.0.0.1").await.is_err());
        assert!(open_guard.approved_addresses("localhost").await.is_err());
        assert!(open_guard
            .approved_addresses("nonexistent.invalid.oneuptime.test")
            .await
            .is_err());

        // database_connection_hosts across every remaining engine.
        assert_eq!(
            database_connection_hosts("mysql", "mariadb://u:p@m.example.com:3306/app").ok(),
            Some(vec!["m.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts("sqlserver", "Server=sql.example.com,1433;Database=app").ok(),
            Some(vec!["sql.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts("oracle", "oracle://u:p@ora.example.com:1521/ORCL").ok(),
            Some(vec!["ora.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts("mongodb", "mongodb://u:p@m1.example.com:27017/app").ok(),
            Some(vec!["m1.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts("redshift", "redshift://u:p@rs.example.com:5439/dev").ok(),
            Some(vec!["rs.example.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts("clickhouse", "http://default:@ch.example.com:8123/default")
                .ok(),
            Some(Vec::new())
        );
        assert_eq!(
            database_connection_hosts("snowflake", "{}").ok(),
            Some(Vec::new())
        );
        assert_eq!(
            database_connection_hosts("databricks", "{}").ok(),
            Some(Vec::new())
        );
        assert_eq!(
            database_connection_hosts("dataverse", r#"{"environmentUrl":"https://org.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s"}"#).ok(),
            Some(vec!["org.crm.dynamics.com".to_string()])
        );
        assert_eq!(
            database_connection_hosts(
                "mongodb",
                "mongodb://u:p@m1.example.com:27017/app?tlsCAFile=/etc/passwd"
            ),
            Err(MONGO_FILE_REFUSAL.to_string())
        );
        assert!(database_connection_hosts("mongodb", "not-mongo").is_err());
        assert_eq!(
            database_connection_hosts("bigquery", "{}").ok(),
            Some(Vec::new())
        );
        assert_eq!(
            database_connection_hosts("athena", "{}").ok(),
            Some(Vec::new())
        );

        // parse_libpq_pairs malformed escape / missing '=' / empty key edge cases.
        assert!(parse_libpq_pairs("").is_ok());
        assert!(parse_libpq_pairs("=val").is_err());
        assert!(parse_libpq_pairs("host").is_err());
        assert!(parse_libpq_pairs("host='abc\\").is_err());
        assert!(parse_libpq_pairs("host=abc\\").is_err());
        assert!(parse_libpq_pairs("host='unterminated").is_err());
        assert_eq!(
            parse_libpq_pairs("host=a\\ b").ok(),
            Some(vec![("host".to_string(), "a b".to_string())])
        );

        // last_postgres_hostaddr & resolve_postgres_approved_addresses.
        assert_eq!(
            last_postgres_hostaddr("postgres://u:p@h/d?hostaddr=198.51.100.1,198.51.100.2").ok(),
            Some(Some("198.51.100.2".to_string()))
        );
        assert_eq!(
            last_postgres_hostaddr("host=h hostaddr=198.51.100.1,198.51.100.3").ok(),
            Some(Some("198.51.100.3".to_string()))
        );
        let mut ap = ApprovedHosts::default();
        ap.approve("h", vec![IpAddr::from([198, 51, 100, 1])]);
        ap.approve("198.51.100.3", vec![IpAddr::from([198, 51, 100, 3])]);
        if let Ok(opts) = sqlx::postgres::PgConnectOptions::from_str("host=h hostaddr=198.51.100.3")
        {
            assert_eq!(
                resolve_postgres_approved_addresses(
                    "postgresql",
                    "host=h hostaddr=198.51.100.3",
                    &opts,
                    &ap
                )
                .ok(),
                Some([IpAddr::from([198, 51, 100, 3])].as_slice())
            );
        }
        if let Ok(opts) = sqlx::postgres::PgConnectOptions::from_str("host=unapproved") {
            assert!(
                resolve_postgres_approved_addresses("postgresql", "host=h", &opts, &ap).is_err()
            );
        }

        // database_connection_approval on mongodb+srv exercises SRV resolver error path cleanly.
        assert!(database_connection_approval(
            &open_guard,
            "mongodb",
            "mongodb+srv://u:p@nonexistent.invalid/app"
        )
        .await
        .is_err());
    }

    #[test]
    fn stored_connection_string_reads_plaintext_rotated_and_refuses_unreadable_ciphertext() {
        let plain = "postgres://reader:pw@db.example.com:5432/app";
        assert_eq!(read_stored_connection_string(None, "cur", None), Ok(None));
        assert_eq!(
            read_stored_connection_string(Some("   "), "cur", None),
            Ok(None)
        );
        assert_eq!(
            read_stored_connection_string(Some(plain), "cur", None),
            Ok(Some(plain.to_string()))
        );
        let rotated = ou_crypto::encrypt_with_salt(plain, "prev", b"coll-s01");
        assert_eq!(
            read_stored_connection_string(Some(&rotated), "cur", Some("prev")),
            Ok(Some(plain.to_string()))
        );
        let wrapped = serde_json::json!({"_type": "HashedString", "value": rotated}).to_string();
        assert_eq!(
            read_stored_connection_string(Some(&wrapped), "cur", Some("prev")),
            Ok(Some(plain.to_string()))
        );
        // Unreadable ciphertext must error instead of being passed through to the DB driver.
        assert!(read_stored_connection_string(Some(&rotated), "wrong", None).is_err());
        let corrupt = format!("{}not-valid", ou_crypto::ENCRYPTED_VALUE_PREFIX);
        assert!(read_stored_connection_string(Some(&corrupt), "cur", None).is_err());
    }
}

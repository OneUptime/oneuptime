//! `DatabaseServer:CleanupStaleResources` (`CleanupStaleResources.ts`, with
//! `DatabaseServerService.markDisconnectedDatabaseServers`, `deleteClientSocketDatabaseServers`
//! and `autoArchiveStaleDatabaseServers`): three steps, each run whatever the others came to,
//! and a step that fails ends the run as failed once every step ran.
//!
//! 1. A database whose collector went quiet is `disconnected`: silent for
//!    `DATABASE_SERVER_COLLECTOR_STALE_MINUTES` (15, at least 10) plus the 7 its heartbeat may
//!    trail the data by, in time OneUptime was receiving. Keyed on `collectorLastSeenAt`: an
//!    application still querying the database must not hide a dead collector.
//! 2. A database application traces made for the client end of a connection - whose every
//!    endpoint is a client's socket, and which nobody renamed, described, archived, restored
//!    or looked after - is deleted, before the archive step would keep its endpoints.
//! 3. A discovered database nobody has seen, or looked after, for
//!    `DATABASE_SERVER_AUTO_ARCHIVE_DAYS` (7, at least 1) is archived, and its feed says so.
//!    Never one a person added, labelled, owned, linked to an incident, alert or scheduled
//!    maintenance, gave an endpoint or a retention, or restored lately; nor one whose
//!    Kubernetes cluster, Docker or Podman host went quiet itself.

use crate::database_discovery::{database_link, CLIENT_SPANS, DATABASE_SERVER_FEED};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_databases::endpoint::EPHEMERAL_PORT_RANGE_START;
use ou_databases::evidence::{is_client_socket_row, ClientSocketRow};
use ou_db_pg::{find_table, InteractionProps};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem, YELLOW_500};
use ou_runtime::job_failures::one_failed;
use ou_workers::cron::HandlerError;
use ou_workers::receiving_coverage::ReceivingCoverage;
use ou_workers::ExecutorDeps;
use sqlx::types::Uuid;
use sqlx::Row;

/// `DEFAULT_COLLECTOR_STALE_MINUTES`.
const DEFAULT_COLLECTOR_STALE_MINUTES: i64 = 15;
/// `MIN_COLLECTOR_STALE_MINUTES`.
const MIN_COLLECTOR_STALE_MINUTES: i64 = 10;
/// `COLLECTOR_HEARTBEAT_LAG_MINUTES`: how far a collector's heartbeat may trail its data.
const COLLECTOR_HEARTBEAT_LAG_MINUTES: i64 = 7;
/// `DEFAULT_AUTO_ARCHIVE_DAYS`.
const DEFAULT_AUTO_ARCHIVE_DAYS: i64 = 7;
/// `MIN_AUTO_ARCHIVE_DAYS`.
const MIN_AUTO_ARCHIVE_DAYS: i64 = 1;
/// `AUTO_ARCHIVE_BATCH_SIZE`: the rows one run archives at most.
const AUTO_ARCHIVE_BATCH_SIZE: i64 = 500;
/// `MANUAL_RESTORE_GRACE_DAYS`: how long a person's restore holds when nothing sees the row.
const MANUAL_RESTORE_GRACE_DAYS: i64 = 30;
/// `CLIENT_SOCKET_SWEEP_PAGE_SIZE`.
const CLIENT_SOCKET_SWEEP_PAGE_SIZE: i64 = 500;
/// `CLIENT_SOCKET_SWEEP_MAX_PAGES`.
const CLIENT_SOCKET_SWEEP_MAX_PAGES: usize = 20;
/// `CLIENT_SOCKET_DELETE_BATCH_SIZE`: the rows one run deletes at most.
const CLIENT_SOCKET_DELETE_BATCH_SIZE: u64 = 500;

/// `DatabaseServerDiscoverySource.Manual`.
const MANUAL: &str = "manual";

/// `UNTOUCHED_DATABASE_SERVER_PREDICATE`: nobody looked after the row `ds` - no retention of its
/// own, and no label, owner, incident, alert or scheduled maintenance link or endpoint a person
/// added, each read in the row's project and among live rows. Labels and owners rules or
/// telemetry attached on their own (`automaticAssignments`) do not count.
const UNTOUCHED_DATABASE_SERVER_PREDICATE: &str = r#"ds."retainTelemetryDataForDays" IS NULL
            AND (ds."telemetryRetentionConfig" IS NULL OR ds."telemetryRetentionConfig"::text IN ('null', '{}'))
            AND NOT EXISTS (
              SELECT 1 FROM "DatabaseServerLabel" l
              INNER JOIN "Label" lbl ON lbl."_id" = l."labelId"
              WHERE l."databaseServerId" = ds."_id"
                AND lbl."projectId" = ds."projectId"
                AND lbl."deletedAt" IS NULL
                AND NOT (COALESCE(ds."automaticAssignments" -> 'labelIds', '[]'::jsonb) @> jsonb_build_array(l."labelId"::text))
            )
            AND NOT EXISTS (
              SELECT 1 FROM "DatabaseServerOwnerUser" ou
              WHERE ou."databaseServerId" = ds."_id"
                AND ou."projectId" = ds."projectId"
                AND ou."deletedAt" IS NULL
                AND NOT (COALESCE(ds."automaticAssignments" -> 'ownerUserIds', '[]'::jsonb) @> jsonb_build_array(ou."userId"::text))
            )
            AND NOT EXISTS (
              SELECT 1 FROM "DatabaseServerOwnerTeam" ot
              WHERE ot."databaseServerId" = ds."_id"
                AND ot."projectId" = ds."projectId"
                AND ot."deletedAt" IS NULL
                AND NOT (COALESCE(ds."automaticAssignments" -> 'ownerTeamIds', '[]'::jsonb) @> jsonb_build_array(ot."teamId"::text))
            )
            AND NOT EXISTS (
              SELECT 1 FROM "IncidentDatabaseServer" ids
              INNER JOIN "Incident" i ON i."_id" = ids."incidentId"
              WHERE ids."databaseServerId" = ds."_id"
                AND i."projectId" = ds."projectId"
                AND i."deletedAt" IS NULL
            )
            AND NOT EXISTS (
              SELECT 1 FROM "AlertDatabaseServer" ads
              INNER JOIN "Alert" a ON a."_id" = ads."alertId"
              WHERE ads."databaseServerId" = ds."_id"
                AND a."projectId" = ds."projectId"
                AND a."deletedAt" IS NULL
            )
            AND NOT EXISTS (
              SELECT 1 FROM "ScheduledMaintenanceDatabaseServer" sds
              INNER JOIN "ScheduledMaintenance" sm ON sm."_id" = sds."scheduledMaintenanceId"
              WHERE sds."databaseServerId" = ds."_id"
                AND sm."projectId" = ds."projectId"
                AND sm."deletedAt" IS NULL
            )
            AND NOT EXISTS (
              SELECT 1 FROM "DatabaseServerEndpoint" e
              WHERE e."databaseServerId" = ds."_id"
                AND e."projectId" = ds."projectId"
                AND e."source" = 'user'
                AND e."deletedAt" IS NULL
            )"#;

/// `readIntegerEnv`: a whole number, at least `min`, else `default`.
fn integer_setting(env: &EnvSource, name: &str, default: i64, min: i64) -> i64 {
    let mut warnings = Vec::new();
    let value = env
        .parse_int(name, default, None, None, &mut warnings)
        .max(min);
    for warning in warnings {
        tracing::warn!("{}: {}", warning.key, warning.message);
    }
    value
}

/// `markDisconnectedDatabaseServers`: how many databases went `disconnected`.
async fn mark_disconnected(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let silence = integer_setting(
        &deps.env,
        "DATABASE_SERVER_COLLECTOR_STALE_MINUTES",
        DEFAULT_COLLECTOR_STALE_MINUTES,
        MIN_COLLECTOR_STALE_MINUTES,
    ) + COLLECTOR_HEARTBEAT_LAG_MINUTES;
    let coverage = ReceivingCoverage::new(deps.pool.clone());
    let threshold = coverage.get_silence_cutoff(silence, now).await?;
    let done = sqlx::query(
        r#"UPDATE "DatabaseServer"
           SET "otelCollectorStatus" = 'disconnected', "updatedAt" = CURRENT_TIMESTAMP
           WHERE "otelCollectorStatus" = 'connected'
             AND ("collectorLastSeenAt" IS NULL OR "collectorLastSeenAt" < $1)
             AND "deletedAt" IS NULL"#,
    )
    .bind(threshold)
    .execute(&deps.pool)
    .await?;
    Ok(done.rows_affected())
}

/// `deleteClientSocketDatabaseServers`: how many databases traces made for a client's end of
/// a connection were deleted. Pages through the candidates by id, so the rows the query
/// cannot rule out never hide the rest.
async fn delete_client_socket_databases(deps: &ExecutorDeps) -> Result<u64, String> {
    let table = find_table("DatabaseServer").ok_or("the schema has no DatabaseServer table")?;
    let sql = format!(
        r#"SELECT ds."_id", ds."projectId", ds.name, ds."dbSystem", ds."serverAddress",
                  ds."serverPort",
                  ARRAY(
                    SELECT e.endpoint::text FROM "DatabaseServerEndpoint" e
                    WHERE e."databaseServerId" = ds."_id"
                      AND e."projectId" = ds."projectId"
                      AND e."deletedAt" IS NULL
                  ) AS endpoints
           FROM "DatabaseServer" ds
           WHERE ds."deletedAt" IS NULL
             AND ds."discoverySource" = $1
             AND ds."workloadIdentifier" IS NULL
             AND ds."serverPort" >= $2
             AND ds."manuallyRestoredAt" IS NULL
             AND (ds."isArchived" = false OR ds."autoArchivedAt" IS NOT NULL)
             AND COALESCE(BTRIM(ds.description), '') = ''
             AND ($4::uuid IS NULL OR ds."_id" > $4::uuid)
             AND {UNTOUCHED_DATABASE_SERVER_PREDICATE}
           ORDER BY ds."_id" ASC
           LIMIT $3"#
    );
    let mut deleted = 0u64;
    let mut after: Option<Uuid> = None;
    for _ in 0..CLIENT_SOCKET_SWEEP_MAX_PAGES {
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(CLIENT_SPANS)
            .bind(i32::from(EPHEMERAL_PORT_RANGE_START))
            .bind(CLIENT_SOCKET_SWEEP_PAGE_SIZE)
            .bind(after)
            .fetch_all(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
        for row in &rows {
            if deleted >= CLIENT_SOCKET_DELETE_BATCH_SIZE {
                return Ok(deleted);
            }
            let (Ok(id), Ok(project_id)) = (
                row.try_get::<Uuid, _>("_id"),
                row.try_get::<Uuid, _>("projectId"),
            ) else {
                continue;
            };
            let name: Option<String> = row.try_get("name").ok().flatten();
            let db_system: Option<String> = row.try_get("dbSystem").ok().flatten();
            let server_address: Option<String> = row.try_get("serverAddress").ok().flatten();
            let server_port: Option<i32> = row.try_get("serverPort").ok().flatten();
            let endpoints: Vec<String> = row.try_get("endpoints").unwrap_or_default();
            let is_client_socket = is_client_socket_row(&ClientSocketRow {
                name: name.as_deref(),
                db_system: db_system.as_deref(),
                server_address: server_address.as_deref(),
                server_port: server_port.map(i64::from),
                endpoints: &endpoints,
            });
            if !is_client_socket {
                continue;
            }
            // With hooks: the delete also takes what belongs to the database.
            match deps
                .service
                .delete_one_by_id(table, id, false, &InteractionProps::root())
                .await
            {
                Ok(count) if count > 0 => {
                    deleted += 1;
                    tracing::info!(
                        "DatabaseServerService: deleted database {id} ({}): application traces created it for the client end of a connection, not for a database server.",
                        name.as_deref().unwrap_or_default()
                    );
                }
                Ok(_) => {}
                // One row that cannot be deleted never holds up the rest.
                Err(error) => {
                    tracing::warn!(
                    "DatabaseServerService: could not delete database {id} of project {project_id}, which application traces created for the client end of a connection: {error}"
                );
                    one_failed("databases", &error);
                }
            }
        }
        let Some(last) = rows.last() else {
            break;
        };
        if i64::try_from(rows.len()).unwrap_or(i64::MAX) < CLIENT_SOCKET_SWEEP_PAGE_SIZE {
            break;
        }
        after = last.try_get::<Uuid, _>("_id").ok();
    }
    Ok(deleted)
}

/// `autoArchiveStaleDatabaseServers`: how many discovered databases were archived, each with a
/// feed item saying why and how it comes back.
async fn auto_archive(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let days = integer_setting(
        &deps.env,
        "DATABASE_SERVER_AUTO_ARCHIVE_DAYS",
        DEFAULT_AUTO_ARCHIVE_DAYS,
        MIN_AUTO_ARCHIVE_DAYS,
    );
    let cutoff = now - ChronoDuration::days(days);
    let restore_grace_cutoff = now - ChronoDuration::days(MANUAL_RESTORE_GRACE_DAYS.max(days));
    let sql = format!(
        r#"WITH candidates AS (
              SELECT ds."_id"
              FROM "DatabaseServer" ds
              LEFT JOIN "KubernetesCluster" kc
                ON kc."_id" = ds."kubernetesClusterId" AND kc."deletedAt" IS NULL
              LEFT JOIN "DockerHost" dh
                ON dh."_id" = ds."dockerHostId" AND dh."deletedAt" IS NULL
              LEFT JOIN "PodmanHost" ph
                ON ph."_id" = ds."podmanHostId" AND ph."deletedAt" IS NULL
              WHERE ds."deletedAt" IS NULL
                AND ds."isArchived" = false
                AND ds."discoverySource" IS NOT NULL
                AND ds."discoverySource" <> $3
                AND COALESCE(ds."lastSeenAt", ds."createdAt") < $1
                AND COALESCE(ds."lastSeenAt", ds."createdAt") < COALESCE(kc."lastSeenAt", dh."lastSeenAt", ph."lastSeenAt", $2) - INTERVAL '1 hour'
                AND (
                  ds."manuallyRestoredAt" IS NULL
                  OR ds."manuallyRestoredAt" < $5
                  OR COALESCE(ds."lastSeenAt", ds."createdAt") > ds."manuallyRestoredAt"
                )
                AND {UNTOUCHED_DATABASE_SERVER_PREDICATE}
              ORDER BY COALESCE(ds."lastSeenAt", ds."createdAt") ASC
              LIMIT $4
            ),
            archived AS (
              UPDATE "DatabaseServer" stale
              SET "isArchived" = true,
                  "archivedAt" = $2,
                  "autoArchivedAt" = $2,
                  "archivedByUserId" = NULL,
                  "updatedAt" = CURRENT_TIMESTAMP
              FROM candidates
              WHERE stale."_id" = candidates."_id"
                AND stale."isArchived" = false
              RETURNING stale."_id" AS "_id", stale."projectId" AS "projectId",
                        stale."workloadIdentifier" AS "workloadIdentifier"
            )
            SELECT "_id", "projectId", "workloadIdentifier" FROM archived"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(cutoff)
        .bind(now)
        .bind(MANUAL)
        .bind(AUTO_ARCHIVE_BATCH_SIZE)
        .bind(restore_grace_cutoff)
        .fetch_all(&deps.pool)
        .await?;
    for row in &rows {
        let (Ok(id), Ok(project_id)) = (
            row.try_get::<Uuid, _>("_id"),
            row.try_get::<Uuid, _>("projectId"),
        ) else {
            continue;
        };
        let is_workload = row
            .try_get::<Option<String>, _>("workloadIdentifier")
            .ok()
            .flatten()
            .is_some();
        write_auto_archive_feed(deps, project_id, id, days, is_workload).await;
    }
    Ok(u64::try_from(rows.len()).unwrap_or(u64::MAX))
}

/// `writeAutoArchiveFeed`.
async fn write_auto_archive_feed(
    deps: &ExecutorDeps,
    project_id: Uuid,
    id: Uuid,
    days: i64,
    is_workload: bool,
) {
    let unit = if days == 1 { "day" } else { "days" };
    let days_text = days.to_string();
    let link = database_link(deps, project_id, id).await;
    let info = FeedMarkdown::template(
        &[
            "🗄️ ",
            " was automatically archived - not seen for ",
            " ",
            ".",
        ],
        &[
            MarkdownArg::Markdown(&link),
            MarkdownArg::Text(&days_text),
            MarkdownArg::Text(unit),
        ],
    );
    let restored_by = if is_workload {
        "It is restored automatically when its Kubernetes, Docker or Podman workload, or a collector, reports it again - application traces alone do not restore it."
    } else {
        "It is restored automatically as soon as it is seen again."
    };
    let more = FeedMarkdown::template(
        &[
            "No collector, application trace or container inventory has reported this database for ",
            " ",
            " while the Kubernetes cluster or container host it was found on (if any) kept reporting, and nobody has labelled it, owned it, linked it to an incident, alert or scheduled maintenance, added an endpoint to it, changed its retention or recently restored it from the archive. Labels and owners that rules or telemetry attached on their own do not count. ",
            "",
        ],
        &[
            MarkdownArg::Text(&days_text),
            MarkdownArg::Text(unit),
            MarkdownArg::Text(restored_by),
        ],
    );
    create_feed_item(
        &deps.service,
        DATABASE_SERVER_FEED,
        FeedItem {
            record_id: id.to_string(),
            project_id: project_id.to_string(),
            event_type: "DatabaseServerArchived".to_string(),
            feed_info_in_markdown: info.into_string(),
            more_information_in_markdown: Some(more.into_string()),
            display_color: Some(YELLOW_500.to_string()),
            ..FeedItem::default()
        },
    )
    .await;
}

/// Runs the three steps and answers how many rows they changed; a step that fails is logged,
/// the others still run, and the run then fails naming it.
pub async fn cleanup_stale_database_servers(deps: &ExecutorDeps) -> Result<u64, HandlerError> {
    const JOB: &str = "DatabaseServer:CleanupStaleResources";
    let now = Utc::now();
    let mut failures: Vec<String> = Vec::new();
    let disconnected = mark_disconnected(deps, now).await.unwrap_or_else(|error| {
        tracing::error!("{JOB}: markDisconnectedDatabaseServers failed: {error}");
        failures.push(format!("markDisconnectedDatabaseServers: {error}"));
        0
    });
    let deleted = delete_client_socket_databases(deps)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("{JOB}: deleteClientSocketDatabaseServers failed: {error}");
            failures.push(format!("deleteClientSocketDatabaseServers: {error}"));
            0
        });
    let archived = auto_archive(deps, now).await.unwrap_or_else(|error| {
        tracing::error!("{JOB}: autoArchiveStaleDatabaseServers failed: {error}");
        failures.push(format!("autoArchiveStaleDatabaseServers: {error}"));
        0
    });
    if !failures.is_empty() {
        return Err(HandlerError::Failed(failures.join("; ")));
    }
    if disconnected > 0 || deleted > 0 || archived > 0 {
        tracing::debug!(
            "{JOB}: marked {disconnected} database(s) disconnected, deleted {deleted} database(s) traces created for a client's end of a connection and auto-archived {archived} stale discovered database(s)"
        );
    }
    Ok(disconnected + deleted + archived)
}

/// `MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH`.
const MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH: usize = 100;

/// `UNTOUCHED_MESSAGE_QUEUE_PREDICATE`: nobody looked after the queue `mq` - no description,
/// still the name discovery gave it (`DISCOVERY_NAMED_PREDICATE`), and no label or owner a
/// person added, each read in the row's project and among live rows.
fn untouched_message_queue_predicate() -> String {
    format!(
        r#"(mq."description" IS NULL OR btrim(mq."description") = '')
            AND (mq."name" = mq."destinationName"
              OR (
                char_length(mq."destinationName") > {max}
                AND mq."name" = rtrim(left(mq."destinationName", {cut})) || '…'
              ))
            AND NOT EXISTS (
              SELECT 1 FROM "MessageQueueLabel" l
              INNER JOIN "Label" lbl ON lbl."_id" = l."labelId"
              WHERE l."messageQueueId" = mq."_id"
                AND lbl."projectId" = mq."projectId"
                AND lbl."deletedAt" IS NULL
                AND NOT (COALESCE(mq."automaticAssignments" -> 'labelIds', '[]'::jsonb) @> jsonb_build_array(l."labelId"::text))
            )
            AND NOT EXISTS (
              SELECT 1 FROM "MessageQueueOwnerUser" ou
              WHERE ou."messageQueueId" = mq."_id"
                AND ou."projectId" = mq."projectId"
                AND ou."deletedAt" IS NULL
                AND NOT (COALESCE(mq."automaticAssignments" -> 'ownerUserIds', '[]'::jsonb) @> jsonb_build_array(ou."userId"::text))
            )
            AND NOT EXISTS (
              SELECT 1 FROM "MessageQueueOwnerTeam" ot
              WHERE ot."messageQueueId" = mq."_id"
                AND ot."projectId" = mq."projectId"
                AND ot."deletedAt" IS NULL
                AND NOT (COALESCE(mq."automaticAssignments" -> 'ownerTeamIds', '[]'::jsonb) @> jsonb_build_array(ot."teamId"::text))
            )"#,
        max = MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH,
        cut = MESSAGE_QUEUE_DISPLAY_NAME_MAX_LENGTH - 1,
    )
}

/// `MessageQueue:CleanupStaleResources` (`MessageQueueService.autoArchiveStaleMessageQueues`):
/// a discovered queue nobody has seen, or looked after, for `MESSAGE_QUEUE_AUTO_ARCHIVE_DAYS`
/// (7, at least 1) is archived - at most 500 a run, the longest unseen first - and comes back
/// the moment discovery sees it again. Never one a person added, described, renamed,
/// labelled or owned, nor one they restored lately. Answers how many were archived.
pub async fn cleanup_stale_message_queues(deps: &ExecutorDeps) -> Result<u64, HandlerError> {
    let days = integer_setting(
        &deps.env,
        "MESSAGE_QUEUE_AUTO_ARCHIVE_DAYS",
        DEFAULT_AUTO_ARCHIVE_DAYS,
        MIN_AUTO_ARCHIVE_DAYS,
    );
    let now = Utc::now();
    let cutoff = now - ChronoDuration::days(days);
    let restore_grace_cutoff = now - ChronoDuration::days(MANUAL_RESTORE_GRACE_DAYS.max(days));
    let sql = format!(
        r#"WITH candidates AS (
              SELECT mq."_id"
              FROM "MessageQueue" mq
              WHERE mq."deletedAt" IS NULL
                AND mq."isArchived" = false
                AND mq."discoverySource" IS NOT NULL
                AND mq."discoverySource" <> $3
                AND COALESCE(mq."lastSeenAt", mq."createdAt") < $1
                AND (
                  mq."manuallyRestoredAt" IS NULL
                  OR mq."manuallyRestoredAt" < $5
                  OR COALESCE(mq."lastSeenAt", mq."createdAt") > mq."manuallyRestoredAt"
                )
                AND {untouched}
              ORDER BY COALESCE(mq."lastSeenAt", mq."createdAt") ASC
              LIMIT $4
            ),
            archived AS (
              UPDATE "MessageQueue" stale
              SET "isArchived" = true,
                  "archivedAt" = $2,
                  "autoArchivedAt" = $2,
                  "archivedByUserId" = NULL,
                  "updatedAt" = CURRENT_TIMESTAMP
              FROM candidates
              WHERE stale."_id" = candidates."_id"
                AND stale."isArchived" = false
              RETURNING stale."_id"
            )
            SELECT COUNT(*) FROM archived"#,
        untouched = untouched_message_queue_predicate(),
    );
    let archived: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(cutoff)
        .bind(now)
        .bind(MANUAL)
        .bind(AUTO_ARCHIVE_BATCH_SIZE)
        .bind(restore_grace_cutoff)
        .fetch_one(&deps.pool)
        .await
        .map_err(|error| {
            tracing::error!(
                "MessageQueue:CleanupStaleResources: autoArchiveStaleMessageQueues failed: {error}"
            );
            HandlerError::failed_because(format!("autoArchiveStaleMessageQueues: {error}"), &error)
        })?;
    if archived > 0 {
        tracing::debug!(
            "MessageQueue:CleanupStaleResources: auto-archived {archived} stale discovered queue(s)"
        );
    }
    Ok(u64::try_from(archived).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use sqlx::postgres::PgPoolOptions;
    use std::sync::Arc;
    use std::time::Duration;

    fn deps_for(pool: sqlx::PgPool) -> ExecutorDeps {
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(64)))
    }

    #[tokio::test]
    async fn database_and_queue_cleanup_cover_env_warnings_workload_feed_and_step_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Invalid integer env logs warning and clamps to min/default.
        let bad_env = EnvSource::from_pairs([("DATABASE_SERVER_AUTO_ARCHIVE_DAYS", "not-an-int")]);
        assert_eq!(
            integer_setting(&bad_env, "DATABASE_SERVER_AUTO_ARCHIVE_DAYS", 7, 1),
            7
        );
        let low_env = EnvSource::from_pairs([("DATABASE_SERVER_AUTO_ARCHIVE_DAYS", "0")]);
        assert_eq!(
            integer_setting(&low_env, "DATABASE_SERVER_AUTO_ARCHIVE_DAYS", 7, 1),
            1
        );

        // 2. Unreachable PG pool exercises all three step failure collectors in
        //    `cleanup_stale_database_servers` and the error path in `cleanup_stale_message_queues`.
        let bad_pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(150))
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/postgres")?;
        let bad_deps = deps_for(bad_pool);
        let db_err = cleanup_stale_database_servers(&bad_deps)
            .await
            .err()
            .ok_or("expected cleanup_stale_database_servers error on unreachable PG")?;
        let db_msg = db_err.to_string();
        assert!(db_msg.contains("markDisconnectedDatabaseServers"));
        assert!(db_msg.contains("deleteClientSocketDatabaseServers"));
        assert!(db_msg.contains("autoArchiveStaleDatabaseServers"));

        let mq_err = cleanup_stale_message_queues(&bad_deps)
            .await
            .err()
            .ok_or("expected cleanup_stale_message_queues error on unreachable PG")?;
        assert!(mq_err.to_string().contains("autoArchiveStaleMessageQueues"));

        // 3. Live PG: singular `days == 1` auto-archive of a workload database (`is_workload = true`),
        //    non-client-socket row skipped by `delete_client_socket_databases`, and stale message queue archival.
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
               VALUES ($1, NOW(), NOW(), 1, 'CleanupEdge', $2)"#,
        )
        .bind(project_id)
        .bind(format!("cleanup-edge-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // Workload database stale > 2 days with DATABASE_SERVER_AUTO_ARCHIVE_DAYS=1 exercises singular "day" + workload copy.
        let workload_db_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer"
               ("_id", "createdAt", "updatedAt", version, "projectId", name, slug, "databaseIdentifier", "dbSystem",
                "discoverySource", "workloadIdentifier", "isArchived", "lastSeenAt")
               VALUES ($1, NOW() - INTERVAL '5 days', NOW(), 1, $2, 'Orders PG', $3, 'pg:orders', 'postgresql',
                'kubernetes', 'k8s:prod:orders', FALSE, NOW() - INTERVAL '3 days')"#,
        )
        .bind(workload_db_id)
        .bind(project_id)
        .bind(format!("orders-pg-{}", workload_db_id.simple()))
        .execute(&pool)
        .await?;

        // Client-span row with ephemeral port but user-given custom name (NOT a client socket row -> skipped).
        let named_ephemeral_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer"
               ("_id", "createdAt", "updatedAt", version, "projectId", name, slug, "databaseIdentifier", "dbSystem",
                "serverAddress", "serverPort", "discoverySource", "isArchived", "lastSeenAt")
               VALUES ($1, NOW(), NOW(), 1, $2, 'Renamed App DB', $3, 'pg:ephemeral-1', 'postgresql',
                '10.0.0.5', 54321, 'client_spans', FALSE, NOW())"#,
        )
        .bind(named_ephemeral_id)
        .bind(project_id)
        .bind(format!("renamed-db-{}", named_ephemeral_id.simple()))
        .execute(&pool)
        .await?;

        // Stale discovered MessageQueue -> archived by cleanup_stale_message_queues.
        let mq_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MessageQueue"
               ("_id", "createdAt", "updatedAt", version, "projectId", name, slug, "queueIdentifier", "destinationName",
                "messagingSystem", "discoverySource", "isArchived", "lastSeenAt")
               VALUES ($1, NOW() - INTERVAL '5 days', NOW(), 1, $2, 'orders.events', $3, 'kafka|orders.events', 'orders.events',
                'kafka', 'client_spans', FALSE, NOW() - INTERVAL '3 days')"#,
        )
        .bind(mq_id)
        .bind(project_id)
        .bind(format!("orders-events-{}", mq_id.simple()))
        .execute(&pool)
        .await?;

        let one_day_env = EnvSource::from_pairs([
            ("DATABASE_SERVER_AUTO_ARCHIVE_DAYS", "1"),
            ("MESSAGE_QUEUE_AUTO_ARCHIVE_DAYS", "1"),
        ]);
        let live_deps = deps_for(pool.clone()).with_env(one_day_env);
        let db_changed = cleanup_stale_database_servers(&live_deps).await?;
        assert_eq!(db_changed, 1);
        let mq_archived = cleanup_stale_message_queues(&live_deps).await?;
        assert_eq!(mq_archived, 1);

        // Renamed ephemeral row still exists (skipped by is_client_socket_row).
        let still_there: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "DatabaseServer" WHERE "_id" = $1 AND "deletedAt" IS NULL)"#,
        )
        .bind(named_ephemeral_id)
        .fetch_one(&pool)
        .await?;
        assert!(still_there);
        Ok(())
    }
}

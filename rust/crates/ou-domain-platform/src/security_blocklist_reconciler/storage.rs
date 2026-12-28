//! PostgreSQL block/enforcement loaders, destination discovery, and due-project queueing.

use super::*;
use crate::security_data_hooks::security_block_rules::{Action, IndicatorType, Reach};
use crate::security_data_hooks::security_blocklist_jobs::{queue_reconciles, ReconcileOptions};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_runtime::job_failures::one_failed;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use types::{
    is_block_in_force, provider_name, sweep_range, BlockRecord, DestinationAdapter, EnforcementRow,
    SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS, SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS,
    SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE, SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
};
use uuid::Uuid;

// ============================================================================
// Finding All Destinations For A Project
// ============================================================================

pub(super) struct DestinationsFound {
    pub(super) destinations: Vec<Box<dyn DestinationAdapter>>,
    pub(super) failed_providers: Vec<&'static str>,
}

pub(super) async fn find_all_destinations(
    deps: &ReconcileDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> DestinationsFound {
    let mut destinations: Vec<Box<dyn DestinationAdapter>> = Vec::new();
    let mut failed_providers: Vec<&'static str> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    let mut add =
        |provider: &'static str, res: Result<Vec<Box<dyn DestinationAdapter>>, String>| match res {
            Ok(list) => {
                for dest in list {
                    if seen_keys.insert(dest.key().to_string()) {
                        destinations.push(dest);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    %project_id,
                    provider,
                    error = %err,
                    "SecurityBlocklistReconciler: could not list destinations for provider"
                );
                failed_providers.push(provider);
            }
        };

    let cf = cloudflare::find_cloudflare_destinations(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
        now,
        deps.fast_polling,
    )
    .await;
    add(provider_name::CLOUDFLARE, cf);

    if let Some(clouds) = deps.clouds.as_ref() {
        let aws = cloud_wafs::find_aws_waf_destinations(
            &deps.pool,
            clouds,
            project_id,
            &deps.encryption_secret,
            deps.previous_encryption_secret.as_deref(),
            now,
        )
        .await;
        add(provider_name::AWS_WAF, aws);

        let azure = cloud_wafs::find_azure_waf_destinations(
            &deps.pool,
            clouds,
            project_id,
            &deps.encryption_secret,
            deps.previous_encryption_secret.as_deref(),
            now,
        )
        .await;
        add(provider_name::AZURE_WAF, azure);

        let gcp = cloud_wafs::find_cloud_armor_destinations(
            &deps.pool,
            clouds,
            project_id,
            &deps.encryption_secret,
            deps.previous_encryption_secret.as_deref(),
            now,
        )
        .await;
        add(provider_name::CLOUD_ARMOR, gcp);
    } else {
        add(
            provider_name::AWS_WAF,
            Err("Cloud client is not configured.".to_string()),
        );
        add(
            provider_name::AZURE_WAF,
            Err("Cloud client is not configured.".to_string()),
        );
        add(
            provider_name::CLOUD_ARMOR,
            Err("Cloud client is not configured.".to_string()),
        );
    }

    let feeds = feed::find_feed_destinations(&deps.pool, project_id).await;
    add(provider_name::FEED, feeds);

    let def = defender::find_defender_destinations(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
    )
    .await;
    add(provider_name::MICROSOFT_DEFENDER, def);

    let cs = crowdstrike::find_crowdstrike_destinations(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
    )
    .await;
    add(provider_name::CROWDSTRIKE, cs);

    let csec = crowdsec::find_crowdsec_destinations(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
        now,
    )
    .await;
    add(provider_name::CROWDSEC, csec);

    DestinationsFound {
        destinations,
        failed_providers,
    }
}

// ============================================================================
// Database Queries (Blocks, Enforcements, Confirmations, Due Projects)
// ============================================================================

pub(super) fn parse_block_row(r: &sqlx::postgres::PgRow) -> Option<BlockRecord> {
    let id: Uuid = r.try_get("_id").ok()?;
    let project_id: Uuid = r.try_get("projectId").ok()?;
    let value: String = r.try_get::<Option<String>, _>("value").ok().flatten()?;
    if value.trim().is_empty() {
        return None;
    }
    let ind_str: String = r
        .try_get::<Option<String>, _>("indicatorType")
        .ok()
        .flatten()
        .unwrap_or_else(|| "IpAddress".to_string());
    let indicator_type = IndicatorType::from_name(&ind_str).unwrap_or(IndicatorType::IpAddress);
    let act_str: String = r
        .try_get::<Option<String>, _>("action")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Block".to_string());
    let action = Action::from_name(&act_str).unwrap_or(Action::Block);
    let reach_str: String = r
        .try_get::<Option<String>, _>("reach")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Edge".to_string());
    let reach = if reach_str == Reach::Everywhere.as_str() {
        Reach::Everywhere
    } else {
        Reach::Edge
    };
    Some(BlockRecord {
        id,
        project_id,
        value,
        indicator_type,
        action,
        challenge_falls_back_to_block: r
            .try_get::<Option<bool>, _>("challengeFallsBackToBlock")
            .ok()
            .flatten()
            .unwrap_or(false),
        reach,
        state: r
            .try_get::<Option<String>, _>("state")
            .ok()
            .flatten()
            .unwrap_or_default(),
        expires_at: r.try_get("expiresAt").ok().flatten(),
        created_at: r.try_get("createdAt").ok().flatten(),
        security_case_id: r.try_get("securityCaseId").ok().flatten(),
        case_number_with_prefix: r.try_get("caseNumberWithPrefix").ok().flatten(),
        is_by_person: r.try_get::<&str, _>("source").ok() == Some("Person"),
    })
}

/// Every block of the project that is in force, the oldest first, read page by page.
pub(super) async fn load_active_blocks(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
    rows_per_page: usize,
) -> Result<Vec<BlockRecord>, String> {
    let failed = |error: sqlx::Error| format!("Failed to load active SecurityBlocks: {error}");
    let mut blocks: Vec<BlockRecord> = Vec::new();
    let mut after: Option<(DateTime<Utc>, Uuid)> = None;
    loop {
        let (after_time, after_id) = after.unzip();
        let rows = sqlx::query(
            r#"SELECT b."_id", b."projectId", b."value", b."indicatorType", b."action",
                      b."challengeFallsBackToBlock", b."reach", b."state", b."expiresAt",
                      b."createdAt", b."securityCaseId", b."source", c."caseNumberWithPrefix"
               FROM "SecurityBlock" AS b
               LEFT JOIN "SecurityCase" AS c ON c."_id" = b."securityCaseId" AND c."deletedAt" IS NULL
               WHERE b."projectId" = $1 AND b."state" = 'Active' AND b."deletedAt" IS NULL
                 AND ($2::timestamptz IS NULL OR (b."createdAt", b."_id") > ($2, $3::uuid))
               ORDER BY b."createdAt" ASC, b."_id" ASC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(after_time)
        .bind(after_id)
        .bind(rows_per_page as i64)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        blocks.extend(
            rows.iter()
                .filter_map(parse_block_row)
                .filter(|block| is_block_in_force(block, now)),
        );
        match rows.last() {
            Some(last) if rows.len() >= rows_per_page => {
                after = Some((
                    last.try_get("createdAt").map_err(failed)?,
                    last.try_get("_id").map_err(failed)?,
                ));
            }
            _ => return Ok(blocks),
        }
    }
}

pub(super) async fn load_blocks_by_ids(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<BlockRecord>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT b."_id", b."projectId", b."value", b."indicatorType", b."action",
                  b."challengeFallsBackToBlock", b."reach", b."state", b."expiresAt",
                  b."createdAt", b."securityCaseId", b."source", c."caseNumberWithPrefix"
           FROM "SecurityBlock" AS b
           LEFT JOIN "SecurityCase" AS c ON c."_id" = b."securityCaseId" AND c."deletedAt" IS NULL
           WHERE b."projectId" = $1 AND b."_id" = ANY($2::uuid[]) AND b."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load ended SecurityBlocks: {e}"))?;

    Ok(rows.iter().filter_map(parse_block_row).collect())
}

pub(super) fn parse_enforcement_row(r: &sqlx::postgres::PgRow) -> Option<EnforcementRow> {
    Some(EnforcementRow {
        id: r.try_get("_id").ok()?,
        project_id: r.try_get("projectId").ok()?,
        security_block_id: r.try_get("securityBlockId").ok()?,
        destination_key: r
            .try_get::<Option<String>, _>("destinationKey")
            .ok()
            .flatten()
            .unwrap_or_default(),
        destination_name: r
            .try_get::<Option<String>, _>("destinationName")
            .ok()
            .flatten()
            .unwrap_or_default(),
        provider: r
            .try_get::<Option<String>, _>("provider")
            .ok()
            .flatten()
            .unwrap_or_default(),
        connection_id: r.try_get("connectionId").ok().flatten(),
        state: r
            .try_get::<Option<String>, _>("state")
            .ok()
            .flatten()
            .unwrap_or_default(),
        applied_at: r.try_get("appliedAt").ok().flatten(),
        last_confirmed_at: r.try_get("lastConfirmedAt").ok().flatten(),
        provider_ref: r.try_get("providerRef").ok().flatten(),
        error: r.try_get("error").ok().flatten(),
        error_reason: r.try_get("errorReason").ok().flatten(),
        failed_attempts: r
            .try_get::<Option<i32>, _>("failedAttempts")
            .ok()
            .flatten()
            .unwrap_or(0),
        retry_at: r.try_get("retryAt").ok().flatten(),
    })
}

pub(super) async fn find_enforcements_for_reconcile(
    pool: &PgPool,
    project_id: Uuid,
    active_block_ids: &[Uuid],
    rows_per_page: usize,
) -> Result<Vec<EnforcementRow>, String> {
    let failed = |error: sqlx::Error| {
        format!("Failed to load unsettled SecurityBlockEnforcement rows: {error}")
    };
    let mut found: Vec<EnforcementRow> = Vec::new();
    let mut after: Option<Uuid> = None;
    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "securityBlockId", "destinationKey", "destinationName",
                      "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                      "providerRef", "error", "errorReason", "failedAttempts", "retryAt"
               FROM "SecurityBlockEnforcement"
               WHERE "projectId" = $1 AND "state" <> 'Removed' AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2)
               ORDER BY "_id" ASC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(after)
        .bind(rows_per_page as i64)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        found.extend(rows.iter().filter_map(parse_enforcement_row));
        match rows.last() {
            Some(last) if rows.len() >= rows_per_page => {
                after = Some(last.try_get("_id").map_err(failed)?);
            }
            _ => break,
        }
    }

    // A block has one row for each place that holds it, so a page of blocks is a page of rows.
    for blocks in active_block_ids.chunks(rows_per_page) {
        let of_active = sqlx::query(
            r#"SELECT "_id", "projectId", "securityBlockId", "destinationKey", "destinationName",
                      "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                      "providerRef", "error", "errorReason", "failedAttempts", "retryAt"
               FROM "SecurityBlockEnforcement"
               WHERE "projectId" = $1
                 AND "securityBlockId" = ANY($2::uuid[])
                 AND "state" = 'Removed'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(blocks)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("Failed to load removed active SecurityBlockEnforcement rows: {e}"))?;
        found.extend(of_active.iter().filter_map(parse_enforcement_row));
    }

    Ok(found)
}

/// Loads every live enforcement row for one `destination_key` (unsettled rows plus removed rows
/// for active blocks), called right after acquiring the destination's lock so concurrent passes
/// always see rows written by the pass that just released the lock.
pub(super) async fn find_enforcements_for_destination(
    pool: &PgPool,
    project_id: Uuid,
    destination_key: &str,
    active_block_ids: &[Uuid],
    rows_per_page: usize,
) -> Result<Vec<EnforcementRow>, String> {
    let failed = |error: sqlx::Error| {
        format!("Failed to load SecurityBlockEnforcement rows for {destination_key}: {error}")
    };
    let mut found: Vec<EnforcementRow> = Vec::new();
    let mut after: Option<Uuid> = None;
    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "securityBlockId", "destinationKey", "destinationName",
                      "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                      "providerRef", "error", "errorReason", "failedAttempts", "retryAt"
               FROM "SecurityBlockEnforcement"
               WHERE "projectId" = $1
                 AND "destinationKey" = $2
                 AND "state" <> 'Removed'
                 AND "deletedAt" IS NULL
                 AND ($3::uuid IS NULL OR "_id" > $3)
               ORDER BY "_id" ASC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(destination_key)
        .bind(after)
        .bind(rows_per_page as i64)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        found.extend(rows.iter().filter_map(parse_enforcement_row));
        match rows.last() {
            Some(last) if rows.len() >= rows_per_page => {
                after = Some(last.try_get("_id").map_err(failed)?);
            }
            _ => break,
        }
    }

    for blocks in active_block_ids.chunks(rows_per_page) {
        let of_active = sqlx::query(
            r#"SELECT "_id", "projectId", "securityBlockId", "destinationKey", "destinationName",
                      "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                      "providerRef", "error", "errorReason", "failedAttempts", "retryAt"
               FROM "SecurityBlockEnforcement"
               WHERE "projectId" = $1
                 AND "destinationKey" = $2
                 AND "securityBlockId" = ANY($3::uuid[])
                 AND "state" = 'Removed'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(destination_key)
        .bind(blocks)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        found.extend(of_active.iter().filter_map(parse_enforcement_row));
    }

    Ok(found)
}

pub(super) async fn find_destination_confirmations(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashMap<String, DateTime<Utc>>, String> {
    let rows = sqlx::query(
        r#"SELECT "destinationKey", "confirmedAt"
           FROM "SecurityBlockDestinationConfirmation"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load SecurityBlockDestinationConfirmation: {e}"))?;

    let mut map = HashMap::new();
    for r in rows {
        if let (Ok(key), Ok(at)) = (
            r.try_get::<String, _>("destinationKey"),
            r.try_get::<DateTime<Utc>, _>("confirmedAt"),
        ) {
            map.insert(key, at);
        }
    }
    Ok(map)
}

pub(super) async fn confirm_by_ids(
    pool: &PgPool,
    ids: &[Uuid],
    confirmed_at: DateTime<Utc>,
) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    for chunk in ids.chunks(500) {
        sqlx::query(
            r#"UPDATE "SecurityBlockEnforcement"
               SET "lastConfirmedAt" = $1
               WHERE "_id" = ANY($2::uuid[])
                 AND "state" = 'Applied'
                 AND "deletedAt" IS NULL
                 AND ("lastConfirmedAt" IS NULL OR "lastConfirmedAt" < $1)"#,
        )
        .bind(confirmed_at)
        .bind(chunk)
        .execute(pool)
        .await
        .map_err(|e| format!("Failed to confirm SecurityBlockEnforcement rows: {e}"))?;
    }
    Ok(())
}

pub(super) async fn confirm_destination(
    pool: &PgPool,
    project_id: Uuid,
    destination_key: &str,
    confirmed_ids: &[Uuid],
    confirmed_at: DateTime<Utc>,
    refresh_ms: i64,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "SecurityBlockEnforcement"
           SET "lastConfirmedAt" = NULL
           WHERE "projectId" = $1
             AND "destinationKey" = $2
             AND "state" = 'Applied'
             AND "deletedAt" IS NULL
             AND "lastConfirmedAt" IS NOT NULL
             AND NOT ("_id" = ANY($3::uuid[]))"#,
    )
    .bind(project_id)
    .bind(destination_key)
    .bind(confirmed_ids)
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to clear unconfirmed SecurityBlockEnforcement rows: {e}"))?;

    sqlx::query(
        r#"INSERT INTO "SecurityBlockDestinationConfirmation" ("projectId", "destinationKey", "confirmedAt", "version",
               "createdByActorType")
           VALUES ($1, $2, $3, 1, 'System')
           ON CONFLICT ("projectId", "destinationKey") DO UPDATE
             SET "confirmedAt" = EXCLUDED."confirmedAt",
                 "updatedAt" = now(),
                 "version" = "SecurityBlockDestinationConfirmation"."version" + 1
             WHERE "SecurityBlockDestinationConfirmation"."confirmedAt"
                   <= EXCLUDED."confirmedAt" - ($4::double precision * INTERVAL '1 millisecond')"#,
    )
    .bind(project_id)
    .bind(destination_key)
    .bind(confirmed_at)
    .bind(refresh_ms.max(0) as f64)
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to upsert SecurityBlockDestinationConfirmation: {e}"))?;
    Ok(())
}

/// Projects in `[from, to)` after `after` with an active block or unsettled enforcement row
/// (`SecurityBlockService.findProjectIdsWithWork`).
pub async fn find_project_ids_with_work(
    pool: &PgPool,
    from: Option<&str>,
    to: Option<&str>,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Uuid>, String> {
    let from_uuid = from.and_then(|s| Uuid::parse_str(s).ok());
    let to_uuid = to.and_then(|s| Uuid::parse_str(s).ok());
    let rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "projectId" FROM (
               SELECT DISTINCT "projectId" FROM "SecurityBlock"
               WHERE "state" = 'Active' AND "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR "projectId" > $1)
                 AND ($2::uuid IS NULL OR "projectId" >= $2)
                 AND ($3::uuid IS NULL OR "projectId" < $3)
               UNION
               SELECT DISTINCT "projectId" FROM "SecurityBlockEnforcement"
               WHERE "state" <> 'Removed' AND "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR "projectId" > $1)
                 AND ($2::uuid IS NULL OR "projectId" >= $2)
                 AND ($3::uuid IS NULL OR "projectId" < $3)
           ) AS "projects"
           ORDER BY "projectId"
           LIMIT $4"#,
    )
    .bind(after)
    .bind(from_uuid)
    .bind(to_uuid)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to query project IDs with blocklist work: {e}"))?;
    Ok(rows)
}

/// Projects with a due enforcement row: retry due, stale read-back confirmation, Pending/Removing
/// watch, or feed fetched ahead of confirmation (`SecurityBlockEnforcementService.findProjectIdsDue`).
pub async fn find_project_ids_due(
    pool: &PgPool,
    now: DateTime<Utc>,
    read_back_before: DateTime<Utc>,
    pending_since: DateTime<Utc>,
    feed_confirmation_lag_ms: i64,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Uuid>, String> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "enforcement"."projectId"
           FROM "SecurityBlockEnforcement" AS "enforcement"
           LEFT JOIN "SecurityBlocklistFeed" AS "feed"
             ON "enforcement"."provider" = 'Feed'
             AND "feed"."_id" = "enforcement"."connectionId"
             AND "feed"."deletedAt" IS NULL
           LEFT JOIN "SecurityBlockDestinationConfirmation" AS "confirmation"
             ON "confirmation"."projectId" = "enforcement"."projectId"
             AND "confirmation"."destinationKey" = "enforcement"."destinationKey"
           WHERE "enforcement"."deletedAt" IS NULL
             AND "enforcement"."state" <> 'Removed'
             AND ($5::uuid IS NULL OR "enforcement"."projectId" > $5)
             AND (
               "enforcement"."retryAt" <= $1
               OR (
                 "enforcement"."retryAt" IS NULL
                 AND (
                   (
                     "enforcement"."provider" <> 'Feed'
                     AND (
                       (
                         "enforcement"."state" = 'Applied'
                         AND (
                           "enforcement"."lastConfirmedAt" IS NULL
                           OR GREATEST("enforcement"."lastConfirmedAt", "confirmation"."confirmedAt") <= $2
                         )
                       )
                       OR (
                         "enforcement"."state" IN ('Pending', 'Removing')
                         AND "enforcement"."updatedAt" > $3
                       )
                     )
                   )
                   OR (
                     "feed"."servedConfirmedAt" IS NOT NULL
                     AND (
                       (
                         "enforcement"."state" = 'Applied'
                         AND (
                           "enforcement"."lastConfirmedAt" IS NULL
                           OR GREATEST("enforcement"."lastConfirmedAt", "confirmation"."confirmedAt")
                              <= "feed"."servedConfirmedAt" - ($4::double precision * INTERVAL '1 millisecond')
                         )
                       )
                       OR (
                         "enforcement"."state" IN ('Pending', 'Removing')
                         AND "enforcement"."updatedAt" > $3
                         AND "enforcement"."updatedAt" < "feed"."servedConfirmedAt"
                       )
                     )
                   )
                 )
               )
             )
           ORDER BY "enforcement"."projectId"
           LIMIT $6"#,
    )
    .bind(now)
    .bind(read_back_before)
    .bind(pending_since)
    .bind(feed_confirmation_lag_ms.max(0) as f64)
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to query due blocklist projects: {e}"))?;
    Ok(rows)
}

// ============================================================================
// Queueing Due Projects (SecurityBlocklist:ReconcileSecurityBlocklist)
// ============================================================================

/// Every-minute blocklist scheduler (`SecurityBlocklistReconciler.queueDueProjects`):
/// enqueues one deduplicated `SecurityBlocklist:ReconcileProject` job per due project across:
/// 1. the 10-minute UUID sweep (`only_due = false`),
/// 2. due enforcement rows (`only_due = true`),
/// 3. Cloudflare connections with pending setup / drift check / removal (`only_due = true`).
pub async fn queue_due_projects(deps: &ReconcileDeps, now: DateTime<Utc>) -> Result<usize, String> {
    let mut queued: HashSet<Uuid> = HashSet::new();
    let (from, to) = sweep_range(now);
    let mut count = 0usize;

    // 1. Sweep
    count += queue_every_page(deps, "the sweep", &mut queued, false, |after| {
        let pool = deps.pool.clone();
        let from_owned = from.clone();
        let to_owned = to.clone();
        async move {
            find_project_ids_with_work(
                &pool,
                from_owned.as_deref(),
                to_owned.as_deref(),
                after,
                SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
            )
            .await
        }
    })
    .await;

    // 2. Rows due
    let read_back_before =
        now - ChronoDuration::milliseconds(SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS);
    let pending_since = now - ChronoDuration::milliseconds(SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS);
    count += queue_every_page(deps, "the rows due", &mut queued, true, |after| {
        let pool = deps.pool.clone();
        async move {
            find_project_ids_due(
                &pool,
                now,
                read_back_before,
                pending_since,
                SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS,
                after,
                SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
            )
            .await
        }
    })
    .await;

    // 3. Destinations' own work (Cloudflare setup/check/removal)
    count += queue_every_page(
        deps,
        "the destinations' own work",
        &mut queued,
        true,
        |after| {
            let pool = deps.pool.clone();
            async move {
                cloudflare::find_cloudflare_project_ids_with_work(
                    &pool,
                    after,
                    SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
                    now,
                )
                .await
            }
        },
    )
    .await;

    Ok(count)
}

pub(super) async fn queue_every_page<F, Fut>(
    deps: &ReconcileDeps,
    source: &str,
    queued: &mut HashSet<Uuid>,
    only_due: bool,
    read_page: F,
) -> usize
where
    F: Fn(Option<Uuid>) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Uuid>, String>>,
{
    let mut after: Option<Uuid> = None;
    let mut count = 0usize;
    loop {
        let page = match read_page(after).await {
            Ok(p) => p,
            Err(err) => {
                tracing::error!(
                    source,
                    error = %err,
                    "SecurityBlocklistReconciler: could not read source to queue its projects; next minute reads again"
                );
                one_failed("blocklist sources", &err);
                return count;
            }
        };
        let fresh: Vec<String> = page
            .iter()
            .filter(|id| queued.insert(**id))
            .map(Uuid::to_string)
            .collect();
        if !fresh.is_empty() {
            let refs: Vec<&str> = fresh.iter().map(String::as_str).collect();
            count += queue_reconciles(
                Some(&deps.pool),
                Some(deps.cache.as_ref()),
                &refs,
                ReconcileOptions {
                    only_due,
                    delay: None,
                },
            )
            .await;
        }
        if (page.len() as i64) < SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE {
            return count;
        }
        after = page.last().copied();
    }
}

//! Per-project and per-destination blocklist reconciliation pass.

use super::storage::*;
use super::*;
use crate::security_cloud_waf::service::blocklist_mutex_key;
use crate::security_cloud_waf::types::{reason_frames, SecurityBlockReason};
use crate::security_data_hooks::security_block_timeline::{
    block_enforced_markdown, block_not_applied_markdown, write as write_timeline, TimelineLine,
    COLOR_ENFORCED, COLOR_NOT_APPLIED,
};
use crate::security_data_hooks::security_blocklist_jobs::{queue_reconciles, ReconcileOptions};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use types::{
    action_at, enforcement_confirmed_at, enforcement_state, find_blocks_held_back, held_item_key,
    is_block_for_destination, is_confirmed_before_block, plan_destination, retry_delay_ms,
    BlockRecord, DestinationAdapter, DestinationCapacity, DestinationError, DestinationPlan,
    EnforcementRow, HeldBackReason, HeldItem, PassResult, WriteResult,
    SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS, SECURITY_BLOCKLIST_LOCKED_RETRY,
    SECURITY_BLOCKLIST_LOCK_TIMEOUT, SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
    SECURITY_BLOCK_HELD_BACK_PREFIX,
};
use uuid::Uuid;

// ============================================================================
// Reconciling One Project (SecurityBlocklist:ReconcileProject)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DestinationOutcome {
    Done,
    Skipped,
    Failed,
    Locked,
}

#[derive(Debug, Clone)]
pub(super) struct RowTarget {
    pub(super) state: &'static str,
    pub(super) error: Option<String>,
    pub(super) error_reason: Option<SecurityBlockReason>,
    pub(super) provider_ref: Option<Option<String>>,
    pub(super) applied_at: Option<DateTime<Utc>>,
    pub(super) last_confirmed_at: Option<DateTime<Utc>>,
    pub(super) failed_attempts: i32,
    pub(super) retry_at: Option<DateTime<Utc>>,
}

/// Runs one full or due-only reconcile pass for `project_id`
/// (`SecurityBlocklistReconciler.reconcileProject`).
pub async fn reconcile_project(
    deps: &ReconcileDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
    only_due: bool,
) -> Result<PassResult, String> {
    let found = find_all_destinations(deps, project_id, now).await;
    let blocks = load_active_blocks(&deps.pool, project_id, now, deps.rows_per_page).await?;
    let active_ids: HashSet<Uuid> = blocks.iter().map(|b| b.id).collect();
    let active_vec: Vec<Uuid> = active_ids.iter().copied().collect();

    let rows =
        find_enforcements_for_reconcile(&deps.pool, project_id, &active_vec, deps.rows_per_page)
            .await?;
    let dest_confirmations = find_destination_confirmations(&deps.pool, project_id).await?;

    let ended_ids: Vec<Uuid> = rows
        .iter()
        .map(|r| r.security_block_id)
        .filter(|id| !active_ids.contains(id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let ended = load_blocks_by_ids(&deps.pool, project_id, &ended_ids).await?;

    let held_back: Option<HashMap<Uuid, HeldBackReason>> = if !found.destinations.is_empty()
        && !blocks.is_empty()
    {
        let check = deps.protected_addresses.feed_protection(project_id).await;
        if !check.is_readable {
            tracing::warn!(
                %project_id,
                "SecurityBlocklistReconciler: what project protects could not be read; held-back blocks stay so"
            );
        }
        find_blocks_held_back(&blocks, &check)
    } else {
        Some(HashMap::new())
    };

    let mut result = PassResult {
        destinations: found.destinations.len(),
        ..PassResult::default()
    };
    let mut is_any_locked = false;

    for destination in &found.destinations {
        let dest_blocks: Vec<BlockRecord> = blocks
            .iter()
            .filter(|b| is_block_for_destination(destination.enforces_on_every_machine(), b))
            .cloned()
            .collect();
        let dest_rows: Vec<EnforcementRow> = rows
            .iter()
            .filter(|r| r.destination_key == destination.key())
            .cloned()
            .collect();
        let dest_confirmed_at = dest_confirmations.get(destination.key()).copied();

        let outcome = match reconcile_destination(
            &DestinationReconcileInput {
                deps,
                project_id,
                destination: destination.as_ref(),
                blocks: &dest_blocks,
                ended: &ended,
                rows: &dest_rows,
                destination_confirmed_at: dest_confirmed_at,
                now,
                held_back: held_back.as_ref(),
                only_due,
            },
            &mut result,
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::warn!(
                    %project_id,
                    destination = destination.key(),
                    %error,
                    "SecurityBlocklistReconciler: destination reconcile failed; continuing with remaining destinations"
                );
                DestinationOutcome::Failed
            }
        };

        match outcome {
            DestinationOutcome::Done => {}
            DestinationOutcome::Skipped => result.skipped += 1,
            DestinationOutcome::Locked => {
                result.skipped += 1;
                is_any_locked = true;
            }
            DestinationOutcome::Failed => result.failed_destinations += 1,
        }
    }

    let gone_removed = settle_gone_destinations(&deps.pool, &found, &rows).await?;
    result.removed += gone_removed;

    // Provider-side teardown (e.g., Cloudflare blocking turned off with removal requested).
    if let Err(err) = cloudflare::settle_cloudflare(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
        deps.lock_cache.as_deref(),
        now,
        deps.fast_polling,
    )
    .await
    {
        tracing::warn!(
            %project_id,
            error = %err,
            "SecurityBlocklistReconciler: Cloudflare settle failed"
        );
    }

    if is_any_locked {
        let pid_str = project_id.to_string();
        let _ = queue_reconciles(
            Some(&deps.pool),
            Some(deps.cache.as_ref()),
            &[pid_str.as_str()],
            ReconcileOptions {
                only_due,
                delay: Some(SECURITY_BLOCKLIST_LOCKED_RETRY),
            },
        )
        .await;
    }

    Ok(result)
}

pub(super) struct DestinationReconcileInput<'a> {
    pub(super) deps: &'a ReconcileDeps,
    pub(super) project_id: Uuid,
    pub(super) destination: &'a dyn DestinationAdapter,
    pub(super) blocks: &'a [BlockRecord],
    pub(super) ended: &'a [BlockRecord],
    pub(super) rows: &'a [EnforcementRow],
    pub(super) destination_confirmed_at: Option<DateTime<Utc>>,
    pub(super) now: DateTime<Utc>,
    pub(super) held_back: Option<&'a HashMap<Uuid, HeldBackReason>>,
    pub(super) only_due: bool,
}

pub(super) struct DestinationContext<'a> {
    pub(super) deps: &'a ReconcileDeps,
    pub(super) project_id: Uuid,
    pub(super) destination: &'a dyn DestinationAdapter,
    pub(super) blocks: &'a [BlockRecord],
    pub(super) ended: &'a [BlockRecord],
    pub(super) rows_by_block: &'a HashMap<Uuid, EnforcementRow>,
    pub(super) now: DateTime<Utc>,
    pub(super) held_back: Option<&'a HashMap<Uuid, HeldBackReason>>,
}

pub(super) struct PassRecord<'a> {
    pub(super) plan: &'a DestinationPlan,
    pub(super) capacity: &'a DestinationCapacity,
    pub(super) confirmed: Option<&'a [HeldItem]>,
    pub(super) read_back_error: Option<&'a str>,
    pub(super) read_back_reason: Option<&'a SecurityBlockReason>,
    pub(super) applied: &'a [WriteResult],
    pub(super) removed: &'a [WriteResult],
    pub(super) ends_moved: &'a [WriteResult],
}

struct PassLookups<'a> {
    full_reason: String,
    active_keys: HashSet<String>,
    confirmed_by_key: HashMap<String, &'a HeldItem>,
    applied_by_key: HashMap<String, &'a WriteResult>,
    removed_by_key: HashMap<String, &'a WriteResult>,
    ends_moved_by_key: HashMap<String, &'a WriteResult>,
}

pub(super) async fn reconcile_destination(
    input: &DestinationReconcileInput<'_>,
    pass_result: &mut PassResult,
) -> Result<DestinationOutcome, String> {
    let DestinationReconcileInput {
        deps,
        project_id,
        destination,
        blocks,
        ended,
        rows,
        destination_confirmed_at,
        now,
        held_back,
        only_due,
    } = *input;
    let mut rows_by_block: HashMap<Uuid, EnforcementRow> = HashMap::new();
    for row in rows {
        rows_by_block.insert(row.security_block_id, row.clone());
    }
    let ended_with_rows: Vec<BlockRecord> = ended
        .iter()
        .filter(|b| {
            rows_by_block
                .get(&b.id)
                .is_some_and(|r| r.state != enforcement_state::REMOVED)
        })
        .cloned()
        .collect();

    let ctx = DestinationContext {
        deps,
        project_id,
        destination,
        blocks,
        ended: &ended_with_rows,
        rows_by_block: &rows_by_block,
        now,
        held_back,
    };

    if !is_destination_due(&ctx, destination_confirmed_at, only_due) {
        return Ok(DestinationOutcome::Skipped);
    }

    let lock_full_key = blocklist_mutex_key(destination.lock_key());
    let lock_token = Uuid::new_v4().to_string();
    if let Some(cache) = deps.lock_cache.as_deref() {
        match cache
            .set_if_absent(
                &lock_full_key,
                lock_token.clone(),
                SECURITY_BLOCKLIST_LOCK_TIMEOUT,
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(
                    destination = destination.key(),
                    "SecurityBlocklistReconciler: destination locked by another pass; will retry in 1 minute"
                );
                return Ok(DestinationOutcome::Locked);
            }
            Err(err) => {
                tracing::warn!(
                    destination = destination.key(),
                    error = %err,
                    "SecurityBlocklistReconciler: could not acquire lock; will retry in 1 minute"
                );
                return Ok(DestinationOutcome::Locked);
            }
        }
    }

    // Refresh this destination's enforcement rows once its lock is held so concurrent passes
    // never try to re-insert rows written by a pass that just ran ahead of this one.
    let active_ids: Vec<Uuid> = blocks.iter().map(|b| b.id).collect();
    let fresh_rows = find_enforcements_for_destination(
        &deps.pool,
        project_id,
        destination.key(),
        &active_ids,
        deps.rows_per_page,
    )
    .await;
    let outcome = match fresh_rows {
        Ok(fresh_rows) => {
            let mut locked_rows_by_block: HashMap<Uuid, EnforcementRow> = HashMap::new();
            for row in fresh_rows {
                locked_rows_by_block.insert(row.security_block_id, row);
            }
            let locked_ended_with_rows: Vec<BlockRecord> = ended
                .iter()
                .filter(|b| {
                    locked_rows_by_block
                        .get(&b.id)
                        .is_some_and(|r| r.state != enforcement_state::REMOVED)
                })
                .cloned()
                .collect();
            let locked_ctx = DestinationContext {
                deps,
                project_id,
                destination,
                blocks,
                ended: &locked_ended_with_rows,
                rows_by_block: &locked_rows_by_block,
                now,
                held_back,
            };
            reconcile_locked(&locked_ctx, pass_result).await
        }
        Err(err) => Err(err),
    };

    if let Some(cache) = deps.lock_cache.as_deref() {
        if let Err(err) = cache.delete_if_value(&lock_full_key, &lock_token).await {
            tracing::warn!(
                destination = destination.key(),
                error = %err,
                "SecurityBlocklistReconciler: could not release lock; it will expire automatically"
            );
        }
    }

    outcome
}

pub(super) fn is_destination_due(
    ctx: &DestinationContext<'_>,
    destination_confirmed_at: Option<DateTime<Utc>>,
    only_due: bool,
) -> bool {
    let DestinationContext {
        destination,
        blocks,
        ended,
        rows_by_block,
        now,
        held_back,
        ..
    } = *ctx;
    if destination.has_work_of_its_own(now) {
        return true;
    }

    let is_waiting = |row: &EnforcementRow| row.retry_at.is_some_and(|retry| retry > now);

    for block in blocks {
        let Some(row) = rows_by_block.get(&block.id) else {
            return true;
        };
        if row.state == enforcement_state::REMOVED {
            return true;
        }
        if is_waiting(row) {
            continue;
        }
        if !only_due
            || is_row_due(
                destination,
                row,
                destination_confirmed_at,
                held_back,
                block.id,
                now,
            )
        {
            return true;
        }
    }

    for block in ended {
        if let Some(row) = rows_by_block.get(&block.id) {
            if !is_waiting(row) {
                return true;
            }
        }
    }

    false
}

pub(super) fn is_row_due(
    destination: &dyn DestinationAdapter,
    row: &EnforcementRow,
    destination_confirmed_at: Option<DateTime<Utc>>,
    held_back: Option<&HashMap<Uuid, HeldBackReason>>,
    block_id: Uuid,
    now: DateTime<Utc>,
) -> bool {
    if row.retry_at.is_some() || destination.reads_back_from_oneuptime() {
        return true;
    }
    if matches!(
        row.state.as_str(),
        enforcement_state::PENDING | enforcement_state::REMOVING
    ) {
        return true;
    }
    if let Some(hb_map) = held_back {
        let is_hb = hb_map.contains_key(&block_id);
        let says_hb = row.state == enforcement_state::FAILED
            && row
                .error
                .as_deref()
                .unwrap_or("")
                .starts_with(SECURITY_BLOCK_HELD_BACK_PREFIX);
        if is_hb != says_hb {
            return true;
        }
    }
    if row.state != enforcement_state::APPLIED {
        return false;
    }
    let confirmed_at =
        enforcement_confirmed_at(&row.state, row.last_confirmed_at, destination_confirmed_at);
    confirmed_at.is_none_or(|at| {
        now.timestamp_millis() - at.timestamp_millis()
            >= SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS
    })
}

pub(super) async fn reconcile_locked(
    ctx: &DestinationContext<'_>,
    pass_result: &mut PassResult,
) -> Result<DestinationOutcome, String> {
    let DestinationContext {
        destination,
        blocks,
        rows_by_block,
        now,
        held_back,
        ..
    } = *ctx;
    if let Err(err) = destination.prepare().await {
        let msg = format!(
            "{} is not ready to hold blocks: {}",
            destination.name(),
            err.message
        );
        let reason = SecurityBlockReason::frame_failure(
            reason_frames::NOT_READY,
            destination.name(),
            err.reason,
        );
        record_destination_failure(ctx, &msg, reason.as_ref(), pass_result).await?;
        return Ok(DestinationOutcome::Failed);
    }

    let (capacity, held) = match async {
        let cap = destination.capacity().await?;
        let held = destination.read_back().await?;
        Ok::<(DestinationCapacity, Vec<HeldItem>), DestinationError>((cap, held))
    }
    .await
    {
        Ok(pair) => pair,
        Err(err) => {
            let msg = format!("Could not read {}: {}", destination.name(), err.message);
            let reason = SecurityBlockReason::frame_failure(
                reason_frames::COULD_NOT_READ,
                destination.name(),
                err.reason,
            );
            record_destination_failure(ctx, &msg, reason.as_ref(), pass_result).await?;
            return Ok(DestinationOutcome::Failed);
        }
    };

    let plan = plan_destination(
        destination,
        blocks,
        rows_by_block,
        &held,
        &capacity,
        now,
        held_back,
    );

    let mut applied = Vec::new();
    let mut removed = Vec::new();
    let mut ends_moved = Vec::new();

    let write_res: Result<(), DestinationError> = async {
        if destination.has_update() && (!plan.to_add.is_empty() || !plan.to_remove.is_empty()) {
            let (a, r) = destination.update(&plan.to_add, &plan.to_remove).await?;
            applied = a;
            removed = r;
        } else {
            if !plan.to_remove.is_empty() {
                removed = destination.remove(&plan.to_remove).await?;
            }
            if !plan.to_add.is_empty() {
                applied = destination.apply(&plan.to_add).await?;
            }
        }
        if !plan.to_move_end.is_empty() && destination.supports_move_ends() {
            ends_moved = destination.move_ends(&plan.to_move_end).await?;
        }
        Ok(())
    }
    .await;

    if let Err(err) = write_res {
        let msg = format!("Could not write to {}: {}", destination.name(), err.message);
        let reason = SecurityBlockReason::frame_failure(
            reason_frames::COULD_NOT_WRITE,
            destination.name(),
            err.reason,
        );
        record_destination_failure(ctx, &msg, reason.as_ref(), pass_result).await?;
        return Ok(DestinationOutcome::Failed);
    }

    let (confirmed, read_back_error, read_back_reason) =
        if !plan.to_add.is_empty() || !plan.to_remove.is_empty() || !plan.to_move_end.is_empty() {
            match destination.read_back().await {
                Ok(items) => (Some(items), None, None),
                Err(err) => {
                    let msg = format!(
                        "Could not read {} back: {}",
                        destination.name(),
                        err.message
                    );
                    let reason = SecurityBlockReason::frame_failure(
                        reason_frames::COULD_NOT_READ_BACK,
                        destination.name(),
                        err.reason,
                    );
                    (None, Some(msg), reason)
                }
            }
        } else {
            (Some(held), None, None)
        };

    record_pass(
        ctx,
        &PassRecord {
            plan: &plan,
            capacity: &capacity,
            confirmed: confirmed.as_deref(),
            read_back_error: read_back_error.as_deref(),
            read_back_reason: read_back_reason.as_ref(),
            applied: &applied,
            removed: &removed,
            ends_moved: &ends_moved,
        },
        pass_result,
    )
    .await?;

    Ok(DestinationOutcome::Done)
}

fn compute_active_block_target(
    ctx: &DestinationContext<'_>,
    pass: &PassRecord<'_>,
    lookups: &PassLookups<'_>,
    block: &BlockRecord,
    key: &str,
    row: Option<&EnforcementRow>,
) -> RowTarget {
    let destination = ctx.destination;
    let now = ctx.now;
    let plan = pass.plan;
    let capacity = pass.capacity;
    let confirmed = pass.confirmed;
    let read_back_error = pass.read_back_error;
    let read_back_reason = pass.read_back_reason;
    let full_reason = lookups.full_reason.as_str();
    let confirmed_by_key = &lookups.confirmed_by_key;
    let applied_by_key = &lookups.applied_by_key;
    let ends_moved_by_key = &lookups.ends_moved_by_key;
    if let Some(hb) = plan.held_back.get(&block.id) {
        RowTarget {
            state: enforcement_state::FAILED,
            error: Some(hb.error.clone()),
            error_reason: hb.reason.clone(),
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: 0,
            retry_at: None,
        }
    } else if let Some(reason) = plan.unsupported.get(&block.id) {
        RowTarget {
            state: enforcement_state::FAILED,
            error: Some(format!("Not applied: {reason}")),
            error_reason: SecurityBlockReason::frame(
                reason_frames::NOT_APPLIED,
                plan.unsupported_sentences.get(&block.id).cloned(),
            ),
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: 0,
            retry_at: None,
        }
    } else if plan.overflow.contains(&block.id) {
        RowTarget {
            state: enforcement_state::FAILED,
            error: Some(format!("Not applied: {full_reason}")),
            error_reason: SecurityBlockReason::frame(
                reason_frames::NOT_APPLIED,
                capacity.full_sentence.clone(),
            ),
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: 0,
            retry_at: None,
        }
    } else if let Some(item) = confirmed_by_key
        .get(key)
        .copied()
        .filter(|it| !is_confirmed_before_block(it.confirmed_at, block.created_at))
    {
        let prov_ref = item
            .provider_ref
            .clone()
            .or_else(|| applied_by_key.get(key).and_then(|r| r.provider_ref.clone()))
            .or_else(|| row.and_then(|r| r.provider_ref.clone()));
        let update_err = ends_moved_by_key.get(key).filter(|u| !u.is_done).map(|u| {
            format!(
                "Its end at {} was not moved: {}",
                destination.name(),
                u.error
                    .as_deref()
                    .unwrap_or(&format!("{} refused it", destination.name()))
            )
        });
        if let Some(not_in_force) = &item.not_in_force_reason {
            RowTarget {
                state: enforcement_state::FAILED,
                error: Some(not_in_force.clone()),
                error_reason: item.not_in_force_sentence.clone(),
                provider_ref: Some(prov_ref),
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: 0,
                retry_at: None,
            }
        } else if item.is_propagating {
            RowTarget {
                state: enforcement_state::PENDING,
                error: update_err,
                error_reason: None,
                provider_ref: Some(prov_ref),
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: 0,
                retry_at: None,
            }
        } else {
            let conf_at = item.confirmed_at.unwrap_or(now);
            let app_at = row.and_then(|r| r.applied_at).unwrap_or(conf_at);
            RowTarget {
                state: enforcement_state::APPLIED,
                error: update_err,
                error_reason: None,
                provider_ref: Some(prov_ref),
                applied_at: Some(app_at),
                last_confirmed_at: Some(conf_at),
                failed_attempts: 0,
                retry_at: None,
            }
        }
    } else if let Some(app_res) = applied_by_key.get(key).filter(|r| !r.is_done) {
        let attempts = row.map_or(0, |r| r.failed_attempts) + 1;
        RowTarget {
            state: enforcement_state::FAILED,
            error: Some(format!(
                "Not applied: {}",
                app_res
                    .error
                    .as_deref()
                    .unwrap_or(&format!("{} refused it", destination.name()))
            )),
            error_reason: SecurityBlockReason::frame(
                reason_frames::NOT_APPLIED,
                app_res.error_sentence.clone(),
            ),
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: attempts,
            retry_at: Some(now + ChronoDuration::milliseconds(retry_delay_ms(attempts))),
        }
    } else if confirmed.is_none() {
        let attempts = row.map_or(0, |r| r.failed_attempts) + 1;
        let state = if row.is_some_and(|r| r.state == enforcement_state::APPLIED) {
            enforcement_state::APPLIED
        } else {
            enforcement_state::PENDING
        };
        RowTarget {
            state,
            error: read_back_error.map(str::to_string),
            error_reason: read_back_reason.cloned(),
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: attempts,
            retry_at: Some(now + ChronoDuration::milliseconds(retry_delay_ms(attempts))),
        }
    } else {
        RowTarget {
            state: enforcement_state::PENDING,
            error: None,
            error_reason: None,
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: 0,
            retry_at: None,
        }
    }
}

fn compute_ended_block_target(
    ctx: &DestinationContext<'_>,
    pass: &PassRecord<'_>,
    lookups: &PassLookups<'_>,
    key: &str,
    row: &EnforcementRow,
    pass_result: &mut PassResult,
) -> RowTarget {
    let destination = ctx.destination;
    let now = ctx.now;
    let active_keys = &lookups.active_keys;
    let confirmed = pass.confirmed;
    let confirmed_by_key = &lookups.confirmed_by_key;
    let removed_by_key = &lookups.removed_by_key;
    let read_back_error = pass.read_back_error;
    let read_back_reason = pass.read_back_reason;
    if active_keys.contains(key) || (confirmed.is_some() && !confirmed_by_key.contains_key(key)) {
        pass_result.removed += 1;
        return RowTarget {
            state: enforcement_state::REMOVED,
            error: None,
            error_reason: None,
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: 0,
            retry_at: None,
        };
    }

    let removal = removed_by_key.get(key).copied();
    let failed = confirmed.is_none() || removal.is_some_and(|r| !r.is_done);
    let attempts = if failed { row.failed_attempts + 1 } else { 0 };
    if failed {
        pass_result.failed += 1;
    } else {
        pass_result.pending += 1;
    }
    let (error, error_reason) = if confirmed.is_none() {
        (
            read_back_error.map(str::to_string),
            read_back_reason.cloned(),
        )
    } else if let Some(rem) = removal.filter(|r| !r.is_done) {
        (
            Some(format!(
                "Not removed: {}",
                rem.error
                    .as_deref()
                    .unwrap_or(&format!("{} refused it", destination.name()))
            )),
            SecurityBlockReason::frame(reason_frames::NOT_REMOVED, rem.error_sentence.clone()),
        )
    } else {
        (None, None)
    };
    RowTarget {
        state: enforcement_state::REMOVING,
        error,
        error_reason,
        provider_ref: None,
        applied_at: None,
        last_confirmed_at: None,
        failed_attempts: attempts,
        retry_at: failed.then(|| now + ChronoDuration::milliseconds(retry_delay_ms(attempts))),
    }
}

pub(super) async fn record_pass(
    ctx: &DestinationContext<'_>,
    pass: &PassRecord<'_>,
    pass_result: &mut PassResult,
) -> Result<(), String> {
    let DestinationContext {
        deps,
        project_id,
        destination,
        blocks,
        ended,
        rows_by_block,
        ..
    } = *ctx;
    let PassRecord {
        plan,
        capacity,
        confirmed,
        applied,
        removed,
        ends_moved,
        ..
    } = *pass;
    let can_challenge = destination.can_challenge();
    let block_key = |block: &BlockRecord| -> String {
        let act = action_at(
            block.action,
            block.challenge_falls_back_to_block,
            can_challenge,
        );
        held_item_key(&block.value, act.as_str())
    };

    let lookups = PassLookups {
        full_reason: capacity.full_reason.clone().unwrap_or_else(|| {
            format!(
                "{} is full ({})",
                destination.name(),
                capacity.limit.unwrap_or(0)
            )
        }),
        active_keys: blocks
            .iter()
            .filter(|b| !plan.held_back.contains_key(&b.id))
            .map(&block_key)
            .collect(),
        confirmed_by_key: confirmed
            .unwrap_or(&[])
            .iter()
            .map(|item| (held_item_key(&item.value, &item.action), item))
            .collect(),
        applied_by_key: applied
            .iter()
            .map(|r| (held_item_key(&r.value, &r.action), r))
            .collect(),
        removed_by_key: removed
            .iter()
            .map(|r| (held_item_key(&r.value, &r.action), r))
            .collect(),
        ends_moved_by_key: ends_moved
            .iter()
            .map(|r| (held_item_key(&r.value, &r.action), r))
            .collect(),
    };

    let mut confirmations_by_time: HashMap<i64, Vec<Uuid>> = HashMap::new();
    let mut confirmed_ids: Vec<Uuid> = Vec::new();
    let mut min_confirmed_at: Option<DateTime<Utc>> = None;

    for block in blocks {
        if plan.waiting.contains(&block.id) {
            continue;
        }
        let key = block_key(block);
        let row = rows_by_block.get(&block.id);

        let target = compute_active_block_target(ctx, pass, &lookups, block, &key, row);

        match target.state {
            enforcement_state::APPLIED => pass_result.applied += 1,
            enforcement_state::PENDING => pass_result.pending += 1,
            enforcement_state::FAILED => pass_result.failed += 1,
            _ => {}
        }

        let row_id = write_row(ctx, block, row, &target, Some(&mut confirmations_by_time)).await?;

        if let (Some(rid), Some(conf_at)) = (row_id, target.last_confirmed_at) {
            if target.state == enforcement_state::APPLIED {
                confirmed_ids.push(rid);
                if min_confirmed_at.is_none_or(|prev| conf_at < prev) {
                    min_confirmed_at = Some(conf_at);
                }
            }
        }
    }

    for block in ended {
        let Some(row) = rows_by_block.get(&block.id) else {
            continue;
        };
        let key = block_key(block);
        let target = compute_ended_block_target(ctx, pass, &lookups, &key, row, pass_result);

        let _ = write_row(
            ctx,
            block,
            Some(row),
            &target,
            Some(&mut confirmations_by_time),
        )
        .await?;
    }

    for (ms, ids) in confirmations_by_time {
        if let Some(dt) = DateTime::<Utc>::from_timestamp_millis(ms) {
            confirm_by_ids(&deps.pool, &ids, dt).await?;
        }
    }

    if let (Some(_), Some(conf_at)) = (confirmed, min_confirmed_at) {
        if !confirmed_ids.is_empty() {
            confirm_destination(
                &deps.pool,
                project_id,
                destination.key(),
                &confirmed_ids,
                conf_at,
                SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS,
            )
            .await?;
        }
    }

    Ok(())
}

pub(super) async fn record_destination_failure(
    ctx: &DestinationContext<'_>,
    error: &str,
    error_reason: Option<&SecurityBlockReason>,
    pass_result: &mut PassResult,
) -> Result<(), String> {
    let DestinationContext {
        blocks,
        ended,
        rows_by_block,
        now,
        ..
    } = *ctx;
    tracing::warn!("SecurityBlocklistReconciler: {error}");

    for (is_ended, block) in blocks
        .iter()
        .map(|b| (false, b))
        .chain(ended.iter().map(|b| (true, b)))
    {
        let row = rows_by_block.get(&block.id);
        if is_ended && row.is_none() {
            continue;
        }
        let attempts = row.map_or(0, |r| r.failed_attempts) + 1;
        let state = if is_ended {
            enforcement_state::REMOVING
        } else {
            match row.map(|r| r.state.as_str()) {
                Some(enforcement_state::APPLIED) => enforcement_state::APPLIED,
                Some(enforcement_state::FAILED) => enforcement_state::FAILED,
                Some(enforcement_state::REMOVING) => enforcement_state::REMOVING,
                _ => enforcement_state::PENDING,
            }
        };
        pass_result.failed += 1;
        let target = RowTarget {
            state,
            error: Some(error.to_string()),
            error_reason: error_reason.cloned(),
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: attempts,
            retry_at: Some(now + ChronoDuration::milliseconds(retry_delay_ms(attempts))),
        };
        let _ = write_row(ctx, block, row, &target, None).await?;
    }
    Ok(())
}

pub(super) async fn settle_gone_destinations(
    pool: &PgPool,
    found: &DestinationsFound,
    rows: &[EnforcementRow],
) -> Result<u64, String> {
    let active_keys: HashSet<&str> = found.destinations.iter().map(|d| d.key()).collect();
    let unlisted: HashSet<&str> = found.failed_providers.iter().copied().collect();
    let mut removed_count = 0_u64;

    for row in rows {
        if row.destination_key.is_empty()
            || active_keys.contains(row.destination_key.as_str())
            || unlisted.contains(row.provider.as_str())
            || row.state == enforcement_state::REMOVED
        {
            continue;
        }
        let label = if row.destination_name.is_empty() {
            "The destination"
        } else {
            row.destination_name.as_str()
        };
        let error = format!("{label} no longer enforces the blocklist.");
        let reason_json = (!row.destination_name.is_empty()).then(|| {
            SecurityBlockReason::with_values(
                reason_frames::NO_LONGER_ENFORCES,
                [("destination", row.destination_name.as_str())],
            )
            .to_json()
        });
        sqlx::query(
            r#"UPDATE "SecurityBlockEnforcement"
               SET "state" = 'Removed',
                   "error" = $1,
                   "errorReason" = $2,
                   "retryAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $3"#,
        )
        .bind(&error)
        .bind(reason_json)
        .bind(row.id)
        .execute(pool)
        .await
        .map_err(|e| format!("Failed to settle gone destination enforcement: {e}"))?;
        removed_count += 1;
    }
    Ok(removed_count)
}

pub(super) async fn write_row(
    ctx: &DestinationContext<'_>,
    block: &BlockRecord,
    row: Option<&EnforcementRow>,
    target: &RowTarget,
    confirmations: Option<&mut HashMap<i64, Vec<Uuid>>>,
) -> Result<Option<Uuid>, String> {
    let DestinationContext {
        deps,
        project_id,
        destination,
        now,
        ..
    } = *ctx;
    let trimmed_error: Option<String> = target
        .error
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect());
    let reason_json: Option<Value> = target
        .error_reason
        .as_ref()
        .map(SecurityBlockReason::to_json);
    let dest_name: String = destination.name().chars().take(100).collect();

    let row_id = if let Some(existing) = row {
        let mut state_changed = existing.state != target.state;
        let err_changed = existing.error.as_deref() != trimmed_error.as_deref();
        let reason_changed = existing.error_reason != reason_json;
        let next_pref: Option<String> = match &target.provider_ref {
            Some(opt) => opt
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(100).collect()),
            None => existing.provider_ref.clone(),
        };
        let pref_changed = target.provider_ref.is_some() && existing.provider_ref != next_pref;
        let next_applied_at = match target.applied_at {
            Some(dt) => Some(dt),
            None => existing.applied_at,
        };
        let applied_changed = target.applied_at.is_some() && existing.applied_at != next_applied_at;
        let attempts_changed = existing.failed_attempts != target.failed_attempts;
        let retry_changed = existing.retry_at != target.retry_at;

        let non_confirm_changed = state_changed
            || err_changed
            || reason_changed
            || pref_changed
            || applied_changed
            || attempts_changed
            || retry_changed;

        let confirm_changed = if let Some(conf_at) = target.last_confirmed_at {
            state_changed
                || existing.last_confirmed_at.is_none()
                || (non_confirm_changed
                    && existing.last_confirmed_at.is_some_and(|prev| {
                        conf_at.timestamp_millis() - prev.timestamp_millis()
                            >= SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS
                    }))
        } else {
            false
        };

        if !non_confirm_changed && confirm_changed {
            if let (Some(conf_map), Some(conf_at)) = (confirmations, target.last_confirmed_at) {
                conf_map
                    .entry(conf_at.timestamp_millis())
                    .or_default()
                    .push(existing.id);
            } else if let Some(conf_at) = target.last_confirmed_at {
                confirm_by_ids(&deps.pool, &[existing.id], conf_at).await?;
            }
        } else if non_confirm_changed {
            let next_last_confirmed = if confirm_changed {
                target.last_confirmed_at
            } else {
                existing.last_confirmed_at
            };
            sqlx::query(
                r#"UPDATE "SecurityBlockEnforcement"
                   SET "state" = $1,
                       "error" = $2,
                       "errorReason" = $3,
                       "providerRef" = $4,
                       "appliedAt" = $5,
                       "lastConfirmedAt" = $6,
                       "failedAttempts" = $7,
                       "retryAt" = $8,
                       "updatedAt" = NOW()
                   WHERE "_id" = $9"#,
            )
            .bind(target.state)
            .bind(trimmed_error.as_deref())
            .bind(&reason_json)
            .bind(next_pref.as_deref())
            .bind(next_applied_at)
            .bind(next_last_confirmed)
            .bind(target.failed_attempts)
            .bind(target.retry_at)
            .bind(existing.id)
            .execute(&deps.pool)
            .await
            .map_err(|e| format!("Failed to update SecurityBlockEnforcement: {e}"))?;
        }
        let _ = &mut state_changed;
        Some(existing.id)
    } else {
        let new_id = Uuid::new_v4();
        let pref: Option<String> = target
            .provider_ref
            .as_ref()
            .and_then(|opt| opt.as_deref())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(100).collect());
        let written_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "SecurityBlockEnforcement" (
                   "_id", "projectId", "securityBlockId", "destinationKey", "destinationName",
                   "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                   "providerRef", "error", "errorReason", "failedAttempts", "retryAt",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15,
                   1, 'System', NOW(), NOW()
               )
               ON CONFLICT ("securityBlockId", "destinationKey") WHERE "deletedAt" IS NULL
               DO UPDATE SET
                   "destinationName" = EXCLUDED."destinationName",
                   "state" = EXCLUDED."state",
                   "appliedAt" = COALESCE(EXCLUDED."appliedAt", "SecurityBlockEnforcement"."appliedAt"),
                   "lastConfirmedAt" = COALESCE(EXCLUDED."lastConfirmedAt", "SecurityBlockEnforcement"."lastConfirmedAt"),
                   "providerRef" = COALESCE(EXCLUDED."providerRef", "SecurityBlockEnforcement"."providerRef"),
                   "error" = EXCLUDED."error",
                   "errorReason" = EXCLUDED."errorReason",
                   "failedAttempts" = EXCLUDED."failedAttempts",
                   "retryAt" = EXCLUDED."retryAt",
                   "version" = "SecurityBlockEnforcement"."version" + 1,
                   "updatedAt" = NOW()
               RETURNING "_id""#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(block.id)
        .bind(destination.key())
        .bind(&dest_name)
        .bind(destination.provider())
        .bind(destination.connection_id())
        .bind(target.state)
        .bind(target.applied_at)
        .bind(target.last_confirmed_at)
        .bind(pref.as_deref())
        .bind(trimmed_error.as_deref())
        .bind(&reason_json)
        .bind(target.failed_attempts)
        .bind(target.retry_at)
        .fetch_one(&deps.pool)
        .await
        .map_err(|e| format!("Failed to upsert SecurityBlockEnforcement: {e}"))?;
        Some(written_id)
    };

    // Write once to the case timeline when a destination first holds or first fails a block.
    let was_applied = row.is_some_and(|r| r.state == enforcement_state::APPLIED);
    let was_failed = row.is_some_and(|r| r.state == enforcement_state::FAILED);
    let had_applied_at = row.is_some_and(|r| r.applied_at.is_some());

    if let Some(case_id) = block.security_case_id {
        let pid_str = project_id.to_string();
        let cid_str = case_id.to_string();
        if target.state == enforcement_state::APPLIED && !was_applied && !had_applied_at {
            let markdown = block_enforced_markdown(&block.value, destination.name());
            write_timeline(
                deps.service.as_ref(),
                Some(&deps.pool),
                &TimelineLine {
                    project_id: &pid_str,
                    security_case_id: Some(&cid_str),
                    markdown: &markdown,
                    color: COLOR_ENFORCED,
                    user_id: None,
                    posted_at: Some(now),
                },
            )
            .await;
        } else if target.state == enforcement_state::FAILED
            && !was_failed
            && block.state == "Active"
        {
            let markdown = block_not_applied_markdown(
                &block.value,
                destination.name(),
                target.error.as_deref().unwrap_or(""),
            );
            write_timeline(
                deps.service.as_ref(),
                Some(&deps.pool),
                &TimelineLine {
                    project_id: &pid_str,
                    security_case_id: Some(&cid_str),
                    markdown: &markdown,
                    color: COLOR_NOT_APPLIED,
                    user_id: None,
                    posted_at: Some(now),
                },
            )
            .await;
        }
    }

    Ok(row_id)
}

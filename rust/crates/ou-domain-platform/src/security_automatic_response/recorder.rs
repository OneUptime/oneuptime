//! What a policy's block came to (Node's
//! `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseRecorder.ts`): the block its
//! one-step run made, or why it could not be made, on the policy's record; and once the block
//! takes hold at an edge - when the step made it, if it holds at once, or when the reconciler
//! first confirms it (every minute) - its time to block, from the address's first request to the
//! edge holding it, on the record and on the case, and the case's line:
//!
//! "OneUptime challenged `35.205.11.131` at Cloudflare for 1 hour (Scanners policy), 41 seconds
//! after its first request."
//!
//! The line is written once: the record's `appliedAt` is set compare-and-set, so of the step and a
//! sweep at the same moment only one writes it. A record whose block was never made within half
//! an hour - its run failed before the step, or was lost - is failed, with the run's words.

use super::markdown::{blocked_markdown, BlockedLine};
use super::policy::{BlockDuration, ACTED_OUTCOMES, ACTION_BLOCK, ACTION_CHALLENGE};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use chrono::{DateTime, Duration, Utc};
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// How far back the sweep looks for a block still to take hold
/// (`SECURITY_AUTOMATIC_RESPONSE_HOLD_LOOKBACK_IN_MS`).
pub const HOLD_LOOKBACK_HOURS: i64 = 24;

/// How long a block may take to be made before its record is failed
/// (`SECURITY_AUTOMATIC_RESPONSE_BLOCK_MADE_WITHIN_MS`).
pub const BLOCK_MADE_WITHIN_MINUTES: i64 = 30;

/// How many records one statement reads (`SECURITY_AUTOMATIC_RESPONSE_SWEEP_LIMIT`). A sweep goes
/// on until none is left.
pub const RECORDS_PER_PAGE: i64 = 500;

/// The records a sweep has something to do for, of which `$1` are the outcomes that block, `$2` is
/// how far back it looks and `$3` when a block had to be made: those whose block holds somewhere,
/// and those whose block was never made. A block that holds nowhere yet is not among them, so it
/// stands in front of no other. `$4` and `$5` are the last record of the page before.
const TO_SETTLE: &str = r#"
    a."isTrialRun" = FALSE AND a."outcome" = ANY($1) AND a."appliedAt" IS NULL
    AND a."createdAt" >= $2 AND a."deletedAt" IS NULL
    AND ((a."securityBlockId" IS NULL AND a."createdAt" <= $3)
         OR EXISTS (SELECT 1 FROM "SecurityBlockEnforcement" e
                    JOIN "SecurityBlock" b ON b."_id" = e."securityBlockId" AND b."deletedAt" IS NULL
                    WHERE e."securityBlockId" = a."securityBlockId" AND e."projectId" = a."projectId"
                      AND e."state" = 'Applied' AND e."deletedAt" IS NULL))
    AND ($4::timestamptz IS NULL OR (a."createdAt", a."_id") > ($4, $5::uuid))"#;

/// A block a destination holds (`SecurityBlockEnforcementState.Applied`).
const APPLIED: &str = "Applied";

const GREEN_500: &str = "#22c55e";

/// Where a block took hold, and whether it holds a challenge as a block there
/// (`SecurityAutomaticResponseHeldAt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldAt {
    /// The destination's name.
    pub name: String,
    /// It cannot challenge, so it holds the policy's challenge as a block.
    pub held_as_block: bool,
}

/// A block's row at one destination, as the hold reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementRow {
    /// The block.
    pub block_id: Uuid,
    /// Which destination.
    pub destination_key: String,
    /// As people read it.
    pub destination_name: String,
    /// `Applied`, `Pending`...
    pub state: String,
    /// When it took hold.
    pub applied_at: Option<DateTime<Utc>>,
    /// When it was last seen holding.
    pub last_confirmed_at: Option<DateTime<Utc>>,
}

/// When a block first took hold, and where: the destinations that hold it, the earliest of their
/// times; `None` while none does (`readSecurityBlockHold`).
pub fn read_hold(
    rows: &[&EnforcementRow],
    can_challenge: &dyn Fn(&str) -> bool,
    is_fallback_challenge: bool,
    now: DateTime<Utc>,
) -> Option<(DateTime<Utc>, Vec<HeldAt>)> {
    let mut applied_at: Option<DateTime<Utc>> = None;
    let mut held_at: Vec<HeldAt> = Vec::new();
    for row in rows.iter().filter(|row| row.state == APPLIED) {
        let time = row.applied_at.or(row.last_confirmed_at).unwrap_or(now);
        if applied_at.is_none_or(|earliest| time < earliest) {
            applied_at = Some(time);
        }
        let name = row.destination_name.trim();
        if !name.is_empty() && !held_at.iter().any(|held| held.name == name) {
            held_at.push(HeldAt {
                name: name.to_string(),
                held_as_block: is_fallback_challenge && !can_challenge(&row.destination_key),
            });
        }
    }
    applied_at.map(|at| (at, held_at))
}

/// Seconds from the first request to the block taking hold; `None` when the first request is not
/// known (`getTimeToBlockInSeconds`).
pub fn time_to_block_in_seconds(
    first_request_at: Option<DateTime<Utc>>,
    applied_at: DateTime<Utc>,
) -> Option<i64> {
    let first = first_request_at?;
    let millis = (applied_at - first).num_milliseconds();
    // Seconds, rounded as `Math.round` rounds them, never below none.
    Some(((millis as f64 / 1000.0) + 0.5).floor().max(0.0) as i64)
}

/// A policy's live block, as the sweep reads it.
#[derive(Debug, Clone)]
struct LiveAction {
    id: Uuid,
    project_id: Uuid,
    case_id: Option<Uuid>,
    policy_name: Option<String>,
    value: String,
    duration: Option<String>,
    prior_block_count: Option<i32>,
    first_request_at: Option<DateTime<Utc>>,
    block_id: Option<Uuid>,
    run_id: Option<Uuid>,
    created_at: DateTime<Utc>,
}

/// The columns of a record that [`read_live_action`] reads, of `"SecurityAutomaticResponseAction"` as `a`.
const LIVE_ACTION_COLUMNS: &str = r#"a."_id", a."projectId", a."securityCaseId", a."policyName",
    a."value", a."duration", a."priorBlockCount", a."firstRequestAt", a."securityBlockId",
    a."securityPlaybookRunId", a."createdAt""#;

fn read_live_action(row: &PgRow) -> Result<LiveAction, sqlx::Error> {
    Ok(LiveAction {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        case_id: row.try_get("securityCaseId")?,
        policy_name: row.try_get("policyName")?,
        value: row
            .try_get::<Option<String>, _>("value")?
            .unwrap_or_default(),
        duration: row.try_get("duration")?,
        prior_block_count: row.try_get("priorBlockCount")?,
        first_request_at: row.try_get("firstRequestAt")?,
        block_id: row.try_get("securityBlockId")?,
        run_id: row.try_get("securityPlaybookRunId")?,
        created_at: row.try_get("createdAt")?,
    })
}

/// What a policy's block step did for one address (`SecurityAutomaticResponseRecorder.recordBlockStep`).
#[derive(Debug, Clone)]
pub struct BlockStepRecord<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The one-step run.
    pub run_id: Uuid,
    /// The automatic response policy.
    pub policy_id: Uuid,
    /// The case.
    pub security_case_id: Uuid,
    /// The address value.
    pub value: &'a str,
    /// The block made, if one was created.
    pub block_id: Option<Uuid>,
    /// When the block was created, if known.
    pub block_created_at: Option<DateTime<Utc>>,
    /// Failure detail when no block was made (and not already blocked).
    pub failure: Option<&'a str>,
}

/// What a policy's block step did for one address: records the block it made or why it failed,
/// and when the block already holds somewhere, stamps its time to block and writes the case's
/// line. Returns whether it wrote the line. Never fails.
pub async fn record_block_step(
    deps: &ExecutorDeps,
    record: &BlockStepRecord<'_>,
    now: DateTime<Utc>,
) -> bool {
    match record_block_step_inner(deps, record, now).await {
        Ok(written) => written,
        Err(error) => {
            tracing::error!(
                policy_id = %record.policy_id,
                value = record.value,
                %error,
                "SecurityAutomaticResponseRecorder: could not record what policy's block came to"
            );
            false
        }
    }
}

async fn find_action_of_step(
    pool: &PgPool,
    run_id: Uuid,
    policy_id: Uuid,
    value: &str,
) -> Result<Option<LiveAction>, String> {
    let by_run = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {LIVE_ACTION_COLUMNS}
           FROM "SecurityAutomaticResponseAction" a
           WHERE a."securityPlaybookRunId" = $1 AND a."value" = $2 AND a."deletedAt" IS NULL
           LIMIT 1"#,
    )))
    .bind(run_id)
    .bind(value)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    if let Some(row) = by_run {
        return read_live_action(&row)
            .map(Some)
            .map_err(|error| error.to_string());
    }
    let acted: Vec<String> = ACTED_OUTCOMES
        .iter()
        .map(|outcome| (*outcome).to_string())
        .collect();
    let by_policy = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {LIVE_ACTION_COLUMNS}
           FROM "SecurityAutomaticResponseAction" a
           WHERE a."securityAutomaticResponsePolicyId" = $1 AND a."value" = $2
             AND a."isTrialRun" = FALSE AND a."outcome" = ANY($3)
             AND a."securityBlockId" IS NULL AND a."deletedAt" IS NULL
           ORDER BY a."createdAt" DESC
           LIMIT 1"#,
    )))
    .bind(policy_id)
    .bind(value)
    .bind(&acted)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    match by_policy {
        Some(row) => read_live_action(&row)
            .map(Some)
            .map_err(|error| error.to_string()),
        None => Ok(None),
    }
}

async fn record_block_step_inner(
    deps: &ExecutorDeps,
    record: &BlockStepRecord<'_>,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let Some(mut action) =
        find_action_of_step(&deps.pool, record.run_id, record.policy_id, record.value).await?
    else {
        return Ok(false);
    };
    let Some(block_id) = record.block_id else {
        if let Some(failure) = record.failure.filter(|f| !f.is_empty()) {
            sqlx::query(
                r#"UPDATE "SecurityAutomaticResponseAction"
                   SET "outcome" = 'Failed', "detail" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(action.id)
            .bind(failure)
            .execute(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
        }
        return Ok(false);
    };
    let blocked_at = record.block_created_at.unwrap_or(now);
    sqlx::query(
        r#"UPDATE "SecurityAutomaticResponseAction"
           SET "securityBlockId" = $2, "blockedAt" = $3, "securityPlaybookRunId" = $4,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(action.id)
    .bind(block_id)
    .bind(blocked_at)
    .bind(record.run_id)
    .execute(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    action.block_id = Some(block_id);
    if action.case_id.is_none() {
        action.case_id = Some(record.security_case_id);
    }
    let written = record_if_held(deps, record.project_id, &[action], now).await?;
    Ok(written > 0)
}

/// What one sweep did ([`record_blocks_taking_hold`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HoldSweep {
    /// How many blocks took hold.
    pub held: u64,
    /// How many records its time did not reach. The next sweep goes on with them.
    pub left: u64,
}

/// Every minute: the policies' blocks that took hold since, said on their cases with their time
/// to block; and the records whose block was never made, failed with why. All of them, a page of
/// `per_page` at a time; past its deadline the sweep stops, and the next one goes on
/// (`SecurityAutomaticResponseRecorder.recordBlocksTakingHold`).
///
/// # Errors
///
/// The records cannot be read.
pub async fn record_blocks_taking_hold(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
    per_page: i64,
) -> Result<HoldSweep, String> {
    let acted: Vec<String> = ACTED_OUTCOMES
        .iter()
        .map(|outcome| (*outcome).to_string())
        .collect();
    let since = now - Duration::hours(HOLD_LOOKBACK_HOURS);
    let made_by = now - Duration::minutes(BLOCK_MADE_WITHIN_MINUTES);
    let mut sweep = HoldSweep::default();
    let mut after: Option<(DateTime<Utc>, Uuid)> = None;
    loop {
        let (after_time, after_id) = after.unzip();
        if deadline.has_passed() {
            let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT COUNT(*) FROM "SecurityAutomaticResponseAction" a WHERE {TO_SETTLE}"#
            )))
            .bind(&acted)
            .bind(since)
            .bind(made_by)
            .bind(after_time)
            .bind(after_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
            sweep.left = left.unsigned_abs();
            if sweep.left > 0 {
                tracing::warn!(left, "SecurityAutomaticResponseRecorder: the time of this sweep is over; its next run goes on with the automatic response records that are left");
            }
            return Ok(sweep);
        }
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {LIVE_ACTION_COLUMNS} FROM "SecurityAutomaticResponseAction" a
               WHERE {TO_SETTLE}
               ORDER BY a."createdAt" ASC, a."_id" ASC
               LIMIT $6"#
        )))
        .bind(&acted)
        .bind(since)
        .bind(made_by)
        .bind(after_time)
        .bind(after_id)
        .bind(per_page)
        .fetch_all(&deps.pool)
        .await
        .map_err(|error| error.to_string())?;
        let page: Vec<LiveAction> = rows
            .iter()
            .map(read_live_action)
            .collect::<Result<_, _>>()
            .map_err(|error| error.to_string())?;
        let is_last = (page.len() as i64) < per_page;
        after = page.last().map(|action| (action.created_at, action.id));
        sweep.held += settle_records(deps, page, now).await;
        if is_last {
            return Ok(sweep);
        }
    }
}

/// One page of [`record_blocks_taking_hold`], project by project: how many blocks took hold. A
/// record, or a project, that fails holds up no other.
async fn settle_records(deps: &ExecutorDeps, page: Vec<LiveAction>, now: DateTime<Utc>) -> u64 {
    let mut by_project: BTreeMap<Uuid, Vec<LiveAction>> = BTreeMap::new();
    for action in page {
        if action.block_id.is_none() {
            if let Err(error) = fail_if_never_made(&deps.pool, &action, now).await {
                tracing::error!(action = %action.id, %error, "SecurityAutomaticResponseRecorder: could not settle the automatic response record");
                one_failed("automatic response records", &error);
            }
            continue;
        }
        by_project
            .entry(action.project_id)
            .or_default()
            .push(action);
    }
    let mut held = 0;
    for (project_id, actions) in by_project {
        match record_if_held(deps, project_id, &actions, now).await {
            Ok(count) => held += count,
            Err(error) => {
                tracing::error!(%project_id, %error, "SecurityAutomaticResponseRecorder: could not read where the project's automatic blocks hold");
                one_failed("projects", &error);
            }
        }
    }
    held
}

/// A record whose block was never made within half an hour - its run failed before the step, or
/// was lost - is failed, with the run's words (`failIfNeverMade`).
async fn fail_if_never_made(
    pool: &PgPool,
    action: &LiveAction,
    now: DateTime<Utc>,
) -> Result<(), String> {
    if now - action.created_at < Duration::minutes(BLOCK_MADE_WITHIN_MINUTES) {
        return Ok(());
    }
    let mut detail = "The block was never made.".to_string();
    if let Some(run_id) = action.run_id {
        let error: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "errorMessage" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
        if let Some(message) = error.flatten().filter(|message| !message.is_empty()) {
            detail = format!("The block was never made: {message}");
        }
    }
    sqlx::query(
        r#"UPDATE "SecurityAutomaticResponseAction"
           SET "outcome" = 'Failed', "detail" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(action.id)
    .bind(detail)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

/// Whether each of the project's destinations can challenge, by its key; one it cannot name, can
/// (says nothing more) (`readCanChallenge`): Cloudflare and AWS WAF challenge, CrowdSec when its
/// bouncers show a captcha; a feed, Azure WAF, Cloud Armor and the endpoint products cannot.
async fn read_can_challenge(pool: &PgPool, project_id: Uuid) -> BTreeMap<String, bool> {
    let mut by_key: BTreeMap<String, bool> = BTreeMap::new();
    let crowdsec: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "config" FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND "provider" = 'crowdsec' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for (id, config) in crowdsec {
        let captcha = config
            .as_ref()
            .and_then(|config| config.get("challengeWithCaptcha"))
            == Some(&Value::Bool(true));
        by_key.insert(format!("CrowdSec:{id}"), captcha);
    }
    by_key
}

fn can_challenge_of(by_key: &BTreeMap<String, bool>, key: &str) -> bool {
    if let Some(known) = by_key.get(key) {
        return *known;
    }
    ![
        "Feed:",
        "AzureWaf:",
        "CloudArmor:",
        "MicrosoftDefender:",
        "CrowdStrike:",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
}

/// The records of one project whose block holds now: each stamped once, compare-and-set, with
/// when it took hold, where and its time to block, and its case told. How many were
/// (`recordIfHeld`).
async fn record_if_held(
    deps: &ExecutorDeps,
    project_id: Uuid,
    actions: &[LiveAction],
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let block_ids: Vec<Uuid> = actions
        .iter()
        .filter_map(|action| action.block_id)
        .collect();
    if block_ids.is_empty() {
        return Ok(0);
    }
    let rows: Vec<EnforcementRow> = sqlx::query(
        r#"SELECT "securityBlockId", "destinationKey", "destinationName", "state", "appliedAt",
                  "lastConfirmedAt"
           FROM "SecurityBlockEnforcement"
           WHERE "projectId" = $1 AND "securityBlockId" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&block_ids)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?
    .iter()
    .filter_map(|row| {
        Some(EnforcementRow {
            block_id: row.try_get("securityBlockId").ok()?,
            destination_key: row
                .try_get::<Option<String>, _>("destinationKey")
                .ok()?
                .unwrap_or_default(),
            destination_name: row
                .try_get::<Option<String>, _>("destinationName")
                .ok()?
                .unwrap_or_default(),
            state: row
                .try_get::<Option<String>, _>("state")
                .ok()?
                .unwrap_or_default(),
            applied_at: row.try_get("appliedAt").ok()?,
            last_confirmed_at: row.try_get("lastConfirmedAt").ok()?,
        })
    })
    .collect();
    if !rows.iter().any(|row| row.state == APPLIED) {
        return Ok(0);
    }
    let blocks: BTreeMap<Uuid, (Option<String>, Option<String>, bool)> =
        sqlx::query_as::<_, (Uuid, Option<String>, Option<String>, bool)>(
            r#"SELECT "_id", "value", "action", "challengeFallsBackToBlock" FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&block_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|(id, value, action, falls_back)| (id, (value, action, falls_back)))
        .collect();
    let can_challenge = read_can_challenge(&deps.pool, project_id).await;
    let mut held = 0;
    for action in actions {
        let Some(block_id) = action.block_id else {
            continue;
        };
        let Some((block_value, block_action, falls_back)) = blocks.get(&block_id) else {
            continue;
        };
        let is_challenge = block_action.as_deref() == Some(ACTION_CHALLENGE);
        let of_block: Vec<&EnforcementRow> =
            rows.iter().filter(|row| row.block_id == block_id).collect();
        let Some((applied_at, held_at)) = read_hold(
            &of_block,
            &|key| can_challenge_of(&can_challenge, key),
            is_challenge && *falls_back,
            now,
        ) else {
            continue;
        };
        let time_to_block = time_to_block_in_seconds(action.first_request_at, applied_at);
        let enforced_at = json!({
            "destinations": held_at
                .iter()
                .map(|held| json!({ "name": held.name, "heldAsBlock": held.held_as_block }))
                .collect::<Vec<_>>(),
        });
        let stamped = sqlx::query(
            r#"UPDATE "SecurityAutomaticResponseAction"
               SET "appliedAt" = $2, "enforcedAt" = $3,
                   "timeToBlockInSeconds" = COALESCE($4, "timeToBlockInSeconds")
               WHERE "_id" = $1 AND "appliedAt" IS NULL"#,
        )
        .bind(action.id)
        .bind(applied_at)
        .bind(&enforced_at)
        .bind(time_to_block.and_then(|seconds| i32::try_from(seconds).ok()))
        .execute(&deps.pool)
        .await
        .map_err(|error| error.to_string())?;
        if stamped.rows_affected() == 0 {
            continue;
        }
        held += 1;
        let Some(case_id) = action.case_id else {
            continue;
        };
        let duration = action
            .duration
            .as_deref()
            .and_then(BlockDuration::from_name)
            .unwrap_or(BlockDuration::OneHour);
        let enforced_names: Vec<String> = held_at.iter().map(|held| held.name.clone()).collect();
        let held_as_block: Vec<String> = held_at
            .iter()
            .filter(|held| held.held_as_block)
            .map(|held| held.name.clone())
            .collect();
        let address = if action.value.is_empty() {
            block_value.clone().unwrap_or_default()
        } else {
            action.value.clone()
        };
        let policy_name = action
            .policy_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("automatic response");
        let line = blocked_markdown(&BlockedLine {
            action: if is_challenge {
                ACTION_CHALLENGE
            } else {
                ACTION_BLOCK
            },
            address: &address,
            enforced_at: &enforced_names,
            held_as_block_at: &held_as_block,
            duration,
            policy_name,
            seconds_after_first_request: time_to_block.map(|seconds| seconds as f64),
            prior_block_count: i64::from(action.prior_block_count.unwrap_or(0)),
        });
        create_security_case_feed_item(
            &deps.service,
            &SecurityCaseFeedItem {
                project_id: &project_id.to_string(),
                security_case_id: &case_id.to_string(),
                feed_info_in_markdown: line.as_str(),
                event_type: EVENT_RESPONSE_ACTION,
                more_information_in_markdown: None,
                display_color: Some(GREEN_500),
                user_id: None,
                posted_at: None,
            },
        )
        .await;
        // The case's time to block: its first automatic block that took hold.
        sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "blockedAt" = $2, "timeToBlockInSeconds" = COALESCE($3, "timeToBlockInSeconds")
               WHERE "_id" = $1 AND "blockedAt" IS NULL"#,
        )
        .bind(case_id)
        .bind(applied_at)
        .bind(time_to_block.and_then(|seconds| i32::try_from(seconds).ok()))
        .execute(&deps.pool)
        .await
        .map_err(|error| error.to_string())?;
    }
    Ok(held)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, key: &str, state: &str, minutes_ago: i64) -> EnforcementRow {
        EnforcementRow {
            block_id: Uuid::nil(),
            destination_key: key.to_string(),
            destination_name: name.to_string(),
            state: state.to_string(),
            applied_at: Some(Utc::now() - Duration::minutes(minutes_ago)),
            last_confirmed_at: None,
        }
    }

    #[test]
    fn a_block_holds_from_its_first_destination_and_a_challenge_is_held_as_a_block_where_one_cannot_challenge(
    ) {
        let rows = [
            row("Cloudflare", "Cloudflare:a", "Applied", 2),
            row("Firewall feed", "Feed:b", "Applied", 5),
            row("AWS WAF (prod)", "AwsWaf:c", "Pending", 9),
        ];
        let refs: Vec<&EnforcementRow> = rows.iter().collect();
        let by_key = BTreeMap::new();
        let (applied_at, held_at) = read_hold(
            &refs,
            &|key| can_challenge_of(&by_key, key),
            true,
            Utc::now(),
        )
        .unwrap_or_else(|| (Utc::now(), Vec::new()));
        assert_eq!(rows[1].applied_at, Some(applied_at));
        assert_eq!(
            held_at,
            [
                HeldAt {
                    name: "Cloudflare".to_string(),
                    held_as_block: false
                },
                HeldAt {
                    name: "Firewall feed".to_string(),
                    held_as_block: true
                },
            ]
        );
        assert!(read_hold(&refs[2..], &|_| true, true, Utc::now()).is_none());
        let first = Utc::now();
        assert_eq!(
            time_to_block_in_seconds(Some(first), first + Duration::milliseconds(41_499)),
            Some(41)
        );
        assert_eq!(
            time_to_block_in_seconds(Some(first), first - Duration::seconds(5)),
            Some(0)
        );
        assert_eq!(time_to_block_in_seconds(None, first), None);
    }

    /// CrowdSec bans what it is to challenge unless its connection's captcha is on.
    #[tokio::test]
    async fn a_crowdsec_connection_challenges_once_its_captcha_is_on(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let [project, captcha, ban] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Shop', 'shop', 1)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        for (connection, config) in [
            (captcha, json!({ "challengeWithCaptcha": true })),
            (ban, json!({ "blockIndicators": true })),
        ] {
            sqlx::query(
                r#"INSERT INTO "SecurityEventConnection"
                       ("_id", "version", "projectId", "name", "provider", "config", "secrets")
                   VALUES ($1, 1, $2, 'CrowdSec', 'crowdsec', $3, '{}')"#,
            )
            .bind(connection)
            .bind(project)
            .bind(config)
            .execute(&pool)
            .await?;
        }
        let by_key = read_can_challenge(&pool, project).await;
        assert!(can_challenge_of(&by_key, &format!("CrowdSec:{captcha}")));
        assert!(!can_challenge_of(&by_key, &format!("CrowdSec:{ban}")));
        Ok(())
    }
}

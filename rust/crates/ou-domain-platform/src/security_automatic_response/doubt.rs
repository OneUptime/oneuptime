//! Undo on doubt (Node's `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseDoubt.ts`):
//! when a signed-in user is seen from an address a policy blocked, after it blocked it, the
//! policy lifts its block and tells the project's security owners.
//!
//! Every minute, for each project with blocks its policies made still in force, every such address
//! is asked at once whether a signed-in user used it since it was blocked. One that was is lifted -
//! as OneUptime, through the blocklist's one way in, which records it, takes it off every edge and
//! tells its case - and its record says who was seen. A trial run's would-have blocks are asked the
//! same, so its summary can say how many it would have lifted. When OneUptime cannot tell, nothing
//! is lifted: the block ends by itself.

use super::markdown::{describe_signed_in_user_names, lifted_on_doubt_markdown};
use super::owners;
use super::policy::{BlockDuration, ACTED_OUTCOMES};
use super::signed_in::{SignedInManyCheck, SignedInReader, SignedInUser};
use crate::security_data_hooks::security_block_rules::{STATE_ACTIVE, STATE_LIFTED};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, InteractionProps, PgRow};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// How far back the sweep looks: the longest a policy's block lasts
/// (`SECURITY_AUTOMATIC_RESPONSE_DOUBT_LOOKBACK_IN_MS`).
pub const DOUBT_LOOKBACK_DAYS: i64 = 7;

/// The most actions one pass reads (`SECURITY_AUTOMATIC_RESPONSE_DOUBT_LIMIT`).
pub const DOUBT_LIMIT: i64 = 2_000;

const YELLOW_500: &str = "#ffbf53";

/// A policy's block, or would-be block, as the sweep reads it.
#[derive(Debug, Clone)]
struct BlockAction {
    id: Uuid,
    project_id: Uuid,
    case_id: Option<Uuid>,
    policy_name: Option<String>,
    value: String,
    is_trial_run: bool,
    duration: Option<String>,
    blocked_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    block_id: Option<Uuid>,
}

impl BlockAction {
    /// When it was made, or would have been.
    fn since(&self) -> DateTime<Utc> {
        self.blocked_at.unwrap_or(self.created_at)
    }

    /// When its block ends, as it was made (`endOf`); never for one until someone lifts it.
    fn ends_at(&self) -> Option<DateTime<Utc>> {
        let duration = self
            .duration
            .as_deref()
            .and_then(BlockDuration::from_name)
            .unwrap_or(BlockDuration::OneHour);
        duration
            .in_ms()
            .map(|ms| self.since() + Duration::milliseconds(ms))
    }
}

/// One pass: how many blocks were lifted (or, in a trial run, would have been)
/// (`SecurityAutomaticResponseDoubt.liftOnDoubt`).
///
/// # Errors
///
/// The policies' actions cannot be read.
pub async fn lift_on_doubt(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<u64, String> {
    let acted: Vec<String> = ACTED_OUTCOMES
        .iter()
        .map(|outcome| (*outcome).to_string())
        .collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "securityCaseId", "policyName", "value", "isTrialRun",
                  "duration", "blockedAt", "createdAt", "securityBlockId"
           FROM "SecurityAutomaticResponseAction"
           WHERE "outcome" = ANY($1) AND "doubtSeenAt" IS NULL AND "createdAt" >= $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(&acted)
    .bind(now - Duration::days(DOUBT_LOOKBACK_DAYS))
    .bind(DOUBT_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut by_project: BTreeMap<Uuid, Vec<BlockAction>> = BTreeMap::new();
    for row in &rows {
        let read = || -> Result<BlockAction, sqlx::Error> {
            Ok(BlockAction {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                case_id: row.try_get("securityCaseId")?,
                policy_name: row.try_get("policyName")?,
                value: row
                    .try_get::<Option<String>, _>("value")?
                    .unwrap_or_default(),
                is_trial_run: row.try_get("isTrialRun")?,
                duration: row.try_get("duration")?,
                blocked_at: row.try_get("blockedAt")?,
                created_at: row.try_get("createdAt")?,
                block_id: row.try_get("securityBlockId")?,
            })
        };
        let Ok(action) = read() else {
            continue;
        };
        // A live action is asked once its block is made; any one, until its block (or would-be
        // block) ends.
        if action.value.is_empty()
            || (!action.is_trial_run && action.block_id.is_none())
            || action.ends_at().is_some_and(|ends| ends <= now)
        {
            continue;
        }
        by_project
            .entry(action.project_id)
            .or_default()
            .push(action);
    }
    let mut lifted = 0;
    for (project_id, actions) in by_project {
        match check_project(deps, project_id, &actions, now).await {
            Ok(count) => lifted += count,
            Err(error) => {
                tracing::error!(%project_id, %error, "SecurityAutomaticResponseDoubt: could not check the project's automatic blocks for signed-in users");
            }
        }
    }
    Ok(lifted)
}

async fn check_project(
    deps: &ExecutorDeps,
    project_id: Uuid,
    actions: &[BlockAction],
    now: DateTime<Utc>,
) -> Result<u64, String> {
    // A live block lifted or ended meanwhile is no longer the policy's to lift.
    let block_ids: Vec<Uuid> = actions
        .iter()
        .filter(|action| !action.is_trial_run)
        .filter_map(|action| action.block_id)
        .collect();
    let active: BTreeSet<Uuid> = if block_ids.is_empty() {
        BTreeSet::new()
    } else {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "SecurityBlock"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "state" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&block_ids)
        .bind(STATE_ACTIVE)
        .fetch_all(&deps.pool)
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .collect()
    };
    let asked: Vec<&BlockAction> = actions
        .iter()
        .filter(|action| {
            action.is_trial_run || action.block_id.is_some_and(|id| active.contains(&id))
        })
        .collect();
    if asked.is_empty() {
        return Ok(0);
    }
    let Some(clickhouse) = deps.clickhouse.as_ref() else {
        tracing::debug!(%project_id, "SecurityAutomaticResponseDoubt: no ClickHouse to read who signed in from");
        return Ok(0);
    };
    let reader = SignedInReader {
        pool: &deps.pool,
        clickhouse,
        encryption_secret: deps.service.encryption_secret(),
    };
    let addresses: Vec<(String, DateTime<Utc>)> = asked
        .iter()
        .map(|action| (action.value.clone(), action.since()))
        .collect();
    let users_by_address = match reader.check_many(project_id, &addresses, now).await {
        SignedInManyCheck::SignedIn(users) => users,
        SignedInManyCheck::CannotTell(reason) => {
            tracing::debug!(%project_id, reason, "SecurityAutomaticResponseDoubt: cannot tell");
            return Ok(0);
        }
    };
    let mut lifted = 0;
    for action in asked {
        let seen: Vec<SignedInUser> = users_by_address
            .get(&action.value)
            .map(|users| {
                users
                    .iter()
                    .filter(|user| user.last_seen_at.is_some_and(|seen| seen >= action.since()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if seen.is_empty() {
            continue;
        }
        if record_doubt(deps, project_id, action, &seen, now).await? {
            lifted += 1;
        }
    }
    Ok(lifted)
}

/// One address a signed-in user was seen from: the doubt recorded, and - for a live block - the
/// block lifted and people told (`recordDoubt`).
async fn record_doubt(
    deps: &ExecutorDeps,
    project_id: Uuid,
    action: &BlockAction,
    seen: &[SignedInUser],
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let names: Vec<String> = seen.iter().map(|user| user.name.clone()).collect();
    let who = describe_signed_in_user_names(&names);
    let doubt_detail = format!(
        "A signed-in user was seen from {} after the policy acted on it: {who}.",
        action.value
    );
    // Once: of two passes at the same moment, one records it.
    let claimed = sqlx::query(
        r#"UPDATE "SecurityAutomaticResponseAction" SET "doubtSeenAt" = $2, "doubtDetail" = $3
           WHERE "_id" = $1 AND "doubtSeenAt" IS NULL"#,
    )
    .bind(action.id)
    .bind(now)
    .bind(&doubt_detail)
    .execute(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let is_first = claimed.rows_affected() > 0;
    if !is_first || action.is_trial_run {
        return Ok(is_first);
    }
    let Some(block_id) = action.block_id else {
        return Ok(false);
    };
    let policy_name = action
        .policy_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("automatic response");
    if !lift(
        deps,
        project_id,
        block_id,
        &format!(
            "A signed-in user ({who}) was seen from {}, so the {policy_name} policy lifted its block.",
            action.value
        ),
    )
    .await?
    {
        return Ok(false);
    }
    let address = FeedMarkdown::code(&action.value);
    let first = FeedMarkdown::template(
        &[
            "The ",
            " policy blocked ",
            ", and a signed-in user was seen from it since: ",
            ".",
        ],
        &[
            MarkdownArg::Text(policy_name),
            MarkdownArg::Markdown(&address),
            MarkdownArg::Text(&who),
        ],
    );
    let second = FeedMarkdown::template(
        &["It lifted the block at once. An address someone signed in uses, such as an office's or a customer's, should not be blocked automatically. Open the case to see what the address did, and Security Events -> Playbooks -> Automatic Response to see what the policy does."],
        &[],
    );
    let message = FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&first),
            MarkdownArg::Markdown(&second),
        ],
        "\n\n",
    );
    let subject_name = action
        .policy_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("Automatic response");
    let told = owners::tell(
        deps,
        project_id,
        &format!("{subject_name} policy lifted its block of {}", action.value),
        message.as_str(),
    )
    .await;
    if let Some(case_id) = action.case_id {
        let line = lifted_on_doubt_markdown(&action.value, policy_name, &names, told > 0);
        create_security_case_feed_item(
            &deps.service,
            &SecurityCaseFeedItem {
                project_id: &project_id.to_string(),
                security_case_id: &case_id.to_string(),
                feed_info_in_markdown: line.as_str(),
                event_type: EVENT_RESPONSE_ACTION,
                more_information_in_markdown: None,
                display_color: Some(YELLOW_500),
                user_id: None,
                posted_at: None,
            },
        )
        .await;
    }
    Ok(true)
}

/// Lifts one active block, with why, as OneUptime, through the blocklist's one way in: its hooks
/// record it, take it off every edge and tell its case (`SecurityBlockService.lift`). Whether it
/// was lifted: false for a block that ended meanwhile, or is gone.
async fn lift(
    deps: &ExecutorDeps,
    project_id: Uuid,
    block_id: Uuid,
    reason: &str,
) -> Result<bool, String> {
    let state: Option<String> = sqlx::query_scalar(
        r#"SELECT "state" FROM "SecurityBlock"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(block_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    if state.as_deref() != Some(STATE_ACTIVE) {
        return Ok(false);
    }
    let table = find_table("SecurityBlock").ok_or("Unknown table: SecurityBlock")?;
    let mut data = PgRow::new();
    data.insert("state".to_string(), json!(STATE_LIFTED));
    data.insert("liftReason".to_string(), json!(reason));
    deps.service
        .update_one_by_id(table, block_id, data, None, &InteractionProps::root())
        .await
        .map_err(|error| error.to_string())?;
    Ok(true)
}

//! Undo on doubt (Node's `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseDoubt.ts`):
//! when a signed-in user is seen from an address a policy blocked, after it blocked it, the
//! policy lifts its block and tells the project's security owners.
//!
//! Every minute, for each project with blocks its policies made still in force, every such address
//! is asked at once whether a signed-in user used it since it was blocked. One that was is lifted -
//! as OneUptime, through the blocklist's one way in, which records it, takes it off every edge and
//! tells its case - and its record says who was seen. That and the owners' emails are written with
//! the lift: a block that could not be lifted is lifted by the next pass. A trial run's would-have
//! blocks are asked the same, so its summary can say how many it would have lifted. When OneUptime
//! cannot tell, nothing is lifted: the block ends by itself. A sign-in that ended a run of failed
//! ones from the address, and what came after it, is no doubt: whoever guessed the password is
//! there too.

use super::markdown::{describe_signed_in_user_names, lifted_on_doubt_markdown};
use super::owners;
use super::policy::{BlockDuration, ACTED_OUTCOMES};
use super::signed_in::{SignedInReader, SignedInUser, MAX_ADDRESSES};
use crate::security_data_hooks::common::object;
use crate::security_data_hooks::security_block_rules::{STATE_ACTIVE, STATE_LIFTED};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use crate::security_trusted_proxies::read_trusted_proxies;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, UpdateBy};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_runtime::job_failures::one_failed;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::{PgConnection, PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

/// How far back the sweep looks: the longest a policy's block lasts
/// (`SECURITY_AUTOMATIC_RESPONSE_DOUBT_LOOKBACK_IN_MS`).
pub const DOUBT_LOOKBACK_DAYS: i64 = 7;

const YELLOW_500: &str = "#ffbf53";

/// A policy's block, or would-be block, as the sweep reads it.
#[derive(Debug, Clone)]
struct BlockAction {
    id: Uuid,
    case_id: Option<Uuid>,
    policy_name: Option<String>,
    value: String,
    is_trial_run: bool,
    duration: Option<String>,
    first_request_at: Option<DateTime<Utc>>,
    blocked_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    block_id: Option<Uuid>,
}

impl BlockAction {
    /// When it was made, or would have been.
    fn since(&self) -> DateTime<Utc> {
        self.blocked_at.unwrap_or(self.created_at)
    }

    /// When what it was made for began: at most an hour before it, as a detection made again and
    /// again keeps the time of its first.
    fn attacked_from(&self) -> DateTime<Utc> {
        let hour_before = self.created_at - Duration::hours(1);
        self.first_request_at
            .map_or(hour_before, |first| first.max(hour_before))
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
    let projects: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "SecurityAutomaticResponseAction"
           WHERE "outcome" = ANY($1) AND "doubtSeenAt" IS NULL AND "createdAt" >= $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(ACTED_OUTCOMES.as_slice())
    .bind(now - Duration::days(DOUBT_LOOKBACK_DAYS))
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut lifted = 0;
    for project_id in projects {
        match check_project(deps, project_id, now).await {
            Ok(count) => lifted += count,
            Err(error) => {
                tracing::error!(%project_id, %error, "SecurityAutomaticResponseDoubt: could not check the project's automatic blocks for signed-in users");
                one_failed("projects", &error);
            }
        }
    }
    Ok(lifted)
}

/// Every block a policy of the project made that is still in force, and then what its trial runs
/// would have blocked until now; the newest of each first.
async fn in_force(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<BlockAction>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "securityCaseId", "policyName", "value", "isTrialRun",
                  "duration", "firstRequestAt", "blockedAt", "createdAt", "securityBlockId"
           FROM "SecurityAutomaticResponseAction" a
           WHERE "projectId" = $1 AND "outcome" = ANY($2) AND "doubtSeenAt" IS NULL
             AND "createdAt" >= $3 AND "deletedAt" IS NULL
             AND ("isTrialRun" OR EXISTS (
                 SELECT 1 FROM "SecurityBlock" b
                 WHERE b."_id" = a."securityBlockId" AND b."projectId" = a."projectId"
                   AND b."state" = $4 AND b."deletedAt" IS NULL
             ))
           ORDER BY "isTrialRun", "createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(ACTED_OUTCOMES.as_slice())
    .bind(now - Duration::days(DOUBT_LOOKBACK_DAYS))
    .bind(STATE_ACTIVE)
    .fetch_all(pool)
    .await?;
    let mut actions = Vec::new();
    for row in rows {
        let action = BlockAction {
            id: row.try_get("_id")?,
            case_id: row.try_get("securityCaseId")?,
            policy_name: row.try_get("policyName")?,
            value: row.try_get("value")?,
            is_trial_run: row.try_get("isTrialRun")?,
            duration: row.try_get("duration")?,
            first_request_at: row.try_get("firstRequestAt")?,
            blocked_at: row.try_get("blockedAt")?,
            created_at: row.try_get("createdAt")?,
            block_id: row.try_get("securityBlockId")?,
        };
        if action.ends_at().is_none_or(|ends| ends > now) {
            actions.push(action);
        }
    }
    Ok(actions)
}

async fn check_project(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let asked = in_force(&deps.pool, project_id, now)
        .await
        .map_err(|error| error.to_string())?;
    if asked.is_empty() {
        return Ok(0);
    }
    let Some(clickhouse) = deps.clickhouse.as_ref() else {
        tracing::debug!(%project_id, "SecurityAutomaticResponseDoubt: no ClickHouse to read who signed in from");
        return Ok(0);
    };
    let (proxies, _) = read_trusted_proxies(deps, project_id).await;
    let reader = SignedInReader {
        pool: &deps.pool,
        clickhouse,
        encryption_secret: deps.service.encryption_secret(),
        proxies: &proxies,
    };
    let mut lifted = 0;
    for asked in asked.chunks(MAX_ADDRESSES) {
        let addresses: Vec<(String, DateTime<Utc>)> = asked
            .iter()
            .map(|action| (action.value.clone(), action.since()))
            .collect();
        let users_by_address = match reader.seen_since(project_id, &addresses, now).await {
            Ok(users) => users,
            Err(reason) => {
                tracing::debug!(%project_id, reason, "SecurityAutomaticResponseDoubt: cannot tell");
                return Ok(lifted);
            }
        };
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
            let since = (action.attacked_from(), action.since(), now);
            let seen = reader.without_guessed(project_id, &action.value, since, seen);
            let seen = match seen.await {
                Ok(seen) => seen,
                Err(error) => {
                    tracing::debug!(%project_id, action = %action.id, error, "SecurityAutomaticResponseDoubt: cannot tell");
                    continue;
                }
            };
            if seen.is_empty() {
                continue;
            }
            match record_doubt(deps, project_id, action, &seen, now).await {
                Ok(is_lifted) => lifted += u64::from(is_lifted),
                Err(error) => {
                    tracing::error!(%project_id, action = %action.id, %error, "SecurityAutomaticResponseDoubt: could not lift the block of an address a signed-in user was seen from; the next pass does");
                    one_failed("automatic blocks", &error);
                }
            }
        }
    }
    Ok(lifted)
}

/// The doubt about one action, seen to: noted on it, and the project's owners told of it.
#[derive(Debug, Clone)]
struct SeenTo {
    action_id: Uuid,
    seen_at: DateTime<Utc>,
    detail: String,
    letters: Vec<JobWithRecord>,
}

impl SeenTo {
    /// Notes it. False when that was done before.
    async fn note(&self, connection: &mut PgConnection) -> Result<bool, sqlx::Error> {
        let noted = sqlx::query(
            r#"UPDATE "SecurityAutomaticResponseAction" SET "doubtSeenAt" = $2, "doubtDetail" = $3
               WHERE "_id" = $1 AND "doubtSeenAt" IS NULL"#,
        )
        .bind(self.action_id)
        .bind(self.seen_at)
        .bind(&self.detail)
        .execute(&mut *connection)
        .await?;
        let is_first = noted.rows_affected() > 0;
        if is_first {
            for letter in &self.letters {
                letter.queue_on(connection).await?;
            }
        }
        Ok(is_first)
    }
}

/// With the lift of the action's block.
#[async_trait]
impl WritesWithRecord for SeenTo {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        _after: &PgRow,
    ) -> Result<(), DbError> {
        let noted = self.note(connection).await;
        noted.map_err(|error| DbError::Database(error.to_string()))?;
        Ok(())
    }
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
    let mut seen_to = SeenTo {
        action_id: action.id,
        seen_at: now,
        detail: doubt_detail,
        letters: Vec::new(),
    };
    let live_block = action.block_id.filter(|_| !action.is_trial_run);
    let Some(block_id) = live_block else {
        // Once: of two passes at the same moment, one records it.
        let is_first = note_alone(&deps.pool, &seen_to).await?;
        return Ok(is_first && action.is_trial_run);
    };
    let policy_name = action
        .policy_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("automatic response");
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
    let subject = format!("{subject_name} policy lifted its block of {}", action.value);
    seen_to.letters = owners::letters(deps, project_id, &subject, message.as_str()).await?;
    let is_anybody_emailed = !seen_to.letters.is_empty();
    let seen_to = Arc::new(seen_to);
    let reason = format!(
        "A signed-in user ({who}) was seen from {}, so the {policy_name} policy lifted its block.",
        action.value
    );
    if !lift(deps, project_id, block_id, &reason, Arc::clone(&seen_to)).await? {
        // It ended meanwhile: nothing is left to lift, or to tell anybody.
        let noted = SeenTo {
            letters: Vec::new(),
            ..Arc::unwrap_or_clone(seen_to)
        };
        note_alone(&deps.pool, &noted).await?;
        return Ok(false);
    }
    if let Some(case_id) = action.case_id {
        let line = lifted_on_doubt_markdown(&action.value, policy_name, &names, is_anybody_emailed);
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

/// Notes a doubt about an action whose block is not to be lifted. False when that was done before.
async fn note_alone(pool: &PgPool, seen_to: &SeenTo) -> Result<bool, String> {
    let noted = async {
        let mut connection = pool.acquire().await?;
        seen_to.note(&mut connection).await
    };
    noted.await.map_err(|error| error.to_string())
}

/// Lifts one active block, with why, as OneUptime, through the blocklist's one way in: its hooks
/// record it, take it off every edge and tell its case (`SecurityBlockService.lift`); `seen_to` is
/// written with it. Whether it was lifted: false for a block that ended meanwhile, or is gone.
async fn lift(
    deps: &ExecutorDeps,
    project_id: Uuid,
    block_id: Uuid,
    reason: &str,
    seen_to: Arc<SeenTo>,
) -> Result<bool, String> {
    let table = find_table("SecurityBlock").ok_or("Unknown table: SecurityBlock")?;
    let mut data = PgRow::new();
    data.insert("state".to_string(), json!(STATE_LIFTED));
    data.insert("liftReason".to_string(), json!(reason));
    let active = object([
        ("_id", json!(block_id)),
        ("projectId", json!(project_id)),
        ("state", json!(STATE_ACTIVE)),
    ]);
    let mut update_by = UpdateBy::new(active, data, InteractionProps::root());
    update_by.limit = 1;
    update_by.writes.push(seen_to);
    let lifted = deps.service.update_by(table, update_by).await;
    Ok(lifted.map_err(|error| error.to_string())? > 0)
}

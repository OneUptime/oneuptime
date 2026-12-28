//! How many runbooks a rule that runs them every time still starts without asking this hour
//! (`applyFullAutoRule`).

use std::time::{Duration, Instant};

use ou_jobs::lock::SharedLock;
use sqlx::PgPool;

use super::Rule;
use crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR;

/// How long a rule's turn is waited for while the rule starts runbooks for other records.
const TURN_WAIT: Duration = Duration::from_secs(20);
/// How often it is asked for meanwhile.
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(200);

/// The starts a rule has left. It keeps its turn while there are any: of records that come at the
/// same moment, each counts what the rule started for those before it.
pub(super) struct StartsLeft {
    left: i64,
    turn: Option<SharedLock>,
}

impl StartsLeft {
    /// What `rule` has left, once it is its turn.
    pub(super) async fn of(rule: &Rule, pool: &PgPool) -> Result<Self, String> {
        Self::within(rule, pool, TURN_WAIT).await
    }

    /// The same, waiting for the turn no longer than `wait`, and for no turn at all once the rule
    /// has nothing left: when many records come at once, all but the first few only count.
    async fn within(rule: &Rule, pool: &PgPool, wait: Duration) -> Result<Self, String> {
        let give_up_at = Instant::now() + wait;
        while left_this_hour(rule, pool).await? > 0 {
            let why = match SharedLock::try_hold(pool, &turn_name(rule)).await {
                Ok(Some(turn)) => {
                    let left = left_this_hour(rule, pool).await?;
                    return Ok(Self {
                        left,
                        turn: Some(turn),
                    });
                }
                Ok(None) if Instant::now() < give_up_at => {
                    tokio::time::sleep(ASK_AGAIN_AFTER).await;
                    continue;
                }
                Ok(None) => format!("others had it for {} seconds", wait.as_secs()),
                Err(error) => error.to_string(),
            };
            // No record goes without its fix because of a lock.
            tracing::warn!(rule_id = %rule.id, "AI: an AI rule acts on a record without its turn: {why}");
            let left = left_this_hour(rule, pool).await?;
            return Ok(Self { left, turn: None });
        }
        Ok(Self {
            left: 0,
            turn: None,
        })
    }

    /// Takes one, if there is one. One whose runbook then does not start is used up all the same.
    pub(super) async fn take(&mut self) -> bool {
        if self.left <= 0 {
            self.end_turn().await;
            return false;
        }
        self.left -= 1;
        true
    }

    /// Lets the rule act on the next record.
    pub(super) async fn end_turn(&mut self) {
        if let Some(turn) = self.turn.take() {
            turn.release().await;
        }
    }
}

async fn left_this_hour(rule: &Rule, pool: &PgPool) -> Result<i64, String> {
    let started = rule.started_in_the_last_hour(pool).await?;
    Ok(MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR - started)
}

fn turn_name(rule: &Rule) -> String {
    format!("auto-remediation-rule:{}", rule.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// While others have the rule's turn, a record waits for it only as long as it may, and not at
    /// all once the rule starts no more this hour.
    #[tokio::test]
    async fn a_rule_acts_without_a_turn_it_cannot_have() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Shop', 'shop')
               RETURNING "_id""#,
        )
        .fetch_one(&pool)
        .await?;
        let rule: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
                   fixes, "remediationAction", "executionMode")
               VALUES (1, $1, 'Restart it', 'Alert', TRUE, 'Runbooks', 'FullAuto')
               RETURNING "_id""#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let rule = Rule::that_fixes(&pool, project, rule).await?;
        let rule = rule.ok_or("the rule is on and fixes")?;
        let turn = SharedLock::try_hold(&pool, &turn_name(&rule)).await?;
        let turn = turn.ok_or("nobody else has it yet")?;

        let wait = Duration::from_millis(300);
        let mut starts = StartsLeft::within(&rule, &pool, wait).await?;
        for _ in 0..MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
            assert!(starts.take().await);
        }
        assert!(!starts.take().await);

        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId",
                   "autoRemediationRuleId", status, "executionMode", "suggestionType")
               SELECT 1, $1, $2, 'AutoExecuted', 'FullAuto', 'Runbook'
                 FROM generate_series(1, $3::bigint)"#,
        )
        .bind(project)
        .bind(rule.id)
        .bind(MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR)
        .execute(&pool)
        .await?;
        let asked_at = Instant::now();
        let mut starts = StartsLeft::of(&rule, &pool).await?;
        assert!(!starts.take().await);
        assert!(asked_at.elapsed() < TURN_WAIT);
        turn.release().await;
        Ok(())
    }
}

//! Guarded "Try again" evaluation for an incident or alert (`AutoRemediationRuleEngineService.tryAgain`,
//! `Types/AutoRemediation/RemediationTryAgain.ts`).
//!
//! Enforces all five Node guards under a per-subject distributed [`Semaphore`] lock (with
//! re-check inside the lock):
//! 1. The incident or alert is not already resolved.
//! 2. No `WaitingForInvestigation` decision is pending when no `Evaluated` decision exists yet.
//! 3. At least [`REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS`] (30 s) have elapsed since the latest
//!    `Evaluated` decision.
//! 4. No in-flight `AutoRemediationSuggestion` (`Planning` or `Suggested`) exists for the subject.
//! 5. Exclusive per-subject mutex (`AutoRemediationRuleEngine` / `auto-remediation-relinked-{id}`).

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::ai_rules::RuleEntity;

use super::{decide_and_record, subject_column, subject_of};

/// Cooldown between evaluations of the same incident or alert
/// (`REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS`).
pub const REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS: i64 = 30;

/// Distributed mutex namespace shared across Try again and relink retries
/// (`REMEDIATION_RETRY_LOCK_NAMESPACE`).
pub const REMEDIATION_RETRY_LOCK_NAMESPACE: &str = "AutoRemediationRuleEngine";

/// In-flight suggestion statuses that prevent deciding again
/// (`IN_FLIGHT_SUGGESTION_STATUSES`).
pub const IN_FLIGHT_SUGGESTION_STATUSES: &[&str] = &["Planning", "Suggested"];

const RETRY_LOCK_TIMEOUT: StdDuration = StdDuration::from_secs(2 * 60);
const RETRY_LOCK_ACQUIRE_TIMEOUT: StdDuration = StdDuration::from_secs(5);

/// Key of the per-subject retry lock (`getRemediationRetryLockKey`).
pub fn remediation_retry_lock_key(subject_id: Uuid) -> String {
    format!("auto-remediation-relinked-{subject_id}")
}

/// What asks for that lock, waiting `acquire_timeout` for it. Whoever holds it and is gone gives
/// it back within [`RETRY_LOCK_TIMEOUT`].
pub(super) fn retry_lock(subject_id: Uuid, acquire_timeout: StdDuration) -> LockRequest {
    let mut request = LockRequest::new(
        REMEDIATION_RETRY_LOCK_NAMESPACE,
        remediation_retry_lock_key(subject_id),
    );
    request.lock_timeout = Some(RETRY_LOCK_TIMEOUT);
    request.acquire_timeout = Some(acquire_timeout);
    request
}

/// Refusal reason returned when Try again cannot evaluate the record now
/// (`RemediationTryAgainRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemediationTryAgainRefusal {
    /// The incident or alert is already resolved.
    Resolved,
    /// Remediation is still waiting for the record's investigation to complete.
    WaitingForInvestigation,
    /// A fix is already being planned or awaiting approval.
    FixInProgress,
    /// Evaluated less than [`REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS`] ago.
    TooSoon,
    /// Another try or link-change retry currently holds the subject lock.
    Busy,
}

impl RemediationTryAgainRefusal {
    /// Node's exact refusal sentence for `entity` (`REMEDIATION_TRY_AGAIN_REFUSALS`).
    pub const fn message(self, entity: RuleEntity) -> &'static str {
        match (self, entity) {
            (Self::Resolved, RuleEntity::Incident) => {
                "This incident is resolved, so OneUptime AI does not try to fix it."
            }
            (Self::Resolved, RuleEntity::Alert) => {
                "This alert is resolved, so OneUptime AI does not try to fix it."
            }
            (Self::WaitingForInvestigation, RuleEntity::Incident) => {
                "OneUptime AI decides how to fix this incident as soon as its investigation is done."
            }
            (Self::WaitingForInvestigation, RuleEntity::Alert) => {
                "OneUptime AI decides how to fix this alert as soon as its investigation is done."
            }
            (Self::FixInProgress, RuleEntity::Incident) => {
                "A fix for this incident is being worked out or waits for approval. Approve or dismiss it first."
            }
            (Self::FixInProgress, RuleEntity::Alert) => {
                "A fix for this alert is being worked out or waits for approval. Approve or dismiss it first."
            }
            (Self::TooSoon, RuleEntity::Incident) => {
                "OneUptime AI has just checked this incident. Try again in a moment."
            }
            (Self::TooSoon, RuleEntity::Alert) => {
                "OneUptime AI has just checked this alert. Try again in a moment."
            }
            (Self::Busy, RuleEntity::Incident) => {
                "OneUptime AI is checking this incident right now. Try again in a moment."
            }
            (Self::Busy, RuleEntity::Alert) => {
                "OneUptime AI is checking this alert right now. Try again in a moment."
            }
        }
    }
}

/// Outcome of [`try_again_for_subject`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemediationTryAgainOutcome {
    /// The rules were asked again, and a new decision says what came of it - that they could not
    /// be applied, too (`EvaluationFailed`).
    Evaluated,
    /// Evaluation was refused by one of the Try again guards.
    Refused(RemediationTryAgainRefusal),
}

/// Checks whether Try again must refuse `subject_id` at `now` (`getTryAgainRefusal`).
pub async fn get_try_again_refusal(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<RemediationTryAgainRefusal>, String> {
    let subject = subject_of(entity, subject_id);
    if subject.is_resolved(pool).await.map_err(|error| {
        format!(
            "could not check whether the {} is resolved: {error}",
            entity.name()
        )
    })? {
        return Ok(Some(RemediationTryAgainRefusal::Resolved));
    }

    let col = subject_column(entity);
    let latest_eval_sql = format!(
        r#"SELECT "createdAt"
           FROM "AutoRemediationDecision"
           WHERE "projectId" = $1
             AND "stage" = 'Evaluated'
             AND {col} = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#
    );
    let latest_evaluated: Option<Option<DateTime<Utc>>> =
        sqlx::query_scalar(AssertSqlSafe(latest_eval_sql.as_str()))
            .bind(project_id)
            .bind(subject_id)
            .fetch_optional(pool)
            .await
            .map_err(|error| format!("could not read latest remediation decision: {error}"))?;

    match latest_evaluated {
        None => {
            let waiting_sql = format!(
                r#"SELECT EXISTS(
                    SELECT 1 FROM "AutoRemediationDecision"
                    WHERE "projectId" = $1
                      AND "stage" = 'WaitingForInvestigation'
                      AND {col} = $2
                      AND "deletedAt" IS NULL
                )"#
            );
            let waiting: bool = sqlx::query_scalar(AssertSqlSafe(waiting_sql.as_str()))
                .bind(project_id)
                .bind(subject_id)
                .fetch_one(pool)
                .await
                .map_err(|error| {
                    format!("could not check waiting remediation decision: {error}")
                })?;
            if waiting {
                return Ok(Some(RemediationTryAgainRefusal::WaitingForInvestigation));
            }
        }
        Some(Some(created_at))
            if now.signed_duration_since(created_at)
                < Duration::seconds(REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS) =>
        {
            return Ok(Some(RemediationTryAgainRefusal::TooSoon));
        }
        Some(_) => {}
    }

    let in_flight_sql = format!(
        r#"SELECT EXISTS(
            SELECT 1 FROM "AutoRemediationSuggestion"
            WHERE "projectId" = $1
              AND "status" = ANY($3)
              AND {col} = $2
              AND "deletedAt" IS NULL
        )"#
    );
    let has_in_flight: bool = sqlx::query_scalar(AssertSqlSafe(in_flight_sql.as_str()))
        .bind(project_id)
        .bind(subject_id)
        .bind(IN_FLIGHT_SUGGESTION_STATUSES)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("could not check in-flight remediation suggestions: {error}"))?;
    if has_in_flight {
        return Ok(Some(RemediationTryAgainRefusal::FixInProgress));
    }

    Ok(None)
}

/// Evaluates auto-remediation rules for `subject_id` under all Try again guards and a per-subject
/// distributed lock (`AutoRemediationRuleEngineService.tryAgain`).
pub async fn try_again_for_subject(
    pool: &PgPool,
    locks: &Semaphore,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Result<RemediationTryAgainOutcome, String> {
    try_again_for_subject_with_acquire_timeout(
        pool,
        locks,
        project_id,
        entity,
        subject_id,
        RETRY_LOCK_ACQUIRE_TIMEOUT,
    )
    .await
}

pub(crate) async fn try_again_for_subject_with_acquire_timeout(
    pool: &PgPool,
    locks: &Semaphore,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
    acquire_timeout: StdDuration,
) -> Result<RemediationTryAgainOutcome, String> {
    if let Some(refusal) =
        get_try_again_refusal(pool, project_id, entity, subject_id, Utc::now()).await?
    {
        return Ok(RemediationTryAgainOutcome::Refused(refusal));
    }

    let held = match locks.lock(retry_lock(subject_id, acquire_timeout)).await {
        Ok(held) => held,
        Err(error) => {
            tracing::warn!(
                %project_id,
                %subject_id,
                %error,
                "AutoRemediationRuleEngine: could not take retry lock; refusing Try again"
            );
            return Ok(RemediationTryAgainOutcome::Refused(
                RemediationTryAgainRefusal::Busy,
            ));
        }
    };

    let outcome =
        match get_try_again_refusal(pool, project_id, entity, subject_id, Utc::now()).await {
            Ok(Some(refusal)) => Ok(RemediationTryAgainOutcome::Refused(refusal)),
            Ok(None) => decide_and_record(pool, project_id, entity, subject_id)
                .await
                .map(|_| RemediationTryAgainOutcome::Evaluated),
            Err(err) => Err(err),
        };

    if let Err(error) = locks.release(&held).await {
        tracing::error!(
            %project_id,
            %subject_id,
            %error,
            "AutoRemediationRuleEngine: failed to release Try again lock"
        );
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::redis_semaphore::{LockRequest, Semaphore};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn refusal_messages_and_lock_key_match_node() {
        let id = Uuid::new_v4();
        assert_eq!(
            remediation_retry_lock_key(id),
            format!("auto-remediation-relinked-{id}")
        );
        assert_eq!(IN_FLIGHT_SUGGESTION_STATUSES, &["Planning", "Suggested"]);
        assert_eq!(REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS, 30);

        for (refusal, inc_sub, alert_sub) in [
            (
                RemediationTryAgainRefusal::Resolved,
                "This incident is resolved",
                "This alert is resolved",
            ),
            (
                RemediationTryAgainRefusal::WaitingForInvestigation,
                "this incident as soon as its investigation",
                "this alert as soon as its investigation",
            ),
            (
                RemediationTryAgainRefusal::FixInProgress,
                "A fix for this incident is being worked out",
                "A fix for this alert is being worked out",
            ),
            (
                RemediationTryAgainRefusal::TooSoon,
                "just checked this incident",
                "just checked this alert",
            ),
            (
                RemediationTryAgainRefusal::Busy,
                "checking this incident right now",
                "checking this alert right now",
            ),
        ] {
            assert!(refusal.message(RuleEntity::Incident).contains(inc_sub));
            assert!(refusal.message(RuleEntity::Alert).contains(alert_sub));
        }
    }

    #[tokio::test]
    async fn try_again_enforces_resolved_waiting_cooldown_in_flight_and_lock_guards() -> TestResult
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let open_inc_state = Uuid::new_v4();
        let resolved_inc_state = Uuid::new_v4();
        let open_alert_state = Uuid::new_v4();
        let resolved_alert_state = Uuid::new_v4();
        let incident_id = Uuid::new_v4();
        let alert_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi",
               "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation")
               VALUES ($1, 1, 'TryAgainProj', $2, TRUE, TRUE, TRUE)"#,
        )
        .bind(project_id)
        .bind(format!("try-again-{project_id}"))
        .execute(&pool)
        .await?;
        for (sid, name, is_resolved, order) in [
            (open_inc_state, "Investigating", false, 1),
            (resolved_inc_state, "Resolved", true, 2),
        ] {
            sqlx::query(
                r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                   "color", "isResolvedState", "order")
                   VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6)"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(format!("is-{sid}"))
            .bind(is_resolved)
            .bind(order)
            .execute(&pool)
            .await?;
        }
        for (sid, name, is_resolved, order) in [
            (open_alert_state, "Triggered", false, 1),
            (resolved_alert_state, "Resolved", true, 2),
        ] {
            sqlx::query(
                r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name",
                   "color", "isResolvedState", "order")
                   VALUES ($1, 1, $2, $3, '#ef4444', $4, $5)"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(is_resolved)
            .bind(order)
            .execute(&pool)
            .await?;
        }
        let inc_sev = Uuid::new_v4();
        let alert_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ef4444', 1)"#,
        )
        .bind(inc_sev)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1)"#,
        )
        .bind(alert_sev)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
               VALUES ($1, 1, $2, 'DB Pool Exhausted', 'db-pool-exhausted', $3, $4, 1)"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .bind(resolved_inc_state)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
               VALUES ($1, 1, $2, 'High Error Rate', $3, $4, 1)"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .bind(resolved_alert_state)
        .bind(alert_sev)
        .execute(&pool)
        .await?;

        let locks = Semaphore::in_process();

        // 1. Resolved incident & resolved alert are refused.
        assert!(matches!(
            try_again_for_subject(&pool, &locks, project_id, RuleEntity::Incident, incident_id)
                .await?,
            RemediationTryAgainOutcome::Refused(RemediationTryAgainRefusal::Resolved)
        ));
        assert!(matches!(
            try_again_for_subject(&pool, &locks, project_id, RuleEntity::Alert, alert_id).await?,
            RemediationTryAgainOutcome::Refused(RemediationTryAgainRefusal::Resolved)
        ));

        // Reopen incident & alert.
        sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
            .bind(incident_id)
            .bind(open_inc_state)
            .execute(&pool)
            .await?;
        sqlx::query(r#"UPDATE "Alert" SET "currentAlertStateId" = $2 WHERE "_id" = $1"#)
            .bind(alert_id)
            .bind(open_alert_state)
            .execute(&pool)
            .await?;

        // 2. WaitingForInvestigation decision refuses Try again.
        let waiting_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationDecision" ("_id", "version", "projectId", "incidentId", "stage", "entries")
               VALUES ($1, 1, $2, $3, 'WaitingForInvestigation', '[]'::jsonb)"#,
        )
        .bind(waiting_id)
        .bind(project_id)
        .bind(incident_id)
        .execute(&pool)
        .await?;
        assert!(matches!(
            try_again_for_subject(&pool, &locks, project_id, RuleEntity::Incident, incident_id)
                .await?,
            RemediationTryAgainOutcome::Refused(
                RemediationTryAgainRefusal::WaitingForInvestigation
            )
        ));
        sqlx::query(r#"DELETE FROM "AutoRemediationDecision" WHERE "_id" = $1"#)
            .bind(waiting_id)
            .execute(&pool)
            .await?;

        // 3. In-flight suggestions (Planning and Suggested) refuse Try again, whereas Dismissed allows it.
        let sug_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
               VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'Runbook')"#,
        )
        .bind(sug_id)
        .bind(project_id)
        .bind(incident_id)
        .execute(&pool)
        .await?;
        assert!(matches!(
            try_again_for_subject(&pool, &locks, project_id, RuleEntity::Incident, incident_id)
                .await?,
            RemediationTryAgainOutcome::Refused(RemediationTryAgainRefusal::FixInProgress)
        ));
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion" SET "status" = 'Suggested' WHERE "_id" = $1"#,
        )
        .bind(sug_id)
        .execute(&pool)
        .await?;
        assert!(matches!(
            try_again_for_subject(&pool, &locks, project_id, RuleEntity::Incident, incident_id)
                .await?,
            RemediationTryAgainOutcome::Refused(RemediationTryAgainRefusal::FixInProgress)
        ));
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion" SET "status" = 'Dismissed' WHERE "_id" = $1"#,
        )
        .bind(sug_id)
        .execute(&pool)
        .await?;

        // 4. Held lock refuses with Busy (and lock re-check inside lock catches concurrent decision).
        let held = locks
            .lock(LockRequest::new(
                REMEDIATION_RETRY_LOCK_NAMESPACE,
                remediation_retry_lock_key(incident_id),
            ))
            .await?;
        assert!(matches!(
            try_again_for_subject_with_acquire_timeout(
                &pool,
                &locks,
                project_id,
                RuleEntity::Incident,
                incident_id,
                StdDuration::from_millis(60),
            )
            .await?,
            RemediationTryAgainOutcome::Refused(RemediationTryAgainRefusal::Busy)
        ));

        // Concurrent caller waits on lock; while held, another decision lands -> re-check inside lock returns TooSoon.
        let pool_bg = pool.clone();
        let locks_bg = locks.clone();
        let waiter = tokio::spawn(async move {
            try_again_for_subject_with_acquire_timeout(
                &pool_bg,
                &locks_bg,
                project_id,
                RuleEntity::Incident,
                incident_id,
                StdDuration::from_secs(2),
            )
            .await
        });
        tokio::time::sleep(StdDuration::from_millis(40)).await;
        let eval_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationDecision" ("_id", "version", "projectId", "incidentId", "stage", "entries", "createdAt")
               VALUES ($1, 1, $2, $3, 'Evaluated', '[]'::jsonb, NOW())"#,
        )
        .bind(eval_id)
        .bind(project_id)
        .bind(incident_id)
        .execute(&pool)
        .await?;
        locks.release(&held).await?;
        assert!(matches!(
            waiter.await??,
            RemediationTryAgainOutcome::Refused(RemediationTryAgainRefusal::TooSoon)
        ));

        // 5. Recent Evaluated (< 30s) returns TooSoon; aging decision past 30s allows Evaluated.
        assert!(matches!(
            try_again_for_subject(&pool, &locks, project_id, RuleEntity::Incident, incident_id)
                .await?,
            RemediationTryAgainOutcome::Refused(RemediationTryAgainRefusal::TooSoon)
        ));
        sqlx::query(
            r#"UPDATE "AutoRemediationDecision" SET "createdAt" = NOW() - INTERVAL '60 seconds' WHERE "_id" = $1"#,
        )
        .bind(eval_id)
        .execute(&pool)
        .await?;
        assert!(matches!(
            try_again_for_subject(&pool, &locks, project_id, RuleEntity::Incident, incident_id)
                .await?,
            RemediationTryAgainOutcome::Evaluated
        ));
        // Alert with no prior decisions evaluates cleanly as well.
        assert!(matches!(
            try_again_for_subject(&pool, &locks, project_id, RuleEntity::Alert, alert_id).await?,
            RemediationTryAgainOutcome::Evaluated
        ));

        Ok(())
    }
}

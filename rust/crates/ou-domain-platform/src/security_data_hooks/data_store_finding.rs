//! `DataStoreFindingService`'s update hooks (Node's `DataStoreFindingService.ts` at
//! `9d77202ce4e`): findings are OneUptime's to write. What a person changes is whether a
//! finding is sensitive at all, and whether it holds what the scan - or OneUptime AI - was not
//! sure it holds: both decide the store's sensitivity and so its checks, so either change
//! queues the project's evaluation.
//!
//! A finding a person confirms counts as High confidence, and Low when the confirmation is
//! taken back. A person's decision is precedent for OneUptime AI's verdicts on findings like
//! it: when it was made is kept, and it is the person's, so a confirmation OneUptime AI made on
//! its own stops being its own. A finding marked not sensitive has OneUptime AI look again at
//! what the project's decisions say of its scans, a few minutes on.
//!
//! OneUptime never marks a finding not sensitive on its own, OneUptime AI included: a leak
//! marked as noise is a leak nobody looks at again. An update of OneUptime's own - root, with
//! no person - that would do it is refused, whoever wrote it.

use super::common::{id_of, now, select, SecurityDataHookDeps};
use super::data_rows::project_ids_of;
use super::data_security_jobs::{
    distinct, queue_data_security_evaluation, queue_data_security_scan_tuning,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{CarryForward, DbError, HookContext, ModelHooks, OnUpdate, UpdateBy};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// Why OneUptime's own write may not mark a finding not sensitive
/// (`ONLY_A_PERSON_MARKS_NOT_SENSITIVE_MESSAGE`).
pub const ONLY_A_PERSON_MARKS_NOT_SENSITIVE_MESSAGE: &str = "Only a person can mark a finding as not sensitive, with their reason. OneUptime and OneUptime AI never do it on their own.";

/// What a person's review of findings carries to after the update (`FindingUpdateCarry`).
#[derive(Debug, Default)]
struct FindingUpdateCarry {
    project_ids: Vec<String>,
    /// The rows a person confirmed, or took the confirmation back from.
    confirmation: Option<(Vec<String>, bool)>,
    /// The rows a person decided, or took a decision back from: when, or none.
    decision: Option<(Vec<String>, Option<DateTime<Utc>>)>,
    /// A person marked them not sensitive: what the scans could stop looking for.
    is_marked_not_sensitive: bool,
}

/// `updateColumnsByIdWithoutHooks` of a reviewed finding: its confidence when a person
/// confirmed it or took that back, when it was decided, and that the decision is the person's.
/// `updatedAt` refreshed; no hooks, no version.
async fn write_review(
    pool: &PgPool,
    id: &str,
    confidence: Option<&str>,
    decided_at: Option<DateTime<Utc>>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "DataStoreFinding"
           SET "confidence" = COALESCE($2, "confidence"),
               "decidedAt" = $3,
               "isConfirmedByAi" = FALSE,
               "updatedAt" = $4
           WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .bind(confidence)
    .bind(decided_at)
    .bind(now())
    .execute(pool)
    .await
    .map(|_| ())
}

/// `DataStoreFindingService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataStoreFindingHooks {
    deps: SecurityDataHookDeps,
}

impl DataStoreFindingHooks {
    /// The hooks, writing reviews and queueing their work in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for DataStoreFindingHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &update_by.data;
        let is_judged = data.contains_key("isSuppressed") || data.contains_key("isConfirmed");
        let marks_not_sensitive = data.get("isSuppressed") == Some(&Value::Bool(true));
        // OneUptime's own write never marks a finding not sensitive.
        if marks_not_sensitive && update_by.props.is_root && update_by.props.user_id.is_none() {
            return Err(DbError::BadData(
                ONLY_A_PERSON_MARKS_NOT_SENSITIVE_MESSAGE.to_string(),
            ));
        }
        if !is_judged || update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        if data.get("isSuppressed") == Some(&Value::Bool(false)) {
            update_by
                .data
                .insert("suppressedReason".to_string(), Value::Null);
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "projectId"]),
            )
            .await?;
        let ids: Vec<String> = rows.iter().filter_map(|row| id_of(row, "_id")).collect();
        let data = &update_by.data;
        let is_confirmed = data.get("isConfirmed").and_then(Value::as_bool);
        // Decided when it is marked either way; taken back when only undone.
        let is_decided = marks_not_sensitive || is_confirmed == Some(true);
        let carry = FindingUpdateCarry {
            project_ids: project_ids_of(&rows),
            confirmation: is_confirmed.map(|confirmed| (ids.clone(), confirmed)),
            decision: Some((ids, is_decided.then(now))),
            is_marked_not_sensitive: marks_not_sensitive,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    /// Once the person's update is written: each reviewed finding's confidence and decision,
    /// as OneUptime's own write, and the project's evaluation - and its scans' tuning, for a
    /// finding marked not sensitive - queued.
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<FindingUpdateCarry>() else {
            return Ok(());
        };
        let confirmed: Vec<&str> = carry
            .confirmation
            .as_ref()
            .map(|(ids, _)| ids.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let mut ids: Vec<&str> = carry
            .decision
            .as_ref()
            .map(|(ids, _)| ids.iter().map(String::as_str).collect())
            .unwrap_or_default();
        // A confirmation's rows that the decision did not list, written too.
        for id in &confirmed {
            if !ids.iter().any(|other| other.eq_ignore_ascii_case(id)) {
                ids.push(id);
            }
        }
        let confidence = carry.confirmation.as_ref().map(
            |(_, confirmed)| {
                if *confirmed {
                    "High"
                } else {
                    "Low"
                }
            },
        );
        let decided_at = carry.decision.as_ref().and_then(|(_, at)| *at);
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Err(DbError::Database(
                "The review could not be written: the database is not reachable from this process."
                    .to_string(),
            ));
        };
        for id in ids {
            let is_confirmed = confirmed.iter().any(|other| other.eq_ignore_ascii_case(id));
            write_review(pool, id, confidence.filter(|_| is_confirmed), decided_at)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
        }
        for project_id in distinct(carry.project_ids.iter().map(String::as_str)) {
            queue_data_security_evaluation(Some(pool), project_id).await;
            if carry.is_marked_not_sensitive {
                queue_data_security_scan_tuning(Some(pool), project_id).await;
            }
        }
        Ok(())
    }
}

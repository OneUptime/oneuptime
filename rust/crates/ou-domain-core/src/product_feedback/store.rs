//! What the product feedback routes read and write, as Node's
//! `ProductFeedbackService` does: as the server itself, the routes' own checks
//! being the gate. The answers are kept in `ProductFeedback`, the questions a
//! person was asked on their `User` record, and the switches on `GlobalConfig`.

use crate::product_feedback::ask_ai;
use crate::product_feedback::give_feedback::{
    read_give_feedback_setting, GiveFeedbackSetting, HelpChoice, ServerFeedbackSettings,
};
use crate::product_feedback::rules::{
    decide_feedback_question, is_docs_feedback_reason, read_asked_questions,
    summarize_docs_page_feedback, summarize_product_feedback, to_iso, with_asked_question,
    DocsPageRow, FeedbackQuestion, FeedbackQuestionDecision, ProductFeedbackKind,
    ProductFeedbackSubmission, SummaryRow, NEEDS_ATTENTION_GIVE_FEEDBACK_CATEGORIES,
    PRODUCT_FEEDBACK_DETAILS_WINDOW_MINUTES, PRODUCT_FEEDBACK_HARD_SCORE,
    PRODUCT_FEEDBACK_RETENTION_IN_DAYS, PRODUCT_FEEDBACK_SUMMARY_DAYS,
};
use crate::state::{CoreDomainState, HELP_AND_SUPPORT_FEATURE};
use crate::DomainError;
use chrono::{DateTime, Duration, Utc};
use ou_config::js;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder, Row as _};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The most answers the summary reads: far more than its window holds
/// (`PRODUCT_FEEDBACK_SUMMARY_MAX_ROWS`).
pub const PRODUCT_FEEDBACK_SUMMARY_MAX_ROWS: i64 = 10_000;

/// What a write by the server itself is stamped as having been made by
/// (`RecordActorType.System`).
const SYSTEM_ACTOR: &str = "System";

fn database(error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("reading or writing product feedback: {error}"))
}

/// The database the answers are kept in.
pub fn pool(state: &CoreDomainState) -> Result<&PgPool, DomainError> {
    state.store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(
            "Product feedback is kept in the database, which this server is not connected to."
                .to_string(),
        )
    })
}

fn now_of(ms: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_else(Utc::now)
}

/// This server's feedback settings, in one read (`getServerFeedbackSettings`):
/// whether it asks people at all - on unless a master admin turned it off -
/// its Admin Notification Email, and where a master admin sent Give feedback,
/// which counts only while the Enterprise Edition's Help and Support is
/// active. Whether the server can send email is read where that choice is an
/// address of the server's own, the one place it matters.
pub async fn server_feedback_settings(
    state: &CoreDomainState,
) -> Result<ServerFeedbackSettings, DomainError> {
    let row = sqlx::query(
        r#"SELECT "disableProductFeedback", "adminNotificationEmail", "helpAndSupport"
           FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool(state)?)
    .await
    .map_err(database)?;
    let (is_off, admin_notification_email, help_and_support) = match row {
        Some(row) => (
            row.try_get::<Option<bool>, _>("disableProductFeedback")
                .map_err(database)?
                .unwrap_or(false),
            row.try_get::<Option<String>, _>("adminNotificationEmail")
                .map_err(database)?,
            row.try_get::<Option<Value>, _>("helpAndSupport")
                .map_err(database)?,
        ),
        None => (false, None, None),
    };
    let give_feedback = if state
        .enterprise_features
        .is_feature_active(HELP_AND_SUPPORT_FEATURE)
    {
        read_give_feedback_setting(help_and_support.as_ref())
    } else {
        GiveFeedbackSetting::default()
    };
    let can_send_email = if give_feedback.choice == HelpChoice::Email {
        state.store.get_global_config().await?.email_configured
    } else {
        true
    };
    Ok(ServerFeedbackSettings {
        is_on: !is_off,
        admin_notification_email: admin_notification_email.filter(|email| !email.is_empty()),
        give_feedback,
        can_send_email,
    })
}

/// What the routes read of a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonRecord {
    /// Whether they switched OneUptime's questions off (`disableFeedbackQuestions`).
    pub disable_feedback_questions: bool,
    /// Their name.
    pub name: Option<String>,
    /// Their address.
    pub email: Option<String>,
    /// Whether they proved it is theirs.
    pub is_email_verified: bool,
}

/// The person `user_id`, or none.
pub async fn person(
    state: &CoreDomainState,
    user_id: Uuid,
) -> Result<Option<PersonRecord>, DomainError> {
    let row = sqlx::query(
        r#"SELECT "disableFeedbackQuestions", "name", "email", "isEmailVerified"
           FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool(state)?)
    .await
    .map_err(database)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(PersonRecord {
        disable_feedback_questions: row
            .try_get::<Option<bool>, _>("disableFeedbackQuestions")
            .map_err(database)?
            .unwrap_or(false),
        name: row.try_get("name").map_err(database)?,
        email: row.try_get("email").map_err(database)?,
        is_email_verified: row
            .try_get::<Option<bool>, _>("isEmailVerified")
            .map_err(database)?
            .unwrap_or(false),
    }))
}

/// Whether the project has an open incident or alert
/// (`isProjectInIncident`): one in a state of the project that is not
/// resolved, by the one rule (`ResolvedStateUtil`): the state flagged
/// resolved, or one placed at or after the first state flagged resolved, is
/// resolved.
async fn is_project_in_incident(
    connection: &mut PgConnection,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS (
               SELECT 1 FROM "Incident" record
               JOIN "IncidentState" state ON state."_id" = record."currentIncidentStateId"
               WHERE record."projectId" = $1 AND record."deletedAt" IS NULL
                 AND state."projectId" = $1 AND state."deletedAt" IS NULL
                 AND NOT (COALESCE(state."isResolvedState", FALSE)
                          OR COALESCE(state."order" >= (
                              SELECT MIN(resolved."order") FROM "IncidentState" resolved
                              WHERE resolved."projectId" = $1 AND resolved."deletedAt" IS NULL
                                AND resolved."isResolvedState" = TRUE), FALSE))
           ) OR EXISTS (
               SELECT 1 FROM "Alert" record
               JOIN "AlertState" state ON state."_id" = record."currentAlertStateId"
               WHERE record."projectId" = $1 AND record."deletedAt" IS NULL
                 AND state."projectId" = $1 AND state."deletedAt" IS NULL
                 AND NOT (COALESCE(state."isResolvedState", FALSE)
                          OR COALESCE(state."order" >= (
                              SELECT MIN(resolved."order") FROM "AlertState" resolved
                              WHERE resolved."projectId" = $1 AND resolved."deletedAt" IS NULL
                                AND resolved."isResolvedState" = TRUE), FALSE))
           )"#,
    )
    .bind(project_id)
    .fetch_one(connection)
    .await
}

/// Whether to ask the person the question `key` now (`ask`); when the answer
/// is to ask, the question is written down as asked on their record before it
/// is shown, so another tab or device does not ask it again. The record is
/// held while it is decided, so two asking at once do not both hear yes. The
/// project's incidents and alerts are read only when everything else says ask.
pub async fn ask(
    state: &CoreDomainState,
    user_id: Uuid,
    project_id: Option<Uuid>,
    key: &str,
    is_server_on: bool,
) -> Result<FeedbackQuestionDecision, DomainError> {
    let now_ms = state.now_ms();
    let mut transaction = pool(state)?.begin().await.map_err(database)?;
    let row = sqlx::query(
        r#"SELECT "disableFeedbackQuestions", "feedbackQuestionsAsked"
           FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL
           FOR UPDATE"#,
    )
    .bind(user_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(database)?;
    let (is_person_on, asked) = match &row {
        Some(row) => {
            let is_off = row
                .try_get::<Option<bool>, _>("disableFeedbackQuestions")
                .map_err(database)?
                .unwrap_or(false);
            let asked: Option<Value> = row.try_get("feedbackQuestionsAsked").map_err(database)?;
            (!is_off, read_asked_questions(asked.as_ref()))
        }
        None => (false, BTreeMap::new()),
    };
    let decide = |is_incident_open: bool| {
        decide_feedback_question(&FeedbackQuestion {
            key,
            is_server_on,
            is_person_on,
            asked: &asked,
            is_incident_open,
            now_ms,
        })
    };
    let mut decision = decide(false);
    if decision == FeedbackQuestionDecision::Ask {
        if let Some(project_id) = project_id {
            if is_project_in_incident(&mut *transaction, project_id)
                .await
                .map_err(database)?
            {
                decision = decide(true);
            }
        }
    }
    if decision == FeedbackQuestionDecision::Ask {
        sqlx::query(
            r#"UPDATE "User"
               SET "feedbackQuestionsAsked" = $2, "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(user_id)
        .bind(Value::Object(with_asked_question(&asked, key, now_ms)))
        .execute(&mut *transaction)
        .await
        .map_err(database)?;
    }
    transaction.commit().await.map_err(database)?;
    Ok(decision)
}

/// Keeps an answer: these fields and nothing else (`submit`). Its id.
pub async fn submit(
    state: &CoreDomainState,
    submission: &ProductFeedbackSubmission,
) -> Result<Uuid, DomainError> {
    let answer_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProductFeedback"
               ("_id", "kind", "topic", "score", "isPositive", "details", "page",
                "productVersion", "createdByActorType", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, now(), now())"#,
    )
    .bind(answer_id)
    .bind(submission.kind.as_str())
    .bind(&submission.topic)
    .bind(submission.score)
    .bind(submission.is_positive)
    .bind(submission.details.as_deref())
    .bind(&submission.page)
    .bind(&submission.version)
    .bind(SYSTEM_ACTOR)
    .execute(pool(state)?)
    .await
    .map_err(database)?;
    Ok(answer_id)
}

/// Adds the words written after a one-click answer (`addDetails`): only to an
/// answer of a setup or the check-in, given in the last
/// [`PRODUCT_FEEDBACK_DETAILS_WINDOW_MINUTES`], that has no words yet. Its id
/// is what proves it is the person's own: only they were given it. Whether
/// the words were added.
pub async fn add_details(
    state: &CoreDomainState,
    answer_id: Uuid,
    details: &str,
) -> Result<bool, DomainError> {
    let pool = pool(state)?;
    let row = sqlx::query(
        r#"SELECT "kind", "details", "createdAt" FROM "ProductFeedback"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(answer_id)
    .fetch_optional(pool)
    .await
    .map_err(database)?;
    let Some(row) = row else {
        return Ok(false);
    };
    let kind: Option<String> = row.try_get("kind").map_err(database)?;
    let kept: Option<String> = row.try_get("details").map_err(database)?;
    let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").map_err(database)?;
    let is_question = kind.as_deref().is_some_and(|kind| {
        kind == ProductFeedbackKind::SetupFlow.as_str()
            || kind == ProductFeedbackKind::CheckIn.as_str()
    });
    let window_ms = PRODUCT_FEEDBACK_DETAILS_WINDOW_MINUTES * 60 * 1000;
    let is_fresh = created_at
        .is_some_and(|created_at| state.now_ms() - created_at.timestamp_millis() <= window_ms);
    if kept.is_some_and(|kept| !kept.is_empty()) || !is_question || !is_fresh {
        return Ok(false);
    }
    let added = sqlx::query(
        r#"UPDATE "ProductFeedback"
           SET "details" = $2, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND ("details" IS NULL OR "details" = '')"#,
    )
    .bind(answer_id)
    .bind(details)
    .execute(pool)
    .await
    .map_err(database)?;
    Ok(added.rows_affected() > 0)
}

/// Deletes one answer for good, at once (`deleteAnswer`, #7366). Whether
/// there was one to delete.
pub async fn delete_answer(state: &CoreDomainState, answer_id: Uuid) -> Result<bool, DomainError> {
    let deleted = sqlx::query(r#"DELETE FROM "ProductFeedback" WHERE "_id" = $1"#)
        .bind(answer_id)
        .execute(pool(state)?)
        .await
        .map_err(database)?;
    Ok(deleted.rows_affected() > 0)
}

/// What the Admin Dashboard's list is filtered by (`getAdminList`'s data).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListFilters {
    /// One kind, or every kind.
    pub kind: Option<ProductFeedbackKind>,
    /// How many answers to pass over.
    pub skip: i64,
    /// How many answers the page holds.
    pub limit: i64,
    /// One topic, or every topic ("").
    pub topic: String,
    /// Only answers the person wrote something with.
    pub only_with_details: bool,
    /// Only answers that need attention.
    pub only_needs_attention: bool,
    /// Words to look for ("" for none).
    pub search: String,
}

/// `value` with what `ILIKE` reads as more than itself escaped
/// (`escapeLikePattern`).
fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// The filters as SQL, after `WHERE`.
fn push_filters(query: &mut QueryBuilder<Postgres>, filters: &ListFilters) {
    query.push(r#" WHERE "deletedAt" IS NULL"#);
    if let Some(kind) = filters.kind {
        query.push(r#" AND "kind" = "#).push_bind(kind.as_str());
    }
    let topic = js::substring(
        js::trim(&filters.topic),
        crate::product_feedback::rules::PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH,
    );
    if !topic.is_empty() {
        query.push(r#" AND "topic" = "#).push_bind(topic);
    }
    if filters.only_with_details {
        query.push(r#" AND "details" IS NOT NULL"#);
    }
    if filters.only_needs_attention {
        let categories: Vec<String> = NEEDS_ATTENTION_GIVE_FEEDBACK_CATEGORIES
            .iter()
            .map(|category| category.as_str().to_string())
            .collect();
        query
            .push(r#" AND ("score" <= "#)
            .push_bind(PRODUCT_FEEDBACK_HARD_SCORE)
            .push(r#" OR "isPositive" = FALSE OR ("kind" = "#)
            .push_bind(ProductFeedbackKind::General.as_str())
            .push(r#" AND "topic" = ANY("#)
            .push_bind(categories)
            .push(")))");
    }
    let search = js::substring(
        js::trim(&filters.search),
        crate::product_feedback::rules::PRODUCT_FEEDBACK_SEARCH_MAX_LENGTH,
    );
    let search = js::trim(&search.to_lowercase()).to_string();
    if !search.is_empty() {
        let pattern = format!("%{}%", escape_like(&search));
        query.push(" AND (");
        for (index, column) in ["details", "topic", "page", "productVersion", "reason"]
            .iter()
            .enumerate()
        {
            if index > 0 {
                query.push(" OR ");
            }
            query
                .push(format!(r#"CAST("{column}" AS TEXT) ILIKE "#))
                .push_bind(pattern.clone());
        }
        query.push(")");
    }
}

/// One page of answers, newest first, and how many there are with the filters
/// (`getAdminList`): `{ items, count }`.
pub async fn admin_list(
    state: &CoreDomainState,
    filters: &ListFilters,
) -> Result<Value, DomainError> {
    let pool = pool(state)?;
    let mut select = QueryBuilder::<Postgres>::new(
        r#"SELECT "_id", "kind", "topic", "score", "isPositive", "details", "reason", "page",
                  "productVersion", "createdAt" FROM "ProductFeedback""#,
    );
    push_filters(&mut select, filters);
    select
        .push(r#" ORDER BY "createdAt" DESC, "_id" DESC LIMIT "#)
        .push_bind(filters.limit)
        .push(" OFFSET ")
        .push_bind(filters.skip);
    let rows = select.build().fetch_all(pool).await.map_err(database)?;
    let mut counting = QueryBuilder::<Postgres>::new(r#"SELECT COUNT(*) FROM "ProductFeedback""#);
    push_filters(&mut counting, filters);
    let count: i64 = counting
        .build_query_scalar::<i64>()
        .fetch_one(pool)
        .await
        .map_err(database)?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(database)?;
        let kind: Option<String> = row.try_get("kind").map_err(database)?;
        let topic: Option<String> = row.try_get("topic").map_err(database)?;
        let score: Option<i16> = row.try_get("score").map_err(database)?;
        let is_positive: Option<bool> = row.try_get("isPositive").map_err(database)?;
        let details: Option<String> = row.try_get("details").map_err(database)?;
        let reason: Option<String> = row.try_get("reason").map_err(database)?;
        let page: Option<String> = row.try_get("page").map_err(database)?;
        let version: Option<String> = row.try_get("productVersion").map_err(database)?;
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").map_err(database)?;
        items.push(json!({
            "id": id.to_string(),
            "kind": kind.unwrap_or_default(),
            "topic": topic.unwrap_or_default(),
            "score": score,
            "isPositive": is_positive,
            "details": details.filter(|details| !details.is_empty()),
            "reason": reason.filter(|reason| is_docs_feedback_reason(reason)),
            "page": page.unwrap_or_default(),
            "version": version.unwrap_or_default(),
            "createdAt": created_at
                .map(|at| to_iso(at.timestamp_millis()))
                .unwrap_or_default(),
        }));
    }
    Ok(json!({ "items": items, "count": count }))
}

/// The answers of the last [`PRODUCT_FEEDBACK_SUMMARY_DAYS`] days, by
/// question; "Was this page helpful?" by docs page; and Ask AI's thumbs
/// (`getAdminSummary`).
pub async fn admin_summary(state: &CoreDomainState) -> Result<Value, DomainError> {
    let pool = pool(state)?;
    let since = now_of(state.now_ms()) - Duration::days(PRODUCT_FEEDBACK_SUMMARY_DAYS);
    let rows = sqlx::query(
        r#"SELECT "kind", "topic", "score", "isPositive", "details", "reason"
           FROM "ProductFeedback"
           WHERE "createdAt" >= $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(since)
    .bind(PRODUCT_FEEDBACK_SUMMARY_MAX_ROWS)
    .fetch_all(pool)
    .await
    .map_err(database)?;
    let mut answers = Vec::with_capacity(rows.len());
    let mut docs = Vec::new();
    for row in rows {
        let kind: Option<String> = row.try_get("kind").map_err(database)?;
        let topic: Option<String> = row.try_get("topic").map_err(database)?;
        let score: Option<i16> = row.try_get("score").map_err(database)?;
        let is_positive: Option<bool> = row.try_get("isPositive").map_err(database)?;
        let details: Option<String> = row.try_get("details").map_err(database)?;
        let reason: Option<String> = row.try_get("reason").map_err(database)?;
        let kind = kind.unwrap_or_default();
        let topic = topic.unwrap_or_default();
        if kind == ProductFeedbackKind::DocsPage.as_str() {
            docs.push(DocsPageRow {
                page: topic.clone(),
                is_helpful: is_positive,
                reason: reason.filter(|reason| !reason.is_empty()),
            });
        }
        answers.push(SummaryRow {
            kind,
            topic,
            score: score.map(i64::from),
            is_positive,
            has_details: details.is_some_and(|details| !details.is_empty()),
        });
    }
    let topics: Vec<Value> = summarize_product_feedback(&answers)
        .iter()
        .map(|summary| summary.to_json())
        .collect();
    let docs_pages: Vec<Value> = summarize_docs_page_feedback(&docs)
        .iter()
        .map(|summary| summary.to_json())
        .collect();
    let ask_ai = ask_ai::ask_ai_ratings(pool, since, state.config.billing_enabled)
        .await
        .map_err(database)?;
    Ok(json!({
        "sinceDays": PRODUCT_FEEDBACK_SUMMARY_DAYS,
        "retentionInDays": PRODUCT_FEEDBACK_RETENTION_IN_DAYS,
        "topics": topics,
        "docsPages": docs_pages,
        "askAi": ask_ai,
    }))
}

/// The name of the project `project_id`, or none where there is none.
pub async fn project_name(
    state: &CoreDomainState,
    project_id: Uuid,
) -> Result<Option<String>, DomainError> {
    sqlx::query_scalar::<_, String>(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool(state)?)
    .await
    .map_err(database)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_ilike_reads_as_more_than_itself_is_escaped() {
        assert_eq!(escape_like(r"100% of a_b\c"), r"100\% of a\_b\\c");
        assert_eq!(escape_like("plain"), "plain");
    }

    #[test]
    fn the_lists_filters_are_written_as_sql_with_their_values_bound() {
        let mut query = QueryBuilder::<Postgres>::new("SELECT 1 FROM x");
        push_filters(
            &mut query,
            &ListFilters {
                kind: Some(ProductFeedbackKind::General),
                skip: 0,
                limit: 25,
                topic: "  broken ".into(),
                only_with_details: true,
                only_needs_attention: true,
                search: " SLO ".into(),
            },
        );
        let sql = query.sql().as_str().to_string();
        assert!(sql.contains(r#""kind" = $1"#), "{sql}");
        assert!(sql.contains(r#""topic" = $2"#), "{sql}");
        assert!(sql.contains(r#""details" IS NOT NULL"#), "{sql}");
        assert!(
            sql.contains(
                r#"("score" <= $3 OR "isPositive" = FALSE OR ("kind" = $4 AND "topic" = ANY($5)))"#
            ),
            "{sql}"
        );
        assert!(sql.contains(r#"CAST("reason" AS TEXT) ILIKE $10"#), "{sql}");
        let mut bare = QueryBuilder::<Postgres>::new("SELECT 1 FROM x");
        push_filters(&mut bare, &ListFilters::default());
        assert_eq!(
            bare.sql().as_str(),
            r#"SELECT 1 FROM x WHERE "deletedAt" IS NULL"#
        );
    }
}

//! The Replay Access Log (`RumSessionReplayViewService.ts`): who watched which recording, when,
//! why, and from where.

use super::access::{ReplayApplication, ReplayReader};
use super::body::read_optional_object_id;
use super::*;

/// How many characters a column of short text holds, and one of long text (`ColumnLength`).
const SHORT_TEXT: usize = 100;
const LONG_TEXT: usize = 500;

/// Writes that `reader` watches a recording, and gives the entry's id. A live session that is
/// refreshed goes on under the entry the reader's playback began with.
///
/// An entry that cannot be written ends the request, so nobody watches a recording without it
/// being known.
pub(super) async fn record_view(
    state: &AnalyticsApiState,
    request: &RequestCaller,
    reader: &ReplayReader,
    application: &ReplayApplication,
    session_id: &str,
    body: &Map<String, Value>,
) -> Result<Uuid, AnalyticsApiError> {
    let pool = pg_pool_required(state)?;
    let not_written = |error: sqlx::Error| {
        AnalyticsApiError::Internal(format!("The Replay Access Log was not written: {error}"))
    };
    let user_id = reader.user_id();

    let is_refresh = body.get("isRefresh").and_then(Value::as_bool) == Some(true);
    let refreshed = if is_refresh {
        read_optional_object_id(body, "viewId")?
    } else {
        None
    };
    if let (Some(refreshed), Some(user_id)) = (refreshed, user_id) {
        let own: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "RumSessionReplayView"
               WHERE "_id" = $1::uuid
                 AND "projectId" = $2::uuid
                 AND "rumApplicationId" = $3::uuid
                 AND "sessionId" = $4
                 AND "viewedByUserId" = $5
                 AND "deletedAt" IS NULL"#,
        )
        .bind(refreshed)
        .bind(reader.project_id())
        .bind(&application.id)
        .bind(session_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .map_err(not_written)?;
        if let Some(own) = own {
            return Ok(own);
        }
    }

    let said = |key: &str, length: usize| {
        let text = body.get(key).and_then(Value::as_str)?;
        storable(text, length)
    };
    let incident_id = said("linkedIncidentId", SHORT_TEXT).and_then(|id| Uuid::parse_str(&id).ok());
    let client_ip = request.client_ip(state);
    let user_agent = request.user_agent();
    // An incident the project does not have is left out, not refused: who watched is recorded
    // whatever the request says about why.
    sqlx::query_scalar(
        r#"INSERT INTO "RumSessionReplayView" (
               "version", "projectId", "rumApplicationId", "sessionId", "viewedAt",
               "secondsWatched", "viewedByUserId", "viewedByApiKeyId", "ipAddress", "userAgent",
               "accessReason", "linkedExceptionFingerprint", "linkedIncidentId",
               "createdByUserId", "createdByActorType"
           ) VALUES (
               1, $1::uuid, $2::uuid, $3, NOW(),
               0, $4, $5, $6, $7,
               $8, $9,
               (SELECT "_id" FROM "Incident" WHERE "_id" = $10 AND "projectId" = $1::uuid),
               $4, $11
           )
           RETURNING "_id""#,
    )
    .bind(reader.project_id())
    .bind(&application.id)
    .bind(session_id)
    .bind(user_id)
    .bind(reader.api_key_id())
    .bind(client_ip.and_then(|address| storable(&address, SHORT_TEXT)))
    .bind(user_agent.and_then(|name| storable(&name, LONG_TEXT)))
    .bind(said("accessReason", LONG_TEXT))
    .bind(said("linkedExceptionFingerprint", SHORT_TEXT))
    .bind(incident_id)
    .bind(if user_id.is_some() { "User" } else { "System" })
    .fetch_one(pool)
    .await
    .map_err(not_written)
}

/// `text` as a column of `length` characters takes it, so that nothing a request says about itself
/// can fail the write: cut, and without NUL, which PostgreSQL refuses. `None` when nothing is left.
fn storable(text: &str, length: usize) -> Option<String> {
    let text: String = text
        .trim()
        .chars()
        .filter(|character| *character != '\0')
        .take(length)
        .collect();
    (!text.is_empty()).then_some(text)
}

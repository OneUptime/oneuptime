//! Whom the editing sessions of postmortems mentioned first, from the moment a session is closed
//! until they are told (#17819). The lines are written with the closing of their session: a server
//! that stops right after it leaves them to the next run. Whoever tells somebody takes the line
//! first, so nobody is told twice, however many servers settle a postmortem at the same time.

use super::*;

/// How many lines a run takes; the rest are taken by the next.
const LINES_PER_RUN: i64 = 200;

const KEEP: &str = r#"INSERT INTO "ou_postmortem_mentions" ("project_id", "incident_id", "mentioned_by", "people", "context") VALUES ($1, $2, $3, $4, $5)"#;

const READ: &str = r#"SELECT "id", "project_id", "incident_id", "mentioned_by", "people", "context" FROM "ou_postmortem_mentions" WHERE $1::uuid IS NULL OR "incident_id" = $1 ORDER BY "id" LIMIT $2"#;

const TAKE: &str = r#"DELETE FROM "ou_postmortem_mentions" WHERE "id" = $1"#;

/// Keeps `dispatches` until they are told.
pub(super) async fn keep(
    connection: &mut PgConnection,
    dispatches: &[PostmortemMentionDispatch],
) -> Result<(), PostmortemDocumentRefusal> {
    let id = |id: &String| Uuid::try_parse(id).ok();
    for dispatch in dispatches {
        let people: Vec<Uuid> = dispatch.user_ids.iter().filter_map(id).collect();
        sqlx::query(KEEP)
            .bind(Uuid::try_parse(&dispatch.project_id).map_err(failed)?)
            .bind(Uuid::try_parse(&dispatch.incident_id).map_err(failed)?)
            .bind(dispatch.mentioned_by_user_id.as_ref().and_then(id))
            .bind(people)
            .bind(&dispatch.context_text)
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
    }
    Ok(())
}

/// The dispatches nobody told yet, of `incident` or else of every incident, oldest first, each
/// with the line it is kept in.
pub(super) async fn read(
    pool: &PgPool,
    incident: Option<Uuid>,
) -> Result<Vec<(i64, PostmortemMentionDispatch)>, PostmortemDocumentRefusal> {
    let lines = sqlx::query(READ)
        .bind(incident)
        .bind(LINES_PER_RUN)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
    let mut waiting = Vec::with_capacity(lines.len());
    for line in lines {
        let project: Uuid = line.try_get("project_id").map_err(failed)?;
        let incident: Uuid = line.try_get("incident_id").map_err(failed)?;
        let by: Option<Uuid> = line.try_get("mentioned_by").map_err(failed)?;
        let people: Vec<Uuid> = line.try_get("people").map_err(failed)?;
        let dispatch = PostmortemMentionDispatch {
            project_id: project.to_string(),
            incident_id: incident.to_string(),
            mentioned_by_user_id: by.map(|by| by.to_string()),
            user_ids: people.iter().map(Uuid::to_string).collect(),
            context_text: line.try_get("context").map_err(failed)?,
        };
        waiting.push((line.try_get("id").map_err(failed)?, dispatch));
    }
    Ok(waiting)
}

/// Takes `line`: whether it was there still, so that whoever took it is the one who tells them.
pub(super) async fn take(pool: &PgPool, line: i64) -> Result<bool, PostmortemDocumentRefusal> {
    let taken = sqlx::query(TAKE)
        .bind(line)
        .execute(pool)
        .await
        .map_err(failed)?;
    Ok(taken.rows_affected() > 0)
}

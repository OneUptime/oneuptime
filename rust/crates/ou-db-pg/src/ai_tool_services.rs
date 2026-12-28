//! The services that hold what people wrote to their company's AI tools. A connection to such a
//! tool (`LlmObservabilityConnection`) brings the conversations in under a service of its own,
//! and only the project's owners and admins read them, unless the connection lets everyone read
//! them (Node's `LlmConversationPrivacy`).
//!
//! The conversations are kept as long as the project keeps its traces: longer, it may be, than the
//! row of a connection that was removed, or of a service that was deleted. So the services are
//! listed in `ou_ai_tool_services`, which no clean-up takes, from before the first conversation is
//! stored until the project is deleted (#18638).
//!
//! The upgrade lists those there are. One whose row is gone, like its connection's, is found in the
//! project's traces: `ou_ai_tool_unread_projects` says whose are still to be looked through.

use sqlx::PgPool;
use uuid::Uuid;

/// The providers whose connections bring in what a company's people wrote to its AI tools
/// (`LlmConnectionKind.CompanyTool`).
pub const COMPANY_TOOL_PROVIDERS: [&str; 2] = ["claude-enterprise", "microsoft-365-copilot"];

/// The services of `project_id` whose conversations only its owners and admins read
/// (`LlmConversationPrivacy.getRestrictedServiceIds`): those of every company tool ever connected,
/// unless its connection lets everyone read them, or did when its row was cleaned up. One whose
/// service is not listed yet, as another release's server leaves it, counts too.
///
/// # Errors
///
/// When they cannot be read. Nobody but an owner or an admin may read a trace then.
pub async fn restricted_ai_services(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT s."service_id"
             FROM "ou_ai_tool_services" s
            WHERE s."project_id" = $1 AND NOT s."everyone"
              AND NOT EXISTS (
                    SELECT 1 FROM "LlmObservabilityConnection" c
                     WHERE c."_id" = s."connection_id" AND c."conversationReaders" = 'everyone')
           UNION
           SELECT c."serviceId"
             FROM "LlmObservabilityConnection" c
            WHERE c."projectId" = $1 AND c."serviceId" IS NOT NULL
              AND c."provider" = ANY($2) AND c."conversationReaders" <> 'everyone'
            ORDER BY 1"#,
    )
    .bind(project_id)
    .bind(&COMPANY_TOOL_PROVIDERS[..])
    .fetch_all(pool)
    .await
}

/// Lists `service_id` as the one a company tool's connection writes to: called before each time
/// conversations are stored in it.
///
/// # Errors
///
/// When it cannot be written. Nothing may be stored in the service then.
pub async fn list_ai_tool_service(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    service_id: Uuid,
) -> Result<(), sqlx::Error> {
    // The upgrade may have listed a service before its connection named it.
    sqlx::query(
        r#"INSERT INTO "ou_ai_tool_services" AS s ("project_id", "service_id", "connection_id")
           VALUES ($1, $2, $3)
           ON CONFLICT ("project_id", "service_id")
           DO UPDATE SET "connection_id" = EXCLUDED."connection_id"
           WHERE s."connection_id" IS NULL"#,
    )
    .bind(project_id)
    .bind(service_id)
    .bind(connection_id)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Called before `connections` are deleted, `for_good` when their rows go too: who could read what
/// they brought in still can afterwards. The services of a company tool are listed, if they are not
/// yet, and a line says itself that everyone reads its service once the connection's row cannot.
///
/// # Errors
///
/// When the list cannot be written. The connections must stay then.
pub async fn keep_readers_of_deleted_connections(
    pool: &PgPool,
    connections: &[Uuid],
    for_good: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "ou_ai_tool_services" ("project_id", "service_id", "connection_id")
           SELECT "projectId", "serviceId", "_id"
             FROM "LlmObservabilityConnection"
            WHERE "_id" = ANY($1) AND "serviceId" IS NOT NULL AND "provider" = ANY($2)
           ON CONFLICT DO NOTHING"#,
    )
    .bind(connections)
    .bind(&COMPANY_TOOL_PROVIDERS[..])
    .execute(pool)
    .await?;
    if for_good {
        sqlx::query(
            r#"UPDATE "ou_ai_tool_services" s SET "everyone" = TRUE
                 FROM "LlmObservabilityConnection" c
                WHERE c."_id" = ANY($1) AND c."_id" = s."connection_id"
                  AND c."conversationReaders" = 'everyone'"#,
        )
        .bind(connections)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// A project whose traces are still to be looked through for the services of AI tools, and are now.
/// It is to be tried again, after the others and in ten minutes at the earliest, until
/// [`list_services_in_traces`] says what they name.
///
/// # Errors
///
/// When the list cannot be read or written.
pub async fn next_unread_project(pool: &PgPool) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"UPDATE "ou_ai_tool_unread_projects" SET "tried_at" = now()
            WHERE "project_id" = (
                  SELECT "project_id" FROM "ou_ai_tool_unread_projects"
                   WHERE "tried_at" IS NULL OR "tried_at" < now() - interval '10 minutes'
                   ORDER BY "tried_at" NULLS FIRST, "project_id"
                   LIMIT 1
                   FOR UPDATE SKIP LOCKED)
        RETURNING "project_id""#,
    )
    .fetch_optional(pool)
    .await
}

/// Those of `services` that have no line in `project_id` yet.
///
/// # Errors
///
/// When the list cannot be read.
pub async fn services_not_listed(
    pool: &PgPool,
    project_id: Uuid,
    services: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT f."service_id" FROM UNNEST($2::uuid[]) AS f("service_id")
            WHERE NOT EXISTS (
                  SELECT 1 FROM "ou_ai_tool_services" s
                   WHERE s."project_id" = $1 AND s."service_id" = f."service_id")"#,
    )
    .bind(project_id)
    .bind(services)
    .fetch_all(pool)
    .await
}

/// Lists the services that the traces of `project_id` name as an AI tool's, each with the connection
/// they name, which says who reads them if it is there still. The project is not to be looked
/// through again. Answers how many had no line yet.
///
/// # Errors
///
/// When the list cannot be written. The project's traces are to be looked through again then.
pub async fn list_services_in_traces(
    pool: &PgPool,
    project_id: Uuid,
    found: &[(Uuid, Option<Uuid>)],
) -> Result<u64, sqlx::Error> {
    let (services, connections): (Vec<Uuid>, Vec<Option<Uuid>>) = found.iter().copied().unzip();
    let listed = sqlx::query(
        r#"WITH looked_through AS (
               DELETE FROM "ou_ai_tool_unread_projects" WHERE "project_id" = $1)
           INSERT INTO "ou_ai_tool_services" ("project_id", "service_id", "connection_id")
           SELECT $1, f."service_id", c."_id"
             FROM UNNEST($2::uuid[], $3::uuid[]) AS f("service_id", "connection_id")
             LEFT JOIN "LlmObservabilityConnection" c
               ON c."_id" = f."connection_id" AND c."projectId" = $1
           ON CONFLICT DO NOTHING"#,
    )
    .bind(project_id)
    .bind(services)
    .bind(connections)
    .execute(pool)
    .await?;
    Ok(listed.rows_affected())
}

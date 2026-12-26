//! A cloud connection's own telemetry service (Node's `CloudConnectionService.ensureTelemetryService`):
//! the `Service` everything the connection delivers is filed under - what its reads of the
//! cloud's monitoring find, and what the cloud streams to it - named after the connection,
//! made the first time it is needed and linked to the connection (`CloudConnection.serviceId`).

use ou_db_pg::{announce_insert, Slug};
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use rand::Rng;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::service_resolution::SERVICE_COLORS;

/// What each change of a cloud connection's stream keys is announced under, and that it was paused
/// or deleted: every server's ingest keeps a connection that streams for a minute, and reads it
/// again when it hears of one.
pub const CLOUD_STREAM_GENERATION_NAMESPACE: &str = "cloud-stream-connection-generation";

/// A connection, and its service by the name that telemetry finds that by: it stays when a person
/// calls the service otherwise.
const CONNECTION_FOR_SERVICE_SQL: &str = r#"SELECT c."projectId"::text AS project_id, c.name AS conn_name, c."serviceId"::text AS service_id, COALESCE(s."telemetryServiceName", s.name) AS service_name FROM "CloudConnection" c LEFT JOIN "Service" s ON s._id = c."serviceId" AND s."deletedAt" IS NULL WHERE c._id = $1::uuid AND c."deletedAt" IS NULL LIMIT 1"#;
const FIND_SERVICE_BY_NAME_SQL: &str = r#"SELECT _id::text FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND (LOWER(name) = LOWER($2) OR LOWER("telemetryServiceName") = LOWER($2)) LIMIT 1"#;
const CREATE_SERVICE_SQL: &str = r#"INSERT INTO "Service" ("projectId", name, slug, description, "telemetryServiceName", "serviceColor", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $5, $2, $4, 1, 'System') RETURNING _id::text"#;
const LINK_CONNECTION_SERVICE_SQL: &str = r#"UPDATE "CloudConnection" SET "serviceId" = $1::uuid WHERE _id = $2::uuid AND "deletedAt" IS NULL"#;

/// What a cloud connection's new telemetry service is described as: the metrics of the
/// connection, named by its name or else by the service's.
pub fn service_description(connection_name: Option<&str>, service_name: &str) -> String {
    let named = connection_name
        .filter(|name| !name.is_empty())
        .unwrap_or(service_name);
    format!("The metrics the cloud connection \"{named}\" reads.")
}

/// A name for the connection's service no service of the project has: the connection's name,
/// then with a number, then with a short random suffix.
async fn unique_service_name(
    pool: &PgPool,
    project_id: &str,
    base_name: &str,
) -> Result<String, sqlx::Error> {
    let trimmed: String = base_name.trim().chars().take(90).collect();
    let base = if trimmed.is_empty() {
        "Cloud".to_string()
    } else {
        trimmed
    };
    for index in 1..=25usize {
        let candidate = if index == 1 {
            base.clone()
        } else {
            format!("{base} {index}")
        };
        let taken: Option<String> = sqlx::query_scalar(FIND_SERVICE_BY_NAME_SQL)
            .bind(project_id)
            .bind(&candidate)
            .fetch_optional(pool)
            .await?;
        if taken.is_none() {
            return Ok(candidate);
        }
    }
    let suffix: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(6)
        .collect();
    Ok(format!("{base} {suffix}"))
}

/// The name of connection `connection_id`'s telemetry service, made and linked when it has
/// none (with its feed line, as `ServiceService` wrote it for a connection's service); none
/// for a connection that is gone.
pub async fn ensure_cloud_connection_service(
    pool: &PgPool,
    connection_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let Some(row) = sqlx::query(CONNECTION_FOR_SERVICE_SQL)
        .bind(connection_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    if let Some(existing_name) = row
        .try_get::<Option<String>, _>("service_name")?
        .filter(|name| !name.trim().is_empty())
    {
        return Ok(Some(existing_name));
    }
    let project_id: String = row.try_get("project_id")?;
    let connection_name: Option<String> = row.try_get("conn_name")?;
    let base_name = connection_name
        .clone()
        .unwrap_or_else(|| "Cloud".to_string());
    let service_name = unique_service_name(pool, &project_id, &base_name).await?;
    let slug = Slug::get_slug(&service_name, Some(100));
    let color = SERVICE_COLORS[rand::thread_rng().gen_range(0..SERVICE_COLORS.len())];
    let mut transaction = pool.begin().await?;
    let service_id: String = sqlx::query_scalar(CREATE_SERVICE_SQL)
        .bind(&project_id)
        .bind(&service_name)
        .bind(&slug)
        .bind(color)
        .bind(service_description(
            connection_name.as_deref(),
            &service_name,
        ))
        .fetch_one(&mut *transaction)
        .await?;
    queue_rules_of_discovered_resource(&mut transaction, "Service", &project_id, &service_id)
        .await?;
    transaction.commit().await?;
    // Its feed says how it came, and its project's label and owner rules are applied
    // (`ServiceService.onCreateSuccess`).
    write_discovered_line_in(pool, "Service", &service_id).await;
    apply_rules_to_discovered_resource(pool, "Service", &project_id, &service_id).await;
    announce_insert("Service", Uuid::parse_str(&service_id).ok().as_slice()).await;
    sqlx::query(LINK_CONNECTION_SERVICE_SQL)
        .bind(&service_id)
        .bind(connection_id)
        .execute(pool)
        .await?;
    Ok(Some(service_name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_model_hooks::resource_rules::testing::seed;

    #[test]
    fn a_connections_service_is_described_by_the_connections_name() {
        assert_eq!(
            service_description(Some("prod"), "prod 2"),
            "The metrics the cloud connection \"prod\" reads."
        );
        assert_eq!(
            service_description(None, "Cloud"),
            "The metrics the cloud connection \"Cloud\" reads."
        );
    }

    #[tokio::test]
    async fn ensure_cloud_connection_service_creates_reuses_and_disambiguates_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let missing = ensure_cloud_connection_service(&pool, &Uuid::new_v4().to_string()).await?;
        assert_eq!(missing, None);

        let project_id = Uuid::new_v4();
        let conn1 = Uuid::new_v4();
        let conn2 = Uuid::new_v4();
        let conn_blank = Uuid::new_v4();

        seed(
            &pool,
            &project_id.to_string(),
            "Project",
            serde_json::json!({ "_id": project_id, "name": "CloudConn", "slug": "cloud-conn" }),
        )
        .await?;

        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        for (cid, name) in [(conn1, "prod"), (conn2, "prod"), (conn_blank, "   ")] {
            sqlx::query(
                r#"INSERT INTO "CloudConnection"
                   ("_id", "projectId", "name", "provider", "isEnabled", "secrets", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'AWS', TRUE, '{}', 1, NOW(), NOW())"#,
            )
            .bind(cid)
            .bind(project_id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;

        // First call creates the service and links CloudConnection.serviceId.
        let told = ou_db_pg::testing::ToldWorkflows::install(&pool);
        let created = ensure_cloud_connection_service(&pool, &conn1.to_string()).await?;
        assert_eq!(created.as_deref(), Some("prod"));

        // Second call returns the existing linked service name directly.
        let reused = ensure_cloud_connection_service(&pool, &conn1.to_string()).await?;
        assert_eq!(reused.as_deref(), Some("prod"));
        // The workflows that wait for a new service started on it once.
        assert_eq!(told.created("Service").len(), 1);

        // A person calls the service otherwise: its telemetry finds it as before.
        sqlx::query(
            r#"UPDATE "Service" SET "name" = 'Production' WHERE "telemetryServiceName" = 'prod'"#,
        )
        .execute(&pool)
        .await?;
        let renamed = ensure_cloud_connection_service(&pool, &conn1.to_string()).await?;
        assert_eq!(renamed.as_deref(), Some("prod"));

        // Second connection with the same name gets disambiguated ("prod 2").
        let second = ensure_cloud_connection_service(&pool, &conn2.to_string()).await?;
        assert_eq!(second.as_deref(), Some("prod 2"));

        // Blank connection name falls back to "Cloud".
        let blank = ensure_cloud_connection_service(&pool, &conn_blank.to_string()).await?;
        assert_eq!(blank.as_deref(), Some("Cloud"));

        // Exhaust all 1..=25 candidates to exercise the random suffix fallback.
        for idx in 1..=25usize {
            let candidate = if idx == 1 {
                "busy".to_string()
            } else {
                format!("busy {idx}")
            };
            let mut tx = pool.begin().await?;
            sqlx::query("SET LOCAL session_replication_role = replica")
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                r#"INSERT INTO "Service"
                   ("_id", "projectId", "name", "slug", "isArchived", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, FALSE, 1, NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(&candidate)
            .bind(format!("busy-{idx}"))
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        let fallback = unique_service_name(&pool, &project_id.to_string(), "busy").await?;
        assert!(fallback.starts_with("busy "));
        assert_eq!(fallback.len(), "busy ".len() + 6);
        Ok(())
    }
}

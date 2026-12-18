//! A cloud connection's own telemetry service (Node's `CloudConnectionService.ensureTelemetryService`):
//! the `Service` everything the connection delivers is filed under - what its reads of the
//! cloud's monitoring find, and what the cloud streams to it - named after the connection,
//! made the first time it is needed and linked to the connection (`CloudConnection.serviceId`).

use ou_db_pg::Slug;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use rand::Rng;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::service_resolution::SERVICE_COLORS;

const CONNECTION_FOR_SERVICE_SQL: &str = r#"SELECT c."projectId"::text AS project_id, c.name AS conn_name, c."serviceId"::text AS service_id, s.name AS service_name FROM "CloudConnection" c LEFT JOIN "Service" s ON s._id = c."serviceId" AND s."deletedAt" IS NULL WHERE c._id = $1::uuid AND c."deletedAt" IS NULL LIMIT 1"#;
const FIND_SERVICE_BY_NAME_SQL: &str = r#"SELECT _id::text FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = LOWER($2) LIMIT 1"#;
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
    let service_id: String = sqlx::query_scalar(CREATE_SERVICE_SQL)
        .bind(&project_id)
        .bind(&service_name)
        .bind(&slug)
        .bind(color)
        .bind(service_description(
            connection_name.as_deref(),
            &service_name,
        ))
        .fetch_one(pool)
        .await?;
    // Its feed says how it came, and its project's label and owner rules are applied
    // (`ServiceService.onCreateSuccess`).
    write_discovered_line_in(pool, "Service", &service_id).await;
    apply_rules_to_discovered_resource(pool, "Service", &project_id, &service_id).await;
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
}

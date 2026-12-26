//! What the tests of the jobs that tell people share.

use crate::catalog::DomainExecutorRegistry;
use crate::cron::WorkerJobContext;
use crate::execution::JobDeadline;
use crate::queues::QueueName;
use ou_db_pg::find_table;
use ou_db_pg::testing::{any_record, store_record};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Stores a record of `table` in `project` with `values`, and beside them only what the database
/// asks for: its id.
pub async fn seed(
    pool: &PgPool,
    project: Uuid,
    table: &str,
    values: Value,
) -> Result<Uuid, String> {
    let descriptor = find_table(table).ok_or_else(|| format!("no table is named {table}"))?;
    let id = (values["_id"].as_str())
        .and_then(|id| Uuid::parse_str(id).ok())
        .unwrap_or_else(Uuid::new_v4);
    let is_asked_for = |column: &ou_schema_ir::PgColumnDescriptor| {
        !column.nullable && column.default_value.is_none()
    };
    let mut row = any_record(descriptor, id, project, is_asked_for);
    row.extend(values.as_object().cloned().unwrap_or_default());
    let stored = store_record(pool, table, &row).await;
    stored.map_err(|error| format!("{table}: {error}"))?;
    Ok(id)
}

/// A project named Acme that `owners` own: each has the address `{name}@example.com`, and a team
/// of their own that holds Project Owner. The project and the owners, in that order.
pub async fn seed_project(pool: &PgPool, owners: &[&str]) -> Result<(Uuid, Vec<Uuid>), String> {
    let id = Uuid::new_v4();
    seed(pool, id, "Project", json!({ "_id": id, "name": "Acme" })).await?;
    let mut people = Vec::new();
    for name in owners {
        let email = format!("{name}@example.com");
        let person = json!({ "name": name, "email": email, "isEmailVerified": true });
        let person = seed(pool, id, "User", person).await?;
        let address = json!({ "userId": person, "email": email, "isVerified": true });
        seed(pool, id, "UserEmail", address).await?;
        let team = seed(pool, id, "Team", json!({ "name": name })).await?;
        let member = json!({ "teamId": team, "userId": person, "hasAcceptedInvitation": true });
        seed(pool, id, "TeamMember", member).await?;
        let holds = json!({ "teamId": team, "permission": "ProjectOwner" });
        seed(pool, id, "TeamPermission", holds).await?;
        people.push(person);
    }
    Ok((id, people))
}

/// Runs every notice that is owed now once, as the workers do at the first of its tries, and takes
/// those off the queue that are done. What each of the others failed with.
pub async fn run_owed_notices(
    registry: &DomainExecutorRegistry,
    pool: &PgPool,
) -> Result<Vec<String>, String> {
    let owed: Vec<(i64, Value, i32)> = sqlx::query_as(
        r#"SELECT "id", "payload", "max_attempts" FROM "ou_jobs"
           WHERE "status" = 'queued' AND "payload" -> 'notice' IS NOT NULL
           ORDER BY "id""#,
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut failures = Vec::new();
    for (id, payload, tries) in owed {
        let name = payload["jobName"].as_str().unwrap_or_default().to_string();
        let mut known = registry.extra_jobs().iter().copied();
        let spec = known
            .find(|spec| spec.name == name)
            .or_else(|| crate::catalog::find_job_spec(&name, true))
            .ok_or_else(|| format!("no job is named {name}"))?;
        let ctx = WorkerJobContext::new(name, QueueName::Worker, payload, JobDeadline::none())
            .with_attempt(1, tries);
        match registry.resolve(spec).execute(spec, &ctx).await {
            Ok(_) => {
                sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "id" = $1"#)
                    .bind(id)
                    .execute(pool)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            Err(error) => failures.push(error.to_string()),
        }
    }
    // Somebody told by one method may still be told by another.
    crate::notices_on_their_way::finish().await;
    Ok(failures)
}

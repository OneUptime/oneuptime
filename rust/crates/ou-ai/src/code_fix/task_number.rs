//! The number a code task is cited by, "#42" (`ProjectService.incrementAndGetAIRunCounter`,
//! which Node's `AIRunService` stamps every code fix with as it creates it).

use sqlx::PgPool;
use uuid::Uuid;

/// The project's next task number, counted in one statement. Best-effort, as Node's: the
/// number is a convenience and the run the work, so a task that cannot be numbered is created
/// unnumbered, and stays fully usable.
pub(crate) async fn next_task_number(pool: &PgPool, project_id: Uuid) -> Option<i32> {
    let counted: Result<Option<i32>, sqlx::Error> = sqlx::query_scalar(
        "UPDATE \"Project\" SET \"aiRunCounter\" = COALESCE(\"aiRunCounter\", 0) + 1 \
         WHERE \"_id\" = $1 RETURNING \"aiRunCounter\"",
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await;
    match counted {
        Ok(number) => number,
        Err(error) => {
            tracing::error!(
                project_id = %project_id,
                error = %error,
                "could not allocate a task number for a code-fix run; creating it unnumbered"
            );
            None
        }
    }
}

//! The latest requests of Incoming Request monitors, as their readers see them
//! (`Repair:LatestRequestsFollowTheirSwitch`, #20606).
//!
//! An earlier build of this server wrote the readers' copy only when a request came. Where Keep
//! request content was changed since the latest one, the copy still goes by the old setting.

use ou_model_hooks::latest_incoming_request::write_readers_copies_again;
use ou_workers::ExecutorDeps;
use uuid::Uuid;

/// Writes each of those copies again, by the setting of its monitor.
pub(super) async fn follow_their_switch(deps: &ExecutorDeps) -> Result<(), String> {
    let monitors: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "incomingMonitorRequest" IS NOT NULL
             AND "deletedAt" IS NULL
             AND "keepResponseContent" =
                 ("incomingMonitorRequest" @> '{"isResponseContentOmitted": true}')"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let monitors = write_readers_copies_again(&deps.pool, &monitors).await;
    tracing::info!(
        monitors,
        "The latest request of each Incoming Request monitor is shown as its Keep request content says."
    );
    Ok(())
}

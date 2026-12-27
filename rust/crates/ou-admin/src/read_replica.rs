//! What OneUptime Health says of PostgreSQL's read replica
//! (`DATABASE_READ_REPLICA_HOST`): whether it answers, the reads it failed,
//! and where the reads it could serve went (Node's
//! `getRedactedPostgresReadReplicaDiagnostics`, and its
//! `postgres-read-replica` finding).

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::setup::InstallKind;
use ou_db_pg::ReplicaReads;
use ou_log_redaction::scrub_secrets_from_message;
use serde_json::{json, Value};

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The finding's id (`InstallationHealthFindingId.PostgresReadReplica`).
pub(crate) const POSTGRES_READ_REPLICA: &str = "postgres-read-replica";

/// How long the replica may take to answer `SELECT 1`, as the primary may.
const PING_DEADLINE: Duration = Duration::from_secs(3);

/// Whether the replica answers, within the deadline: why not, when not.
async fn ping(replica: &ReplicaReads) -> Result<(), String> {
    match tokio::time::timeout(PING_DEADLINE, replica.ping()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(scrub_secrets_from_message(&error.to_string())),
        Err(_) => Err(format!(
            "The read replica did not answer SELECT 1 within {} s.",
            PING_DEADLINE.as_secs()
        )),
    }
}

/// Something to fix while the replica does not answer, and worth a look once
/// it failed a read since this process started; nothing otherwise.
pub(crate) async fn read_replica_finding(
    replica: &ReplicaReads,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let of = |level| {
        finding(POSTGRES_READ_REPLICA, level, install_kind)
            .admin_path(catalogue().admin_path("postgres"))
    };
    if ping(replica).await.is_err() {
        return Some(of(InstallationHealthLevel::Fix).build());
    }
    let failed = replica.stats().fallbacks().count;
    (failed > 0).then(|| {
        of(InstallationHealthLevel::Warn)
            .words(catalogue().sentence("postgresReadReplicaFallback"))
            .value("count", failed.to_string())
            .build()
    })
}

/// The support bundle's section on the replica, its errors without
/// credentials.
pub(crate) async fn read_replica_diagnostics(replica: Option<&ReplicaReads>) -> Value {
    let when = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let checked_at = when(Utc::now());
    let Some(replica) = replica else {
        return json!({
            "configured": false,
            "connected": false,
            "checkedAt": checked_at,
            "error": Value::Null,
        });
    };
    let error = ping(replica).await.err();
    let fallbacks = replica.stats().fallbacks();
    let routing = replica.stats().routing();
    json!({
        "configured": true,
        "connected": error.is_none(),
        "checkedAt": checked_at,
        "error": error,
        "fallbacks": {
            "fallbackCount": fallbacks.count,
            "lastError": fallbacks.last_error.as_deref().map(scrub_secrets_from_message),
            "lastFallbackAt": fallbacks.last_at.map(when),
        },
        "routing": {
            "servedByReplica": routing.served_by_replica,
            "keptOnPrimaryForWrites": routing.kept_on_primary_for_writes,
            "keptOnPrimaryForLag": routing.kept_on_primary_for_lag,
            "keptOnPrimaryForMarks": routing.kept_on_primary_for_marks,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::ReadReplicaStats;
    use sqlx::postgres::PgPoolOptions;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn replica_at(url: &str) -> Result<ReplicaReads, sqlx::Error> {
        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_secs(1))
            .connect_lazy(url)?;
        Ok(ReplicaReads::new(
            pool,
            Arc::new(ReadReplicaStats::default()),
        ))
    }

    #[tokio::test]
    async fn a_replica_that_does_not_answer_is_something_to_fix() -> TestResult {
        // Nothing listens on port 1.
        let down = replica_at("postgres://reader:s3cret@127.0.0.1:1/oneuptimedb")?;
        let found = read_replica_finding(&down, InstallKind::Unknown)
            .await
            .ok_or("nothing found")?;
        assert_eq!(found.id, "postgres-read-replica");
        assert_eq!(found.level, InstallationHealthLevel::Fix);
        assert!(found.words.contains("is unreachable"), "{}", found.words);
        assert!(
            found
                .fix
                .as_deref()
                .is_some_and(|fix| fix.contains("DATABASE_READ_REPLICA_HOST")),
            "{:?}",
            found.fix
        );
        let said = read_replica_diagnostics(Some(&down)).await;
        assert_eq!(said["configured"], true);
        assert_eq!(said["connected"], false);
        assert!(said["error"].is_string(), "{said}");
        assert!(!said.to_string().contains("s3cret"), "{said}");
        Ok(())
    }

    #[tokio::test]
    async fn a_replica_that_failed_a_read_is_worth_a_look_until_the_next_start() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let replica = ReplicaReads::new(pool, Arc::new(ReadReplicaStats::default()));
        assert!(read_replica_finding(&replica, InstallKind::Unknown)
            .await
            .is_none());
        // It drops a read: the primary serves it, and Health says so.
        let failed: Result<(), sqlx::Error> =
            Err(sqlx::Error::Protocol("unexpected end of stream".into()));
        assert_eq!(replica.settle(failed)?, None);
        let found = read_replica_finding(&replica, InstallKind::Unknown)
            .await
            .ok_or("nothing found")?;
        assert_eq!(found.level, InstallationHealthLevel::Warn);
        assert_eq!(found.values.get("count").map(String::as_str), Some("1"));
        assert!(
            found.words.contains("{{count}} fallbacks"),
            "{}",
            found.words
        );
        let said = read_replica_diagnostics(Some(&replica)).await;
        assert_eq!(said["connected"], true);
        assert_eq!(said["error"], Value::Null);
        assert_eq!(said["fallbacks"]["fallbackCount"], 1);
        assert!(said["fallbacks"]["lastFallbackAt"].is_string(), "{said}");
        assert_eq!(said["routing"]["servedByReplica"], 0);
        Ok(())
    }

    #[tokio::test]
    async fn an_install_without_a_replica_says_so() {
        let said = read_replica_diagnostics(None).await;
        assert_eq!(said["configured"], false);
        assert_eq!(said["connected"], false);
        assert_eq!(said["error"], Value::Null);
    }
}

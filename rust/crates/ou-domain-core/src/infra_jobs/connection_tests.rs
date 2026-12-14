//! The connection tests no probe will answer, failed every minute with the reason, so "Test
//! connection" in the dashboard always ends, and no secret waits in the table for a probe that
//! is not coming (Node's `Jobs/<Kind>/ExpireConnectionTests.ts`, each through its service's
//! `expireStaleTests`):
//!
//! - a test no probe picked up within its pickup timeout fails with the probe named as the
//!   reason, and the secrets it carried for the probe are wiped;
//! - a test a probe took but did not report on within its run timeout fails with that reason.
//!
//! Each kind writes as Node's raw SQL does, past the records' hooks: its statements are Node's,
//! word for word ([`ConnectionTestKind`]).

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;

/// The status a test is failed with (`<Kind>ConnectionTestStatus.Failed`).
const FAILED: &str = "Failed";

/// The status of a test no probe picked up yet (`<Kind>ConnectionTestStatus.Pending`).
const PENDING: &str = "Pending";

/// The status of a test a probe took (`<Kind>ConnectionTestStatus.Running`).
const RUNNING: &str = "Running";

/// One kind of connection test, as its service expires it: the job, the two statements, the
/// timeouts, and what a failed test says.
#[derive(Debug)]
pub struct ConnectionTestKind {
    /// Node's name of the job (`JOB_NAME`).
    pub job_name: &'static str,
    /// The table of the kind's tests.
    pub table: &'static str,
    /// How long a test waits for a probe to pick it up.
    pub pickup_timeout_in_seconds: i64,
    /// How long a probe has to report on a test it took.
    pub run_timeout_in_seconds: i64,
    /// The error code of a test no probe picked up.
    pub not_picked_up_code: &'static str,
    /// The error code of a test its probe did not report on.
    pub not_reported_code: &'static str,
    /// Why a test no probe picked up failed.
    pub not_picked_up_message: &'static str,
    /// Why a test its probe did not report on failed.
    pub not_reported_message: &'static str,
    /// Whether Node writes [`Self::not_picked_up_message`] in the installation's own name
    /// (`ProductBrandingText.brandText`).
    pub branded: bool,
    /// The statement failing the Pending tests created before `$6`.
    not_picked_up_sql: &'static str,
    /// The statement failing the Running tests taken before `$6`.
    not_reported_sql: &'static str,
}

/// Agentless host connection tests (`HostConnectionTestService.expireStaleTests`). A test
/// a probe took keeps its secrets: the probe was handed them.
pub static HOST: ConnectionTestKind = ConnectionTestKind {
    job_name: "Host:ExpireConnectionTests",
    table: "HostConnectionTest",
    pickup_timeout_in_seconds: 90,
    run_timeout_in_seconds: 120,
    not_picked_up_code: "Timeout",
    not_reported_code: "Timeout",
    not_picked_up_message: "The probe did not pick up the test in time. It may be offline, or running a version older than agentless host monitoring.",
    not_reported_message: "The probe did not report back in time.",
    branded: false,
    not_picked_up_sql: r#"UPDATE "HostConnectionTest"
        SET "status" = $1,
            "errorCode" = $2,
            "errorMessage" = $3,
            "completedAt" = $4,
            "password" = NULL,
            "sshPrivateKey" = NULL,
            "sshPassphrase" = NULL,
            "snmpCommunity" = NULL,
            "snmpV3AuthKey" = NULL,
            "snmpV3PrivKey" = NULL,
            "updatedAt" = CURRENT_TIMESTAMP
        WHERE "status" = $5
          AND "createdAt" < $6
          AND "deletedAt" IS NULL"#,
    not_reported_sql: r#"UPDATE "HostConnectionTest"
        SET "status" = $1,
            "errorCode" = $2,
            "errorMessage" = $3,
            "completedAt" = $4,
            "updatedAt" = CURRENT_TIMESTAMP
        WHERE "status" = $5
          AND "startedAt" < $6
          AND "deletedAt" IS NULL"#,
};

/// Storage array connection tests (`StorageArrayConnectionTestService.expireStaleTests`).
pub static STORAGE_ARRAY: ConnectionTestKind = ConnectionTestKind {
    job_name: "StorageArray:ExpireConnectionTests",
    table: "StorageArrayConnectionTest",
    pickup_timeout_in_seconds: 90,
    run_timeout_in_seconds: 150,
    not_picked_up_code: "ProbeNotAvailable",
    not_reported_code: "TimedOut",
    not_picked_up_message: "No probe picked this test up. Check that the probe is connected and runs a OneUptime version that collects storage arrays, then test again.",
    not_reported_message: "The probe took this test but did not answer in time. Test again; if it keeps happening, check the probe's logs.",
    branded: true,
    not_picked_up_sql: r#"UPDATE "StorageArrayConnectionTest"
       SET "status" = $1, "errorCode" = $2, "errorMessage" = $3, "completedAt" = $4::timestamptz, "password" = NULL
       WHERE "status" = $5 AND "deletedAt" IS NULL AND "createdAt" < $6::timestamptz"#,
    not_reported_sql: r#"UPDATE "StorageArrayConnectionTest"
       SET "status" = $1, "errorCode" = $2, "errorMessage" = $3, "completedAt" = $4::timestamptz, "password" = NULL
       WHERE "status" = $5 AND "deletedAt" IS NULL AND "claimedAt" < $6::timestamptz"#,
};

/// vCenter connection tests (`VMwareVCenterConnectionTestService.expireStaleTests`).
pub static VMWARE: ConnectionTestKind = ConnectionTestKind {
    job_name: "VMware:ExpireConnectionTests",
    table: "VMwareVCenterConnectionTest",
    pickup_timeout_in_seconds: 90,
    run_timeout_in_seconds: 120,
    not_picked_up_code: "ProbeNotAvailable",
    not_reported_code: "TimedOut",
    not_picked_up_message: "The probe did not pick up the test. It may be offline, or run a version of OneUptime older than VMware collection - update it, or pick another probe.",
    not_reported_message: "The probe did not report back in time.",
    branded: true,
    not_picked_up_sql: r#"UPDATE "VMwareVCenterConnectionTest"
       SET "status" = $1, "errorCode" = $2, "errorMessage" = $3, "completedAt" = $4::timestamptz, "vcenterPassword" = NULL
       WHERE "status" = $5 AND "deletedAt" IS NULL AND "createdAt" < $6::timestamptz"#,
    not_reported_sql: r#"UPDATE "VMwareVCenterConnectionTest"
       SET "status" = $1, "errorCode" = $2, "errorMessage" = $3, "completedAt" = $4::timestamptz, "vcenterPassword" = NULL
       WHERE "status" = $5 AND "deletedAt" IS NULL AND "claimedAt" < $6::timestamptz"#,
};

/// XCP-ng connection tests (`XcpNgConnectionTestService.expireStaleTests`).
pub static XCP_NG: ConnectionTestKind = ConnectionTestKind {
    job_name: "XcpNg:ExpireConnectionTests",
    table: "XcpNgConnectionTest",
    pickup_timeout_in_seconds: 90,
    run_timeout_in_seconds: 150,
    not_picked_up_code: "ProbeNotAvailable",
    not_reported_code: "TimedOut",
    not_picked_up_message: "The probe did not pick up the test. It may be offline, or run a version of OneUptime older than XCP-ng collection - update it, or pick another probe.",
    not_reported_message: "The probe did not report back in time.",
    branded: true,
    not_picked_up_sql: r#"UPDATE "XcpNgConnectionTest"
       SET "status" = $1, "errorCode" = $2, "errorMessage" = $3, "completedAt" = $4::timestamptz, "openMetricsSecret" = NULL, "apiToken" = NULL, "password" = NULL
       WHERE "status" = $5 AND "deletedAt" IS NULL AND "createdAt" < $6::timestamptz"#,
    not_reported_sql: r#"UPDATE "XcpNgConnectionTest"
       SET "status" = $1, "errorCode" = $2, "errorMessage" = $3, "completedAt" = $4::timestamptz, "openMetricsSecret" = NULL, "apiToken" = NULL, "password" = NULL
       WHERE "status" = $5 AND "deletedAt" IS NULL AND "claimedAt" < $6::timestamptz"#,
};

/// OpenStack connection tests (`OpenStackConnectionTestStore.expireStaleTests`).
pub static OPENSTACK: ConnectionTestKind = ConnectionTestKind {
    job_name: "OpenStack:ExpireConnectionTests",
    table: "OpenStackCloudConnectionTest",
    pickup_timeout_in_seconds: 90,
    run_timeout_in_seconds: 180,
    not_picked_up_code: "ProbeNotAvailable",
    not_reported_code: "TimedOut",
    not_picked_up_message: "The probe did not pick up the test. It may be offline, or run a version of OneUptime older than OpenStack collection. Update it, or pick another probe.",
    not_reported_message: "The probe did not report back in time.",
    branded: true,
    not_picked_up_sql: r#"UPDATE "OpenStackCloudConnectionTest"
       SET "status" = $1, "errorCode" = $2, "errorMessage" = $3, "completedAt" = $4::timestamptz, "credentialSecret" = NULL
       WHERE "status" = $5 AND "deletedAt" IS NULL AND "createdAt" < $6::timestamptz"#,
    not_reported_sql: r#"UPDATE "OpenStackCloudConnectionTest"
       SET "status" = $1, "errorCode" = $2, "errorMessage" = $3, "completedAt" = $4::timestamptz, "credentialSecret" = NULL
       WHERE "status" = $5 AND "deletedAt" IS NULL AND "claimedAt" < $6::timestamptz"#,
};

/// Every kind, in Node's order of the jobs.
pub static KINDS: [&ConnectionTestKind; 5] = [&HOST, &STORAGE_ARRAY, &OPENSTACK, &VMWARE, &XCP_NG];

/// Fails, with the reason, the tests of `kind` no probe will answer, as of `now`: the Pending
/// ones created before the pickup timeout with `not_picked_up_reason` (the kind's
/// [`ConnectionTestKind::not_picked_up_message`], in the installation's own name where Node
/// writes it so), then the Running ones taken before the run timeout. Returns how many it
/// failed.
pub async fn expire_stale_tests(
    pool: &PgPool,
    kind: &ConnectionTestKind,
    not_picked_up_reason: &str,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let not_picked_up = expire(
        pool,
        kind.not_picked_up_sql,
        kind.not_picked_up_code,
        not_picked_up_reason,
        now,
        PENDING,
        now - Duration::seconds(kind.pickup_timeout_in_seconds),
    )
    .await?;
    let not_reported = expire(
        pool,
        kind.not_reported_sql,
        kind.not_reported_code,
        kind.not_reported_message,
        now,
        RUNNING,
        now - Duration::seconds(kind.run_timeout_in_seconds),
    )
    .await?;
    Ok(not_picked_up + not_reported)
}

/// Runs one of a kind's statements: the tests in `from` it picks against `before` become
/// Failed with `code` and `reason`, completed `now`. Returns how many.
async fn expire(
    pool: &PgPool,
    sql: &str,
    code: &str,
    reason: &str,
    now: DateTime<Utc>,
    from: &str,
    before: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(sql)
        .bind(FAILED)
        .bind(code)
        .bind(reason)
        .bind(now)
        .bind(from)
        .bind(before)
        .execute(pool)
        .await?;
    Ok(done.rows_affected())
}

/// What Node's job logs of a failed sweep: the database's own words, as node-postgres hands
/// them over as the error's message, or the error itself when the database said nothing.
pub fn error_message(err: &sqlx::Error) -> String {
    match err.as_database_error() {
        Some(db) => db.message().to_string(),
        None => err.to_string(),
    }
}

/// Puts the connection test jobs on the worker's executors, reading and writing through
/// `deps`: `Host:ExpireConnectionTests`. The other kinds write the not-picked-up reason in the
/// installation's own name, so their executors come with the branding the worker's stores
/// carry.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        HOST.job_name,
        Arc::new(ExpireConnectionTests {
            kind: &HOST,
            deps: deps.clone(),
        }),
    );
}

/// Runs `<Kind>:ExpireConnectionTests` for one kind whose reasons name no product
/// ([`expire_stale_tests`]).
#[derive(Debug)]
struct ExpireConnectionTests {
    kind: &'static ConnectionTestKind,
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ExpireConnectionTests {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let kind = self.kind;
        let swept = expire_stale_tests(
            &self.deps.pool,
            kind,
            kind.not_picked_up_message,
            Utc::now(),
        )
        .await;
        let expired = swept.map_err(|err| {
            tracing::error!("{} cron failed: {}", kind.job_name, error_message(&err));
            failed(err)
        })?;
        Ok(JobExecutionResult {
            records_processed: expired,
            summary: format!(
                "{}: failed {expired} test(s) no probe answered.",
                kind.job_name
            ),
        })
    }
}

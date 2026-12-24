//! The checks of a monitor whose project nobody paid for: one was put off, as a probe that asks
//! for work puts it off, and another probe's is not due for a day.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_domain_core::probe_pending_work::{feature, key_for, ProbePendingWork};
use sqlx::PgPool;
use uuid::Uuid;

/// What a project served again changes: the check that was put off is due now, and its probe is
/// told; the other one keeps its time.
pub const SERVED_AGAIN: [(bool, bool); 2] = [(true, true), (false, false)];

/// The probe whose check was put off, and the one whose check is not due for a day.
pub struct PutOffChecks {
    probes: [Uuid; 2],
}

impl PutOffChecks {
    pub async fn of(pool: &PgPool, project: Uuid) -> Result<Self, Box<dyn std::error::Error>> {
        let (status, monitor) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority)
               VALUES ($1, 1, $2, 'Operational', $1::text, '#22c55e', 1)"#,
        )
        .bind(status)
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType",
                   "currentMonitorStatusId")
               VALUES ($1, 1, $2, 'Shop', $1::text, 'Website', $3)"#,
        )
        .bind(monitor)
        .bind(project)
        .bind(status)
        .execute(pool)
        .await?;
        let probes = [Uuid::new_v4(), Uuid::new_v4()];
        let due = [ChronoDuration::minutes(10), ChronoDuration::days(1)];
        for (probe, due) in probes.into_iter().zip(due) {
            sqlx::query(
                r#"INSERT INTO "Probe" (_id, version, key, name, slug, "probeVersion")
                   VALUES ($1, 1, $1::text, 'Probe', $1::text, '1.0.0')"#,
            )
            .bind(probe)
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "MonitorProbe" (_id, version, "projectId", "monitorId", "probeId",
                       "isEnabled", "nextPingAt")
                   VALUES ($1, 1, $2, $3, $4, true, $5)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(monitor)
            .bind(probe)
            .bind(Utc::now() + due)
            .execute(pool)
            .await?;
        }
        Ok(Self { probes })
    }

    /// Of each probe, whether its check is due now, and whether it was told that it has work.
    pub async fn due_and_told(
        &self,
        pool: &PgPool,
        cache: &dyn CacheBackend,
    ) -> Result<[(bool, bool); 2], Box<dyn std::error::Error>> {
        let mut answers = [(false, false); 2];
        for (answer, probe) in answers.iter_mut().zip(self.probes) {
            let due: DateTime<Utc> = sqlx::query_scalar(
                r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "probeId" = $1"#,
            )
            .bind(probe)
            .fetch_one(pool)
            .await?;
            let told = cache.get(&key_for(&probe.to_string())).await?;
            let work = told.as_deref().and_then(ProbePendingWork::from_json_str);
            let has_checks = |work: ProbePendingWork| work.flags.get(feature::MONITORS).copied();
            *answer = (due <= Utc::now(), work.and_then(has_checks) == Some(true));
        }
        Ok(answers)
    }
}

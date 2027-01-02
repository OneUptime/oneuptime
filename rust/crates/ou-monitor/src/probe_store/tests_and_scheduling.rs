//! Monitor step hydration, interval scheduling, pending-work counts, and
//! monitor test claims for [`PgProbeStore`].

use super::*;
use crate::claimed_monitor::{make_probe_monitor_steps, HintsFrom, PROBE_MONITOR_STEPS_VERSION};
use crate::json::items;
use crate::network_device_hydration::{devices_of_steps, hydrate_network_device_monitors};
use crate::probe_extras::pending_work_feature;
use crate::probe_secrets::{
    load_project_all_monitor_secrets, load_secrets_for_monitors, populate_secrets_in_monitor_steps,
    steps_reference_secrets,
};
use crate::probe_step_gate::{
    is_capability_declared, keep_steps_from_probes_too_old, probe_capability, ItemForProbeKind,
    WithheldStepReport,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::{PgConnection, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The steps of a claimed monitor, as its row has them.
#[derive(Debug, Default)]
pub(super) struct ClaimedSteps {
    pub(super) steps: Value,
    /// How long they are as JSON, for those who go over them.
    pub(super) bytes: usize,
    /// The network devices that they check, when it is a monitor of these.
    pub(super) devices: Vec<Uuid>,
    /// Whether they name a secret.
    pub(super) name_secrets: bool,
    /// What comes with them while they are the stored ones: their probe steps are to be made.
    stored: Option<StoredSteps>,
}

#[derive(Debug)]
struct StoredSteps {
    monitor_type: Option<String>,
    /// The version of the row that is to keep the probe steps made of them. None is when a newer
    /// release of OneUptime made those that it has.
    row_version: Option<String>,
}

impl ClaimedSteps {
    fn of_row(row: &PgRow, bytes: usize) -> Result<Self, sqlx::Error> {
        let (steps, stored) = match row.try_get::<Option<StoredJson>, _>("probeMonitorSteps")? {
            Some(kept) => (kept.0, None),
            None => {
                let Some(stored) = row.try_get::<Option<StoredJson>, _>("monitorSteps")? else {
                    return Ok(Self::default());
                };
                let made_by = row.try_get::<Option<i32>, _>("probeMonitorStepsVersion")?;
                let is_older = made_by.is_none_or(|version| version <= PROBE_MONITOR_STEPS_VERSION);
                let row_version: Option<String> = row.try_get("rowVersion")?;
                let with = StoredSteps {
                    monitor_type: row.try_get("monitorType")?,
                    row_version: row_version.filter(|_| is_older),
                };
                (stored.0, Some(with))
            }
        };
        let step_list = items(steps.pointer("/value/monitorStepsInstanceArray"));
        Ok(Self {
            bytes,
            devices: devices_of_steps(step_list).collect(),
            name_secrets: steps_reference_secrets(&steps),
            stored,
            steps,
        })
    }

    /// Makes the probe steps of stored steps, in their place, and answers the version of the row
    /// that is to keep them. When no `time` is left to read the criteria they are made without,
    /// for this once.
    pub(super) fn make_probe_steps(&mut self, time: &SharedTime) -> Option<String> {
        let stored = self.stored.take()?;
        let hints = if time.left().is_zero() {
            HintsFrom::Nowhere
        } else {
            HintsFrom::Criteria
        };
        let monitor_type = stored.monitor_type.as_deref();
        let are_made =
            time.work(|_| make_probe_monitor_steps(&mut self.steps, monitor_type, hints));
        let are_kept = are_made && hints == HintsFrom::Criteria;
        stored.row_version.filter(|_| are_kept)
    }
}

impl PgProbeStore {
    /// The steps of each claimed monitor (`attachMonitorStepsToClaimedRows`): the probe steps it
    /// keeps when this release made them, else its stored steps. Steps that cannot be read are
    /// none, and the others are handed out.
    pub(super) async fn monitor_steps_of(
        &self,
        claiming: &mut PgConnection,
        claimed: &[ClaimedRow],
    ) -> Result<HashMap<Uuid, ClaimedSteps>, ProbeStoreError> {
        let ids: Vec<Uuid> = claimed
            .iter()
            .map(|row| row.monitor_id)
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        let mut steps = HashMap::with_capacity(ids.len());
        if ids.is_empty() {
            return Ok(steps);
        }
        let ready = r#"(m."probeMonitorSteps" IS NOT NULL AND m."probeMonitorStepsVersion" = $2)"#;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT m."_id" AS "monitorId",
                 CASE WHEN {ready} THEN m."probeMonitorSteps" END AS "probeMonitorSteps",
                 CASE WHEN {ready} THEN NULL ELSE m."monitorSteps" END AS "monitorSteps",
                 CASE WHEN {ready} THEN NULL ELSE m."monitorType" END AS "monitorType",
                 CASE WHEN {ready} THEN NULL ELSE m.xmin::text END AS "rowVersion",
                 CASE WHEN {ready} THEN NULL ELSE m."probeMonitorStepsVersion" END AS "probeMonitorStepsVersion"
               FROM "Monitor" m
               WHERE m."_id" = ANY($1::uuid[])"#
        )))
        .bind(&ids)
        .bind(PROBE_MONITOR_STEPS_VERSION)
        .fetch_all(claiming)
        .await?;

        let mut turns = Turns::start();
        for row in &rows {
            let monitor_id: Uuid = row.try_get("monitorId")?;
            let bytes = json_bytes(row, &["probeMonitorSteps", "monitorSteps"]);
            let read = out_of_the_way(bytes, || ClaimedSteps::of_row(row, bytes)).await;
            let read = one_of_many("monitor", Some(monitor_id), read);
            steps.insert(monitor_id, read.unwrap_or_default());
            turns.next().await;
        }
        Ok(steps)
    }

    /// Keeps the probe steps made for claimed monitors. A failure is logged:
    /// the next claim makes them again.
    pub(super) async fn keep_steps_made(&self, made: &[StepsMade]) {
        if let Err(err) = self.keep_probe_monitor_steps(made).await {
            tracing::error!(
                error = %err,
                "claimMonitorProbesForProbing: could not keep the probe steps made for {} claimed monitor(s); the next claim of each makes them again.",
                made.len()
            );
        }
    }

    /// Keeps the probe steps made for claimed monitors on the row version they
    /// were made from (`keepProbeMonitorSteps`); answers how many were kept.
    pub async fn keep_probe_monitor_steps(
        &self,
        to_keep: &[(Uuid, String, Value)],
    ) -> Result<u64, ProbeStoreError> {
        if to_keep.is_empty() {
            return Ok(0);
        }
        let ids: Vec<Uuid> = to_keep.iter().map(|(id, _, _)| *id).collect();
        let versions: Vec<String> = to_keep
            .iter()
            .map(|(_, version, _)| version.clone())
            .collect();
        let mut steps = Vec::with_capacity(to_keep.len());
        let mut turns = Turns::start();
        for (_, _, made) in to_keep {
            steps.push(made.to_string());
            turns.next().await;
        }
        let done = sqlx::query(
            r#"WITH "candidate" AS (
                 SELECT * FROM unnest($1::uuid[], $2::text[], $3::text[])
                   AS c("monitorId", "rowVersion", "probeMonitorSteps")
               ),
               "locked" AS (
                 SELECT m."_id", c."probeMonitorSteps"
                 FROM "candidate" c
                 JOIN "Monitor" m ON m."_id" = c."monitorId"
                 WHERE m.xmin::text = c."rowVersion"
                   AND (
                     m."probeMonitorSteps" IS NULL
                     OR m."probeMonitorStepsVersion" IS NULL
                     OR m."probeMonitorStepsVersion" < $4
                   )
                 FOR NO KEY UPDATE OF m SKIP LOCKED
               )
               UPDATE "Monitor" AS m
               SET "probeMonitorSteps" = l."probeMonitorSteps"::jsonb,
                 "probeMonitorStepsVersion" = $4
               FROM "locked" l
               WHERE m."_id" = l."_id""#,
        )
        .bind(ids)
        .bind(versions)
        .bind(steps)
        .bind(PROBE_MONITOR_STEPS_VERSION)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// Writes the next run of claimed rows whose schedule the claim's statement
    /// did not know yet (`scheduleNewIntervals`), unless another claim has
    /// handed them out since.
    pub(super) async fn schedule_new_intervals(
        &self,
        claiming: &mut PgConnection,
        claimed: &[ClaimedRow],
        now: DateTime<Utc>,
        fallback: DateTime<Utc>,
    ) -> Result<(), ProbeStoreError> {
        let mut scheduled: Vec<(Uuid, DateTime<Utc>)> = Vec::new();
        let mut unreadable: Vec<Value> = Vec::new();
        for row in claimed.iter().filter(|row| !row.scheduled) {
            let Some(interval) = row
                .monitoring_interval
                .as_deref()
                .filter(|interval| !interval.is_empty())
            else {
                continue;
            };
            let monitor = (row.monitor_id, interval);
            let run = self.schedules.next_run(monitor, now, fallback);
            if !run.readable {
                unreadable.push(json!({
                    "monitorProbeId": row.id.to_string(),
                    "monitoringInterval": interval,
                }));
                continue;
            }
            scheduled.push((row.id, run.next_ping_at));
        }
        // A row whose schedule says the fallback already has it.
        let (ids, next_ping_ats): (Vec<Uuid>, Vec<DateTime<Utc>>) = scheduled
            .into_iter()
            .filter(|(_, next)| *next != fallback)
            .unzip();
        if !unreadable.is_empty() {
            let offenders = Value::Array(unreadable.iter().take(20).cloned().collect()).to_string();
            tracing::error!(
                "claimMonitorProbesForProbing: {} monitor(s) have a monitoringInterval that cannot be read as a schedule and are falling back to a 1-minute cadence. Fix the stored value - \"*/5 * * * *\" means every 5 minutes. Offenders: {}",
                unreadable.len(),
                offenders
            );
        }
        if ids.is_empty() {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "MonitorProbe" AS mp
               SET "nextPingAt" = schedule."nextPingAt"
               FROM unnest($1::uuid[], $2::timestamptz[])
                 AS schedule("id", "nextPingAt")
               WHERE mp."_id" = schedule."id"
                 AND mp."lastPingAt" = $3::timestamptz
                 AND mp."nextPingAt" = $4::timestamptz"#,
        )
        .bind(ids)
        .bind(next_ping_ats)
        .bind(now)
        .bind(fallback)
        .execute(claiming)
        .await?;
        Ok(())
    }

    /// Sets aside, in up to four rounds, the due rows nothing may probe now
    /// that the claim stepped over, and makes due the rows with no next check
    /// (`setAsideUnprobeableSafely`). A failure is logged: the next claim tries again.
    pub(super) async fn set_aside_unprobeable(
        &self,
        probe: Uuid,
        now: DateTime<Utc>,
        due_before: DateTime<Utc>,
    ) {
        let statement = set_aside_statement();
        for _ in 0..SET_ASIDE_ROUNDS_PER_CLAIM {
            let moved = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
                .bind(probe)
                .bind(now)
                .bind(due_before)
                .bind(SET_ASIDE_PER_CLAIM)
                .bind(active_statuses())
                .bind(SET_ASIDE_FOR_MINUTES)
                .bind(SET_ASIDE_SPREAD_IN_MINUTES)
                .fetch_one(&self.pool)
                .await
                .and_then(|row| {
                    Ok((
                        i64::from(row.try_get::<Option<i32>, _>("setAside")?.unwrap_or(0)),
                        i64::from(row.try_get::<Option<i32>, _>("madeDue")?.unwrap_or(0)),
                    ))
                });
            match moved {
                Ok((set_aside, made_due)) => {
                    if set_aside > 0 || made_due > 0 {
                        tracing::debug!(
                            "claimMonitorProbesForProbing: probe {probe} set aside {set_aside} due monitor probe(s) nothing may probe now, and made due {made_due} that had no next check."
                        );
                    }
                    if set_aside < SET_ASIDE_PER_CLAIM && made_due < SET_ASIDE_PER_CLAIM {
                        break;
                    }
                }
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        "claimMonitorProbesForProbing: could not set aside the due monitor probes of probe {probe} that nothing may probe now; the next claim tries again."
                    );
                    break;
                }
            }
        }
    }

    /// When the next monitor this probe may be handed comes due after
    /// `after`, or `None` when none does (`getNextProbeDueAt`).
    pub async fn next_probe_due_at(
        &self,
        probe_id: &str,
        after: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, ProbeStoreError> {
        let Some(probe) = parse_id(probe_id) else {
            return Ok(None);
        };
        let next: Option<DateTime<Utc>> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(next_due_statement()))
                .bind(probe)
                .bind(after)
                .bind(NEXT_DUE_ROWS_READ)
                .bind(active_statuses())
                .fetch_one(&self.pool)
                .await?;
        Ok(next)
    }

    /// When the next monitor comes due, when the probe was handed all that was
    /// due (`getMonitorsDueAfterClaim`): `None` when it was not, or the read
    /// failed (the answer then does not say); `Some(None)` when nothing comes due.
    pub async fn monitors_due_after_claim(
        &self,
        probe_id: &str,
        poll_started_at: DateTime<Utc>,
        claim: &MonitorClaim,
        claim_limit: i64,
        synthetic_limit: Option<i64>,
    ) -> Option<Option<DateTime<Utc>>> {
        if !handed_out_everything_due(claim, claim_limit, synthetic_limit) {
            return None;
        }
        match self.next_probe_due_at(probe_id, poll_started_at).await {
            Ok(next) => Some(next),
            Err(err) => {
                tracing::debug!(
                    "Could not read when the next monitor of probe {probe_id} comes due: its answer does not say, and it asks again at its next moment. {err}"
                );
                None
            }
        }
    }

    /// How much work is due to the probe now: its due monitors that may be
    /// probed, then its due network devices that may be polled, together at
    /// most 10,000 (`ProbePendingWorkCount.countDueForProbe`).
    pub async fn count_pending_work(
        &self,
        probe_id: &str,
        due_at: DateTime<Utc>,
    ) -> Result<i64, ProbeStoreError> {
        let Some(probe) = parse_id(probe_id) else {
            return Ok(0);
        };
        let monitors: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::int AS "count"
               FROM (
                 SELECT 1
                 FROM "MonitorProbe" mp
                 INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
                 INNER JOIN "Project" p ON mp."projectId" = p."_id"
                 WHERE mp."probeId" = $1
                   AND mp."isEnabled" = true
                   AND mp."nextPingAt" <= $2
                   AND {}
                 LIMIT $3
               ) AS "pending""#,
            probeable_sql("$4")
        )))
        .bind(probe)
        .bind(due_at)
        .bind(PENDING_PROBE_WORK_COUNT_CAP)
        .bind(active_statuses())
        .fetch_one(&self.pool)
        .await?;
        let monitors = i64::from(monitors.unwrap_or(0).max(0));
        let remaining = PENDING_PROBE_WORK_COUNT_CAP - monitors;
        if remaining <= 0 {
            return Ok(monitors.min(PENDING_PROBE_WORK_COUNT_CAP));
        }

        let devices: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::int AS "count"
               FROM (
                 SELECT 1
                 FROM "NetworkDevice" nd
                 INNER JOIN "Project" p ON nd."projectId" = p."_id"
                 INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
                 WHERE nd."probeId" = $1
                   AND nd."nextPollAt" <= $2
                   AND {}
                 LIMIT $3
               ) AS "pending""#,
            pollable_sql("$4")
        )))
        .bind(probe)
        .bind(due_at)
        .bind(remaining)
        .bind(active_statuses())
        .fetch_one(&self.pool)
        .await?;
        let devices = i64::from(devices.unwrap_or(0).max(0));
        Ok((monitors + devices).min(PENDING_PROBE_WORK_COUNT_CAP))
    }

    /// Claims the probe's waiting monitor tests, oldest first, and hands them
    /// out as the probe gets them (`claimMonitorTestsForProbing`, then the
    /// tests read back by id): tests still queued, or claimed over ten
    /// minutes ago without an answer, each locked as it is read.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn claim_monitor_tests(
        &self,
        probe_id: &str,
        limit: i64,
    ) -> Result<Vec<Value>, ProbeStoreError> {
        Ok(self
            .claim_monitor_tests_inner(probe_id, limit, false)
            .await?
            .0)
    }

    /// Claims monitor tests for a probe request body, applying `NetworkDeviceHydration`,
    /// project-scoped `{{monitorSecrets.*}}` substitution, `secretValuesToHide`, and
    /// `ProbeStepGate`.
    pub async fn claim_monitor_tests_for_request(
        &self,
        probe_id: &str,
        limit: i64,
        request_body: &Value,
    ) -> Result<(Vec<Value>, Vec<WithheldStepReport>, Vec<DateTime<Utc>>), ProbeStoreError> {
        let hand_secret_values_to_hide =
            is_capability_declared(request_body, probe_capability::HIDE_SECRET_VALUES_IN_LOGS);
        let (tests, asked_at) = self
            .claim_monitor_tests_inner(probe_id, limit, hand_secret_values_to_hide)
            .await?;
        let gated = keep_steps_from_probes_too_old(
            tests,
            probe_id,
            request_body,
            ItemForProbeKind::MonitorTest,
            self.release.as_deref(),
            now_in_ms(),
        );
        Ok((gated.items, gated.withheld_reports, asked_at))
    }

    async fn claim_monitor_tests_inner(
        &self,
        probe_id: &str,
        limit: i64,
        hand_secret_values_to_hide: bool,
    ) -> Result<(Vec<Value>, Vec<DateTime<Utc>>), ProbeStoreError> {
        let Some(probe) = parse_id(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let poll_started_at = now_in_ms();
        let stale_before = poll_started_at - Duration::minutes(STALE_TEST_CLAIM_TIMEOUT_IN_MINUTES);
        let claimed: Vec<Uuid> = sqlx::query_scalar(
            r#"WITH "pending" AS (
                 SELECT mt."_id", mt."createdAt", mt."isInQueue" AS "wasQueued"
                 FROM "MonitorTest" mt
                 INNER JOIN "Probe" pr ON pr."_id" = mt."probeId"
                   AND (pr."projectId" = mt."projectId"
                     OR (pr."isGlobalProbe" = true AND pr."projectId" IS NULL))
                 WHERE mt."probeId" = $1
                   AND (
                     mt."isInQueue" = true
                     OR (
                       mt."isInQueue" = false
                       AND mt."updatedAt" <= $3
                     )
                   )
                   AND mt."monitorStepProbeResponse" IS NULL
                   AND mt."deletedAt" IS NULL
                 ORDER BY mt."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF mt SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "MonitorTest" AS mt
                 SET "isInQueue" = false,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE mt."_id" = "pending"."_id"
                 RETURNING mt."_id"
               )
               SELECT "pending"."_id"
               FROM "pending"
               INNER JOIN "claimed" ON "claimed"."_id" = "pending"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe)
        .bind(limit)
        .bind(stale_before)
        .fetch_all(&self.pool)
        .await?;
        if claimed.is_empty() {
            if let Some(hints) = &self.pending_work_hints {
                hints
                    .record_poll_outcome(
                        probe_id,
                        pending_work_feature::MONITOR_TESTS,
                        false,
                        Some(poll_started_at),
                        None,
                    )
                    .await;
            }
            return Ok((Vec::new(), Vec::new()));
        }

        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "monitorId", "monitorType", "monitorSteps", "createdAt"
               FROM "MonitorTest"
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT $2"#,
        )
        .bind(claimed)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        // When each test was asked for, for how long it waited for a probe.
        let asked_at: Vec<DateTime<Utc>> = rows
            .iter()
            .filter_map(|row| row.try_get::<DateTime<Utc>, _>("createdAt").ok())
            .collect();
        let mut tests: Vec<Value> = Vec::with_capacity(rows.len());
        let mut turns = Turns::start();
        for row in &rows {
            let bytes = json_bytes(row, &["monitorSteps"]);
            let read = out_of_the_way(bytes, || monitor_test_for_probe(row)).await;
            tests.extend(one_of_many("monitor test", row.try_get("_id").ok(), read));
            turns.next().await;
        }
        let filled_in = self
            .hydrate_and_populate_monitor_tests(&mut tests, hand_secret_values_to_hide)
            .await?;
        tests.iter_mut().for_each(leave_out_unreadable_steps);
        self.note_filled_in(probe, &filled_in, poll_started_at)
            .await;
        if let Some(hints) = &self.pending_work_hints {
            hints
                .record_poll_outcome(
                    probe_id,
                    pending_work_feature::MONITOR_TESTS,
                    !tests.is_empty(),
                    Some(poll_started_at),
                    None,
                )
                .await;
        }
        Ok((tests, asked_at))
    }

    /// Hydrates Network Device credentials, and substitutes `{{monitorSecrets.*}}` and TOTP
    /// parameters, in claimed monitor tests. Answers which values were filled in.
    async fn hydrate_and_populate_monitor_tests(
        &self,
        tests: &mut [Value],
        hand_secret_values_to_hide: bool,
    ) -> Result<Vec<FilledIn>, ProbeStoreError> {
        let mut filled_in = Vec::new();
        if tests.is_empty() {
            return Ok(filled_in);
        }
        hydrate_network_device_monitors(&self.pool, &self.secrets, tests).await?;

        for test in tests.iter_mut() {
            let needs_secrets = test
                .get("monitorSteps")
                .is_some_and(steps_reference_secrets);
            if !needs_secrets {
                continue;
            }
            let id =
                |field: &str| stored_id(test.get(field)).and_then(|id| Uuid::parse_str(&id).ok());
            let (Some(test_id), Some(project_id)) = (id("_id"), id("projectId")) else {
                continue;
            };
            let monitor_id = id("monitorId");
            let secrets = match monitor_id {
                Some(mid) => {
                    // Project-scoped resolution: cross-project monitorId gets no secrets.
                    load_secrets_for_monitors(&self.pool, &self.secrets, &[mid], Some(project_id))
                        .await?
                        .remove(&mid)
                        .unwrap_or_default()
                }
                None => {
                    load_project_all_monitor_secrets(&self.pool, &self.secrets, project_id).await?
                }
            };
            if secrets.is_empty() {
                continue;
            }
            let mtype = test
                .get("monitorType")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            if let Some(steps) = test.get_mut("monitorSteps") {
                let values = populate_secrets_in_monitor_steps(
                    steps,
                    mtype.as_deref(),
                    &secrets,
                    hand_secret_values_to_hide,
                );
                filled_in.push((test_id, values));
            }
        }
        Ok(filled_in)
    }
}

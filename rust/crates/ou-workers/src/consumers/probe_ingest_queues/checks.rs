//! What a probe's checks of an OpenStack cloud found: kept with the check, where the cloud's
//! Checks page reads it, and stored as readings of the cloud.

use super::check_readings::CheckReadings;
use super::check_report::{
    known, ApiResult, CheckReport, Found, List, Phase, PhaseVerdict, Run, RunBrief, RunStatus,
    MAX_REGIONS, RUNS_KEPT,
};
use super::{clip_chars, db_err, ProbeIngestQueueConsumer};
use crate::cron::HandlerError;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;
use sqlx::PgConnection;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The column of a project's id holds 500 characters, and Keystone's are 32 long.
const MAX_PROJECT_ID: usize = 255;

/// What a lifecycle check is left without once it is off and has cleared up: only its runs used it.
const WITHOUT_KEY: &str = r#""osProfilerKey" = NULL, "isOsProfilerKeySet" = FALSE,"#;
/// And without this where the API checks are off, or go on with the cloud's credential. What they
/// report from then on is of that one: a report that is older is left out.
const WITHOUT_CREDENTIAL: &str = r#""credentialSecret" = NULL, "isCredentialSet" = FALSE,
    "credentialBinding" = NULL, "pinnedLifecycleProjectId" = NULL,
    "settingsVersion" = "settingsVersion" + 1,"#;

/// What is known of each region that the lifecycle check runs in, by its name.
pub(super) type Records = BTreeMap<String, RegionRecord>;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct RegionRecord {
    region_name: String,
    /// The newest run that says whether the cloud works.
    #[serde(skip_serializing_if = "Option::is_none")]
    last_verdict: Option<Run>,
    /// Written where somebody changes how often the check runs (`OpenStackCloudCheckHooks`): the
    /// last verdict counts as one of this time, so that it lasts until the run that is next.
    #[serde(skip_serializing_if = "Option::is_none")]
    counts_from: Option<DateTime<Utc>>,
    /// A newer run that does not say so.
    #[serde(skip_serializing_if = "Option::is_none")]
    last_attempt: Option<Run>,
    /// What each phase last came to: passed or failed. A run that stopped early says nothing of
    /// the later ones.
    #[serde(deserialize_with = "known")]
    pub(super) phase_verdicts: BTreeMap<Phase, PhaseVerdict>,
    recent: List<RunBrief, RUNS_KEPT>,
}

impl RegionRecord {
    /// Puts `run` on top. One that is there already changes nothing: a job can run twice.
    fn add(&mut self, run: Run) {
        let recent = &mut self.recent.0;
        if recent.iter().any(|known| known.run_id == run.run_id) {
            return;
        }
        recent.insert(0, RunBrief::of(&run));
        recent.truncate(RUNS_KEPT);
        self.region_name.clone_from(&run.region_name);
        if !run.status.is_verdict() {
            self.last_attempt = Some(run);
            return;
        }
        for (phase, verdict) in &run.phases {
            match verdict {
                PhaseVerdict::Passed | PhaseVerdict::Failed => {
                    self.phase_verdicts.insert(*phase, *verdict);
                }
                PhaseVerdict::Off => {
                    self.phase_verdicts.remove(phase);
                }
                PhaseVerdict::NotReached => {}
            }
        }
        self.last_verdict = Some(run);
        self.counts_from = None;
        self.last_attempt = None;
    }

    /// The last verdict, while something is known by it `now`: for two and a half `interval`s, and
    /// not where the check is refused its credential. What is over is not said to have recovered:
    /// an incident that is open stays open.
    pub(super) fn verdict(&self, now: DateTime<Utc>, interval: TimeDelta) -> Option<&Run> {
        let run = self.last_verdict.as_ref()?;
        let from = self
            .counts_from
            .map_or(run.finished_at, |from| from.max(run.finished_at));
        (!self.is_refused() && now - from <= interval * 5 / 2).then_some(run)
    }

    /// Whether the check does not write with the credential that it has.
    pub(super) fn is_refused(&self) -> bool {
        let attempt = self.last_attempt.as_ref();
        attempt.is_some_and(|run| run.status == RunStatus::Refused)
    }
}

/// `runs` on top of what each region said `before`. A region that the check no longer runs in is
/// left out, so that nothing more is said of it. One that could not log in names no region, and
/// speaks for all that are `known`.
fn merged(mut before: Records, runs: Vec<Run>, known: &[String]) -> Records {
    let mut after = Records::new();
    for run in runs {
        let of = match run.region_name.as_str() {
            "" if !known.is_empty() => known.to_vec(),
            region => vec![region.to_string()],
        };
        for region_name in of {
            let record = after.entry(region_name.clone());
            let record =
                record.or_insert_with_key(|region| before.remove(region).unwrap_or_default());
            let mut run = run.clone();
            run.region_name = region_name;
            record.add(run);
        }
    }
    after
}

/// The check that a report is of.
struct Check {
    project_id: Uuid,
    cloud_id: Uuid,
    cloud_name: String,
    is_api_on: bool,
    is_lifecycle_on: bool,
    /// It was switched off, and what it had made in the cloud is still to be deleted.
    is_sweep_pending: bool,
    /// The API checks can log in with the credential that the cloud is collected with: they go to
    /// its own address, through the probe that collects it.
    has_clouds_credential: bool,
    /// The lifecycle check is off and has cleared up, and its credential is still there: an
    /// earlier version kept it while the API checks were on.
    is_left_over: bool,
    interval: TimeDelta,
    /// What the API checks found the last time.
    last_api: Option<ApiResult>,
    records: Records,
}

impl Check {
    /// `None` where the probe does not run it (any more), or where its settings were changed
    /// since: the report can be of another project, or of another credential.
    async fn locked(
        connection: &mut PgConnection,
        probe_id: Uuid,
        report: &CheckReport,
        is_billing_enabled: bool,
    ) -> Result<Option<Self>, sqlx::Error> {
        type Kept = Option<Value>;
        type Row = (
            Uuid,
            Uuid,
            String,
            bool,
            bool,
            bool,
            bool,
            bool,
            i32,
            Kept,
            Kept,
        );
        let row: Option<Row> = sqlx::query_as(
            r#"SELECT r."projectId", cloud."_id", cloud."name", r."isApiCheckEnabled",
                      r."isLifecycleCheckEnabled", r."isSweepPending",
                      (COALESCE(r."authUrl", '') = '' AND cloud."collectionMethod" = 'Probe'
                        AND cloud."authUrl" <> '' AND cloud."isCredentialSet"
                        AND cloud."collectionProbeId" = probe."_id") IS TRUE,
                      (NOT r."isLifecycleCheckEnabled" AND NOT r."isSweepPending"
                        AND r."isCredentialSet" AND r."pinnedLifecycleProjectId" <> '') IS TRUE,
                      r."lifecycleCheckIntervalInMinutes", r."apiCheckResult",
                      r."lifecycleRecords"
               FROM "OpenStackCloudCheck" AS r
               JOIN "OpenStackCloud" AS cloud ON cloud."_id" = r."openStackCloudId"
               JOIN "Probe" AS probe
                 ON probe."_id" = COALESCE(r."probeId", cloud."collectionProbeId")
               WHERE r."_id" = $1 AND probe."_id" = $2 AND r."settingsVersion" = $3
                 AND CASE WHEN probe."isGlobalProbe" THEN NOT $4
                          ELSE probe."projectId" = r."projectId" END
                 AND r."deletedAt" IS NULL AND cloud."deletedAt" IS NULL
                 AND probe."deletedAt" IS NULL
               FOR NO KEY UPDATE OF r"#,
        )
        .bind(report.open_stack_cloud_check_id)
        .bind(probe_id)
        .bind(report.settings_version)
        .bind(is_billing_enabled)
        .fetch_optional(connection)
        .await?;
        let Some((
            project_id,
            cloud_id,
            cloud_name,
            is_api_on,
            is_lifecycle_on,
            is_sweep_pending,
            has_clouds_credential,
            is_left_over,
            interval,
            last_api,
            records,
        )) = row
        else {
            return Ok(None);
        };
        // What of them cannot be read starts anew.
        let records = records.and_then(|kept| known(kept).ok());
        Ok(Some(Self {
            project_id,
            cloud_id,
            cloud_name,
            is_api_on,
            is_lifecycle_on,
            is_sweep_pending,
            has_clouds_credential,
            is_left_over,
            interval: TimeDelta::minutes(interval.into()),
            last_api: last_api.and_then(|kept| serde_json::from_value(kept).ok()),
            records: records.unwrap_or_default(),
        }))
    }

    /// The cloud's regions, for what was `found` without naming any: a probe reads them from the
    /// catalog, and that comes with a token. They are those that the check itself last found, or
    /// else the cloud's other check, or else its agent. None where nobody knows them yet.
    async fn known_regions(
        &self,
        found: &Found,
        connection: &mut PgConnection,
    ) -> Result<Vec<String>, sqlx::Error> {
        let of_api = self.last_api.iter().flat_map(|last| &last.region_names.0);
        let of_runs = self.records.keys().filter(|region| !region.is_empty());
        let mut last: [Vec<String>; 2] = [of_api.cloned().collect(), of_runs.cloned().collect()];
        if matches!(found, Found::Lifecycle { .. }) {
            last.reverse();
        }
        if let Some(regions) = last.into_iter().find(|regions| !regions.is_empty()) {
            return Ok(regions);
        }
        sqlx::query_scalar(
            r#"SELECT DISTINCT "regionName" FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = 'Api'
                 AND "regionName" <> '' AND "deletedAt" IS NULL
               ORDER BY 1 LIMIT $3"#,
        )
        .bind(self.project_id)
        .bind(self.cloud_id)
        .bind(MAX_REGIONS as i64)
        .fetch_all(connection)
        .await
    }

    /// What changes in the columns of a lifecycle check that is off, after `sweeps`: its key and
    /// its credential were kept for them, and the credential is kept on for API checks that have
    /// no other.
    fn once_swept(&self, sweeps: &[Run]) -> String {
        let is_clean = sweeps.iter().all(|run| {
            let janitor = run.janitor.as_ref();
            janitor.is_some_and(|janitor| janitor.remaining_count.0 == 0)
        });
        if !is_clean || !self.is_sweep_pending {
            return String::new();
        }
        let mut changed = vec![r#""isSweepPending" = FALSE,"#];
        if !self.is_lifecycle_on {
            changed.push(WITHOUT_KEY);
            if !self.is_api_on || self.has_clouds_credential {
                changed.push(WITHOUT_CREDENTIAL);
            }
        }
        changed.concat()
    }
}

impl ProbeIngestQueueConsumer {
    /// Keeps what a check found and stores its readings, while this probe runs the check and with
    /// the settings that the report is of.
    pub(super) async fn keep_check_report(
        &self,
        probe_id: Uuid,
        report: CheckReport,
    ) -> Result<(), HandlerError> {
        let id = report.open_stack_cloud_check_id;
        let billing = self.deps.billing_enabled;
        let mut transaction = self.deps.pool.begin().await.map_err(db_err)?;
        let check = Check::locked(&mut transaction, probe_id, &report, billing);
        let Some(mut check) = check.await.map_err(db_err)? else {
            tracing::debug!(
                %id, %probe_id,
                "Left out what a probe found that does not run this OpenStack check (any more), or not with these settings"
            );
            return Ok(());
        };
        let update = |set: &str| {
            sqlx::AssertSqlSafe(format!(
                r#"UPDATE "OpenStackCloudCheck"
                   SET {set}, "checkError" = NULL, "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = $1"#
            ))
        };
        let known_regions = check.known_regions(&report.found, &mut transaction);
        let known_regions = known_regions.await.map_err(db_err)?;
        let mut readings = CheckReadings::new(Utc::now());
        let query = match report.found {
            Found::Api { mut api } => {
                if let Some(last) = check.last_api.take() {
                    api.take_over(last);
                }
                readings.add_api(&api, &known_regions);
                let left_over = if check.is_left_over && check.has_clouds_credential {
                    [WITHOUT_KEY, WITHOUT_CREDENTIAL].concat()
                } else {
                    String::new()
                };
                let set = format!(r#"{left_over} "apiCheckResult" = $2, "lastApiCheckAt" = NOW()"#);
                sqlx::query(update(&set)).bind(id).bind(Json(api))
            }
            Found::Lifecycle {
                lifecycle: List(runs),
            } if runs.iter().all(|run| run.status == RunStatus::Swept) => {
                let changed = check.once_swept(&runs);
                let set = format!(r#"{changed} "lastLifecycleCheckAt" = NOW()"#);
                sqlx::query(update(&set)).bind(id)
            }
            Found::Lifecycle {
                lifecycle: List(runs),
            } => {
                // The first run that says which project it is in pins it: a credential of another
                // project with that name is refused from then on.
                let mut runs_in = runs.iter().filter(|run| run.status != RunStatus::Refused);
                let project = runs_in.find_map(|run| run.verified_project_id.as_deref());
                let project = project.map(|id| clip_chars(id, MAX_PROJECT_ID));
                check.records = merged(check.records, runs, &known_regions);
                let set = r#""lifecycleRecords" = $2, "lastLifecycleCheckAt" = NOW(),
                    "pinnedLifecycleProjectId" =
                        COALESCE(NULLIF("pinnedLifecycleProjectId", ''), $3)"#;
                let query = sqlx::query(update(set)).bind(id);
                query.bind(Json(&check.records)).bind(project)
            }
        };
        query.execute(&mut *transaction).await.map_err(db_err)?;
        transaction.commit().await.map_err(db_err)?;
        if check.is_lifecycle_on {
            readings.add_lifecycle(&check.records, check.interval);
        }
        let version = self.deps.env.app_version();
        let readings = readings.of_the_cloud(&check.cloud_name, &version);
        if let (Some(readings), Some(importer)) = (readings, self.importer()?) {
            let source = format!("{}:{id}", self.kind.queue_name());
            importer
                .import_metrics(check.project_id, &source, &readings)
                .await
                .map_err(HandlerError::Failed)?;
        }
        Ok(())
    }
}

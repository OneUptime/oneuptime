//! The checks of OpenStack clouds that a probe runs from outside them
//! (`POST /probe/openstack/checks/work`): the API checks, and the lifecycle check that starts an
//! instance in a project of its own.
//!
//! A check is claimed as it is saved, and what it runs with is decided after that
//! ([`CheckRun::of`]): the credential that it has goes only where it was entered for, though the
//! cloud's address, its probe or its certificates have changed since. One that may not run is not
//! handed out, and the cloud's Checks page says why.

use super::*;
use ou_domain_core::infra_hooks::openstack_checks::{CheckKind, CheckRun};
use sqlx::types::Json;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, column: &str) -> Option<&'a str> {
    record.get(column).and_then(Value::as_str)
}

/// The column with a check's interval in minutes.
fn interval_column(kind: CheckKind) -> &'static str {
    match kind {
        CheckKind::Api => "apiCheckIntervalInMinutes",
        CheckKind::Lifecycle => "lifecycleCheckIntervalInMinutes",
    }
}

/// A check whose turn it is.
struct DueCheck {
    id: Uuid,
    check: Record,
    cloud: Record,
    /// The regions that its last runs were in.
    known_regions: Option<Value>,
}

impl PgProbeWorkStore {
    /// Claims the API checks and the lifecycle checks that are due for this probe.
    pub async fn claim_openstack_checks_work(
        &self,
        probe_id: &str,
        running_api_ids: &[Uuid],
        running_lifecycle_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let api = self
            .claim_openstack_checks(CheckKind::Api, probe, running_api_ids, now)
            .await?;
        let lifecycle = self
            .claim_openstack_checks(CheckKind::Lifecycle, probe, running_lifecycle_ids, now)
            .await?;
        Ok((api, lifecycle))
    }

    async fn claim_openstack_checks(
        &self,
        kind: CheckKind,
        probe: Uuid,
        running: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let mut handed_out = Vec::new();
        let mut jobs = Vec::new();
        for due in self.due_openstack_checks(kind, probe, running, now).await? {
            let id = due.id;
            match self.openstack_check_job(kind, due) {
                Ok(job) => {
                    handed_out.push(id);
                    jobs.push(job);
                }
                Err(reason) => {
                    tracing::debug!(%id, reason, "An OpenStack check was not handed to its probe");
                    sqlx::query(
                        r#"UPDATE "OpenStackCloudCheck"
                           SET "checkError" = $2, "updatedAt" = CURRENT_TIMESTAMP
                           WHERE "_id" = $1 AND "checkError" IS DISTINCT FROM $2"#,
                    )
                    .bind(id)
                    .bind(reason)
                    .execute(&self.pool)
                    .await?;
                }
            }
        }
        if kind == CheckKind::Lifecycle && !handed_out.is_empty() {
            // From here on a run can leave something in the cloud, whether it ever reports or not:
            // a check that is switched off clears up after it.
            sqlx::query(
                r#"UPDATE "OpenStackCloudCheck" SET "lastLifecycleCheckAt" = $2
                   WHERE "_id" = ANY($1)"#,
            )
            .bind(&handed_out)
            .bind(now)
            .execute(&self.pool)
            .await?;
        }
        Ok(jobs)
    }

    /// The checks of one kind that are due for this probe, the longest overdue first. The same
    /// statement moves each on by its interval, so that nobody else is handed it.
    async fn due_openstack_checks(
        &self,
        kind: CheckKind,
        probe: Uuid,
        running: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<DueCheck>, sqlx::Error> {
        let (at_once, next, is_on) = match kind {
            CheckKind::Api => (
                OPENSTACK_API_CHECK_CLAIM_CAP,
                "nextApiCheckAt",
                r#"c."isApiCheckEnabled""#,
            ),
            CheckKind::Lifecycle => (
                OPENSTACK_LIFECYCLE_CHECK_CLAIM_CAP,
                "nextLifecycleCheckAt",
                r#"(c."isLifecycleCheckEnabled" OR c."isSweepPending")"#,
            ),
        };
        let free = at_once - i64::try_from(running.len()).unwrap_or(at_once);
        if free <= 0 {
            return Ok(Vec::new());
        }
        let interval = interval_column(kind);
        let sql = format!(
            r#"WITH "due" AS (
                 SELECT c."_id", c."{next}" AS "dueAt"
                 FROM "OpenStackCloudCheck" c
                 INNER JOIN "OpenStackCloud" cloud ON cloud."_id" = c."openStackCloudId"
                 INNER JOIN "Project" p ON p."_id" = c."projectId"
                 WHERE (c."probeId" = $1 OR (c."probeId" IS NULL AND cloud."collectionProbeId" = $1))
                   AND {is_on}
                   AND c."deletedAt" IS NULL
                   AND cloud."deletedAt" IS NULL
                   AND (c."{next}" IS NULL OR c."{next}" <= $2)
                   AND NOT (c."_id" = ANY($4::uuid[]))
                   AND p."deletedAt" IS NULL
                   AND p."isBlocked" = false
                   AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                   AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                 ORDER BY c."{next}" ASC NULLS FIRST
                 LIMIT $3
                 FOR NO KEY UPDATE OF c SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "OpenStackCloudCheck" AS c
                 SET "{next}" = $2 + make_interval(mins => GREATEST(1, c."{interval}")),
                     "updatedAt" = CURRENT_TIMESTAMP
                 FROM "due"
                 WHERE c."_id" = "due"."_id"
                 RETURNING c.*, "due"."dueAt"
               )
               SELECT c."_id",
                      to_jsonb(c) - '{{apiCheckResult,lifecycleRecords}}'::text[] AS "check",
                      to_jsonb(cloud) AS "cloud",
                      CASE WHEN jsonb_typeof(c."lifecycleRecords") = 'object' THEN
                        (SELECT jsonb_agg(region)
                         FROM jsonb_object_keys(c."lifecycleRecords") AS region
                         WHERE region <> '')
                      END AS "knownRegions"
               FROM "claimed" c
               INNER JOIN "OpenStackCloud" cloud ON cloud."_id" = c."openStackCloudId"
               ORDER BY c."dueAt" ASC NULLS FIRST"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(probe)
            .bind(now)
            .bind(free)
            .bind(running)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                let Json(check) = row.try_get("check")?;
                let Json(cloud) = row.try_get("cloud")?;
                Ok(DueCheck {
                    id: row.try_get("_id")?,
                    check,
                    cloud,
                    known_regions: row.try_get("knownRegions")?,
                })
            })
            .collect()
    }

    /// What a probe is given to run a check, or in a sentence for its page why it does not run.
    fn openstack_check_job(&self, kind: CheckKind, due: DueCheck) -> Result<Value, &'static str> {
        let DueCheck {
            id,
            check,
            cloud,
            known_regions,
        } = due;
        let run = CheckRun::of(kind, &check, &cloud)?;
        let (holder, project, project_domain) = if run.is_own_credential {
            (
                &check,
                "credentialProjectName",
                "credentialProjectDomainName",
            )
        } else {
            (&cloud, "projectName", "projectDomainName")
        };
        let secret = self.reveal_opt(text(holder, "credentialSecret").map(str::to_string));
        let credential = build_openstack_credential(
            text(holder, "credentialKind"),
            text(holder, "applicationCredentialId"),
            text(holder, "keystoneUsername"),
            secret.as_deref(),
            text(holder, "userDomainName"),
            text(holder, project),
            text(holder, project_domain),
        )
        .ok_or("The saved credential could not be read. Enter it again.")?;
        let mut job = json!({
            "openStackCloudCheckId": id,
            "openStackCloudId": check.get("openStackCloudId"),
            "cloudName": text(&cloud, "name").unwrap_or_default(),
            "authUrl": run.auth_url,
            "endpointInterface": run.endpoint_interface,
            "regions": run.regions,
            "trustedCertificateFingerprints": run.trusted_certificate_fingerprints,
            "settingsVersion": check.get("settingsVersion"),
            "intervalInMinutes": check.get(interval_column(kind)),
            "credential": credential,
        });
        if kind == CheckKind::Api {
            return Ok(job);
        }
        if run.regions.as_array().is_some_and(Vec::is_empty) {
            // Those that it speaks for if it cannot log in to read the cloud's catalog.
            job["regions"] = known_regions.unwrap_or_else(|| json!([]));
        }
        let options = check.get("lifecycleCheckOptions");
        let options = options.filter(|options| options.is_object()).cloned();
        job["options"] = options.unwrap_or_else(|| json!({}));
        job["checkKey"] = openstack_check_key(id).into();
        job["expectedProjectName"] = json!(text(&check, "lifecycleProjectName"));
        if let Some(pinned) = text(&check, "pinnedLifecycleProjectId").filter(|id| !id.is_empty()) {
            job["pinnedProjectId"] = pinned.into();
        }
        if let Some(key) = self.reveal_opt(text(&check, "osProfilerKey").map(str::to_string)) {
            job["osProfilerKey"] = key.into();
        }
        if check.get("isLifecycleCheckEnabled") != Some(&Value::Bool(true)) {
            job["isSweepOnly"] = true.into();
        }
        Ok(job)
    }
}

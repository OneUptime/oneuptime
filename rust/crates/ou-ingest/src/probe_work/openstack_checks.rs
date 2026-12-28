//! The checks of OpenStack clouds that a probe runs from outside them
//! (`POST /probe/openstack/checks/work`): the API checks, and the lifecycle check that starts an
//! instance in a project of its own.
//!
//! A check is claimed as it is saved, and what it runs with is decided after that
//! ([`CheckRun::of`]): the credential that it has goes only where it was entered for, though the
//! cloud's address, its probe or its certificates have changed since. One that may not run is not
//! handed out, and the cloud's Checks page says why.

use super::planned::{as_json, Planned};
use super::*;
use ou_domain_core::infra_hooks::openstack_checks::{CheckKind, CheckRun};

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

/// The most checks of a kind that a probe runs at once.
fn at_once(kind: CheckKind) -> usize {
    match kind {
        CheckKind::Api => 16,
        CheckKind::Lifecycle => 4,
    }
}

/// A check is run by the probe that is chosen for it, or by the one that collects its cloud.
fn planned(kind: CheckKind) -> Planned {
    let (next, is_on) = match kind {
        CheckKind::Api => ("nextApiCheckAt", r#"r."isApiCheckEnabled""#),
        CheckKind::Lifecycle => (
            "nextLifecycleCheckAt",
            r#"(r."isLifecycleCheckEnabled" OR r."isSweepPending")"#,
        ),
    };
    Planned {
        table: "OpenStackCloudCheck",
        is_its: format!(
            r#"{is_on}
                   AND EXISTS (SELECT 1 FROM "OpenStackCloud" cloud
                               WHERE cloud."_id" = r."openStackCloudId"
                                 AND cloud."deletedAt" IS NULL
                                 AND COALESCE(r."probeId", cloud."collectionProbeId") = $1)"#
        ),
        is_new: "TRUE",
        next,
        interval: interval_column(kind),
        also_written: "",
        beside: format!(
            r#"(SELECT {} FROM "OpenStackCloud" cloud
                WHERE cloud."_id" = r."openStackCloudId")"#,
            as_json("cloud")
        ),
        set_aside_sources: vec![
            (
                r#""OpenStackCloudCheck" r"#.to_string(),
                r#"r."probeId" = $1"#.to_string(),
            ),
            (
                r#""OpenStackCloudCheck" r INNER JOIN "OpenStackCloud" cloud ON cloud."_id" = r."openStackCloudId""#
                    .to_string(),
                r#"r."probeId" IS NULL AND cloud."collectionProbeId" = $1"#.to_string(),
            ),
        ],
        set_aside_extra_joins: r#"LEFT JOIN "OpenStackCloud" cloud ON cloud."_id" = r."openStackCloudId""#,
        set_aside_is_probes_row: r#"(r."probeId" = $1 OR (r."probeId" IS NULL AND cloud."collectionProbeId" = $1))"#,
        set_aside_claimable_self: format!(
            r#"{is_on} AND cloud."_id" IS NOT NULL AND cloud."deletedAt" IS NULL"#
        ),
    }
}

impl PgProbeWorkStore {
    /// The checks of a kind that are due for a probe which is `running` some already.
    pub(crate) async fn claim_openstack_checks(
        &self,
        kind: CheckKind,
        probe: Uuid,
        running: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let due = self
            .claim_due(&planned(kind), probe, running, at_once(kind), now)
            .await?;
        let mut handed_out = Vec::new();
        let mut jobs = Vec::new();
        for due in due {
            let (Value::Object(check), Value::Object(cloud)) = due else {
                continue;
            };
            let Some(id) = text(&check, "_id").and_then(parse_uuid) else {
                continue;
            };
            match self.openstack_check_job(kind, id, &check, &cloud) {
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

    /// When the next check of a kind is due for a probe which is `running` some already.
    pub(crate) async fn next_openstack_check_at(
        &self,
        kind: CheckKind,
        probe: Uuid,
        running: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        self.next_due_at(&planned(kind), probe, running, now).await
    }

    /// What a probe is given to run a check, or in a sentence for its page why it does not run.
    fn openstack_check_job(
        &self,
        kind: CheckKind,
        id: Uuid,
        check: &Record,
        cloud: &Record,
    ) -> Result<Value, &'static str> {
        let run = CheckRun::of(kind, check, cloud)?;
        let (holder, project, project_domain) = if run.is_own_credential {
            (
                check,
                "credentialProjectName",
                "credentialProjectDomainName",
            )
        } else {
            (cloud, "projectName", "projectDomainName")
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
            "cloudName": text(cloud, "name").unwrap_or_default(),
            "authUrl": run.auth_url,
            "endpointInterface": run.endpoint_interface,
            // None is every region that the catalog names when the check runs: a probe that was
            // given those of the last run would never look at one that is added later.
            "regions": run.regions,
            "trustedCertificateFingerprints": run.trusted_certificate_fingerprints,
            "settingsVersion": check.get("settingsVersion"),
            "intervalInMinutes": check.get(interval_column(kind)),
            "credential": credential,
        });
        if kind == CheckKind::Api {
            return Ok(job);
        }
        let options = check.get("lifecycleCheckOptions");
        let options = options.filter(|options| options.is_object()).cloned();
        job["options"] = options.unwrap_or_else(|| json!({}));
        job["checkKey"] = openstack_check_key(id).into();
        job["expectedProjectName"] = json!(text(check, "lifecycleProjectName"));
        if let Some(pinned) = text(check, "pinnedLifecycleProjectId").filter(|id| !id.is_empty()) {
            job["pinnedProjectId"] = pinned.into();
        }
        if let Some(key) = self.reveal_opt(text(check, "osProfilerKey").map(str::to_string)) {
            job["osProfilerKey"] = key.into();
        }
        if check.get("isLifecycleCheckEnabled") != Some(&Value::Bool(true)) {
            job["isSweepOnly"] = true.into();
        }
        Ok(job)
    }
}

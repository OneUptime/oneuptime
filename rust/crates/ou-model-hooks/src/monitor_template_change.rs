//! A change of monitors' template: what it says of itself to the hooks of the monitors it writes,
//! which fields of a monitor's step it leaves as they are, and what it leaves on the alert policy
//! whose monitors it moved.
//!
//! A link, an unlink and a sync of a template write a monitor's criteria, and the monitors' hooks
//! resolve what the criteria a write takes away have opened, as for any other write of them. What
//! differs is the reason the resolved records give, and that the change counts them for the person
//! who asked for it. Node's `MonitorCriteriaReplaced.withinChange`.

use sqlx::PgPool;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Why a monitor's criteria were replaced (`CriteriaReplacedBecause` in `MonitorCriteriaReplaced.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CriteriaReplacedBecause {
    /// Linked to a template whose criteria replaced the monitor's.
    LinkedToTemplate,
    /// Unlinked from its template with `clearTemplateSettings: true`.
    ClearedOnUnlink,
    /// Synced from its template which no longer carries the criteria.
    SyncedFromTemplate,
    /// Direct criteria edit outside a template operation.
    CriteriaChanged,
}

/// How many records a change of criteria resolved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResolvedRecords {
    pub incidents: u64,
    pub alerts: u64,
}

/// The change a write of a monitor's criteria belongs to.
#[derive(Debug)]
pub struct CriteriaChange {
    pub because: CriteriaReplacedBecause,
    pub template_name: String,
    incidents: AtomicU64,
    alerts: AtomicU64,
}

impl CriteriaChange {
    /// Counts what a write of this change resolved.
    pub fn count(&self, resolved: ResolvedRecords) {
        self.incidents
            .fetch_add(resolved.incidents, Ordering::Relaxed);
        self.alerts.fetch_add(resolved.alerts, Ordering::Relaxed);
    }
}

tokio::task_local! {
    static CHANGE: Arc<CriteriaChange>;
}

/// Runs `writes`, the writes of one change of monitors' template, and answers with what they
/// answered and with how many records their hooks resolved.
pub async fn within_criteria_change<F: Future>(
    because: CriteriaReplacedBecause,
    template_name: &str,
    writes: F,
) -> (F::Output, ResolvedRecords) {
    let change = Arc::new(CriteriaChange {
        because,
        template_name: template_name.to_string(),
        incidents: AtomicU64::new(0),
        alerts: AtomicU64::new(0),
    });
    let output = CHANGE.scope(Arc::clone(&change), writes).await;
    let resolved = ResolvedRecords {
        incidents: change.incidents.load(Ordering::Relaxed),
        alerts: change.alerts.load(Ordering::Relaxed),
    };
    (output, resolved)
}

/// The change of monitors' template that the write now running belongs to.
pub fn running_criteria_change() -> Option<Arc<CriteriaChange>> {
    CHANGE.try_with(Arc::clone).ok()
}

/// Says on the alert policies that name `template_id`, or on `policy_id` alone, that their monitors
/// run it (`templateSyncedAt`), of each once none of its monitors is on another template
/// (`onPolicyMonitorsMoved`, `onMonitorTemplateSynced`).
pub async fn stamp_policies_on_template(
    pool: &PgPool,
    project_id: Uuid,
    template_id: Uuid,
    policy_id: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "NetworkAlertPolicy" p
           SET "templateSyncedAt" = now(), "updatedAt" = now(), "version" = p."version" + 1
           WHERE p."projectId" = $1 AND p."monitorTemplateId" = $2 AND p."deletedAt" IS NULL
             AND ($3::uuid IS NULL OR p."_id" = $3)
             AND NOT EXISTS (
                 SELECT 1 FROM "Monitor" m
                 WHERE m."projectId" = $1 AND m."networkAlertPolicyId" = p."_id"
                   AND m."deletedAt" IS NULL
                   AND m."monitorTemplateId" IS DISTINCT FROM $2)"#,
    )
    .bind(project_id)
    .bind(template_id)
    .bind(policy_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// What a monitor's step keeps when its template leaves `field` alone (`doNotSyncFields`): the
/// path of each property that the field stands for (`MonitorTemplateSyncFieldUtil.getPaths`).
pub fn kept_step_paths(field: &str) -> Vec<String> {
    const CONNECTION: [&str; 9] = [
        "databaseType",
        "host",
        "port",
        "databaseName",
        "username",
        "password",
        "useWindowsIntegratedAuthentication",
        "useSsl",
        "rejectUnauthorizedSsl",
    ];
    let (parent, properties): (&str, &[&str]) = match field {
        "requestBody" => ("", &["requestBody", "requestBodyFormat"]),
        // What is asked there belongs to the port: a monitor with a port of its own has no
        // directory (LDAP) behind it because the template's port has one.
        "monitorDestinationPort" => ("", &["monitorDestinationPort", "requireLdapAnswer"]),
        "tlsClientAuthentication" => (
            "",
            &[
                "tlsClientCertificate",
                "tlsClientKey",
                "tlsClientKeyPassphrase",
            ],
        ),
        "dnsMonitor.resolver" => ("dnsMonitor.", &["hostname", "port"]),
        "sqlMonitor.connection" => ("sqlMonitor.", &CONNECTION),
        "databaseMonitor.connection" => ("databaseMonitor.", &CONNECTION),
        "externalStatusPageMonitor.components" => (
            "externalStatusPageMonitor.",
            &["componentGroupName", "componentNames", "componentName"],
        ),
        "kubernetesMonitor.resources" => {
            ("kubernetesMonitor.", &["resourceScope", "resourceFilters"])
        }
        "storageArrayMonitor.arrayIdentifier" => (
            "storageArrayMonitor.",
            &["arrayIdentifier", "storageSystem"],
        ),
        _ => return vec![field.to_string()],
    };
    let paths = properties.iter();
    paths
        .map(|property| format!("{parent}{property}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_kept_with_all_it_stands_for() {
        for (field, kept) in [
            ("requestHeaders", "requestHeaders"),
            ("dnsMonitor.queryName", "dnsMonitor.queryName"),
            ("requestBody", "requestBody requestBodyFormat"),
            ("monitorDestinationPort", "monitorDestinationPort requireLdapAnswer"),
            (
                "tlsClientAuthentication",
                "tlsClientCertificate tlsClientKey tlsClientKeyPassphrase",
            ),
            ("dnsMonitor.resolver", "dnsMonitor.hostname dnsMonitor.port"),
            (
                "externalStatusPageMonitor.components",
                "externalStatusPageMonitor.componentGroupName externalStatusPageMonitor.componentNames externalStatusPageMonitor.componentName",
            ),
            (
                "kubernetesMonitor.resources",
                "kubernetesMonitor.resourceScope kubernetesMonitor.resourceFilters",
            ),
            (
                "storageArrayMonitor.arrayIdentifier",
                "storageArrayMonitor.arrayIdentifier storageArrayMonitor.storageSystem",
            ),
        ] {
            assert_eq!(kept_step_paths(field).join(" "), kept);
        }
        for kind in ["sqlMonitor", "databaseMonitor"] {
            let kept = kept_step_paths(&format!("{kind}.connection"));
            assert_eq!(kept.len(), 9);
            for property in ["host", "port", "password", "useSsl"] {
                assert!(kept.contains(&format!("{kind}.{property}")), "{property}");
            }
        }
    }

    #[tokio::test]
    async fn a_write_knows_the_change_it_belongs_to_and_is_counted_for_it() {
        assert!(running_criteria_change().is_none());
        let writes = async {
            let change = running_criteria_change();
            for (incidents, alerts) in [(2, 0), (1, 4)] {
                if let Some(change) = &change {
                    change.count(ResolvedRecords { incidents, alerts });
                }
            }
            change.map(|change| (change.because, change.template_name.clone()))
        };
        let because = CriteriaReplacedBecause::LinkedToTemplate;
        let (seen, resolved) = within_criteria_change(because, "Core switches", writes).await;
        assert_eq!(seen, Some((because, "Core switches".to_string())));
        assert_eq!((resolved.incidents, resolved.alerts), (3, 4));
        assert!(running_criteria_change().is_none());
    }
}

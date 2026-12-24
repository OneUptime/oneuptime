//! What a project uses (`ProductUsage.ts` and the reading half of `ProjectProductsService.ts`):
//! which products have something in them. The products menu, Home, Search, the counts in the
//! Dashboard's header and Setup Health leave out a product that is not in use.

use crate::data_store_kinds::{
    DATA_OBSERVABILITY_KINDS, DECLARED_DATA_STORE_KINDS, OBJECT_STORE_KINDS,
};
use crate::metadata::find_table;
use crate::milestones::ActivationMilestone;
use crate::props::InteractionProps;
use crate::rbac::HeldPermissions;
use crate::server_products::ProductKey;
use crate::table_permission::ModelPermissions;
use crate::DatabaseRequestType;
use sqlx::{PgPool, Row as _};
use std::collections::HashMap;
use uuid::Uuid;

/// What a project has something of. A product left out has nothing to set up and no mark.
pub type ProductUsage = HashMap<ProductKey, bool>;

/// A table's name, and the condition its records meet.
type Counted = (&'static str, fn() -> String);

/// How a product is known to have something in it.
enum CountedBy {
    /// Its main record exists, archived or not: the one its first page counts.
    Record(&'static str),
    /// One of these tables has a record that meets the condition beside it.
    SomeRecords(&'static [Counted]),
    /// Its first data arrived.
    FirstData(ActivationMilestone),
}

/// The products whose use is known (`PRODUCT_RECORD_MODELS`, `PRODUCT_USAGE_RECORDS`,
/// `PRODUCT_USAGE_MILESTONES`).
const COUNTED_BY: &[(ProductKey, CountedBy)] = &[
    (ProductKey::Monitors, CountedBy::Record("Monitor")),
    (ProductKey::Incidents, CountedBy::Record("Incident")),
    (ProductKey::Alerts, CountedBy::Record("Alert")),
    (ProductKey::OnCall, CountedBy::Record("OnCallDutyPolicy")),
    (ProductKey::StatusPages, CountedBy::Record("StatusPage")),
    (
        ProductKey::ScheduledMaintenance,
        CountedBy::Record("ScheduledMaintenance"),
    ),
    (ProductKey::Slos, CountedBy::Record("ServiceLevelObjective")),
    (
        ProductKey::Logs,
        CountedBy::FirstData(ActivationMilestone::FirstLogsReceived),
    ),
    (
        ProductKey::Metrics,
        CountedBy::FirstData(ActivationMilestone::FirstMetricsReceived),
    ),
    (
        ProductKey::Traces,
        CountedBy::FirstData(ActivationMilestone::FirstTracesReceived),
    ),
    (
        ProductKey::Profiles,
        CountedBy::FirstData(ActivationMilestone::FirstProfilesReceived),
    ),
    (
        ProductKey::Exceptions,
        CountedBy::FirstData(ActivationMilestone::FirstExceptionsReceived),
    ),
    (
        ProductKey::Llm,
        CountedBy::FirstData(ActivationMilestone::FirstLlmCallsReceived),
    ),
    (
        ProductKey::DataObservability,
        CountedBy::SomeRecords(&[(
            "DataStore",
            r#""isArchived" = false AND ("kind" = ANY($2) OR ("kind" = ANY($3) AND "watchedPaths" IS NOT NULL))"#,
        )]),
    ),
    // The map of services is drawn from their traces.
    (
        ProductKey::Topology,
        CountedBy::FirstData(ActivationMilestone::FirstTracesReceived),
    ),
    (
        ProductKey::SecurityEvents,
        CountedBy::SomeRecords(&[
            ("SecurityEventConnection", r#""isEnabled" = true"#),
            ("SecurityLogSource", r#""isEnabled" = true"#),
            ("SecurityTelemetrySource", r#""isEnabled" = true"#),
        ]),
    ),
    // Not the stores OneUptime declares by itself: every project with security events has one.
    (
        ProductKey::DataSecurity,
        CountedBy::SomeRecords(&[(
            "DataStore",
            r#""isArchived" = false AND NOT ("kind" = ANY($4))"#,
        )]),
    ),
    (ProductKey::AIInsights, CountedBy::Record("AIInsight")),
    (ProductKey::Code, CountedBy::Record("CodeRepository")),
    (
        ProductKey::Inventory,
        CountedBy::SomeRecords(&[("InventoryItem", r#""isArchived" = false"#)]),
    ),
    (ProductKey::Services, CountedBy::Record("Service")),
    (ProductKey::Databases, CountedBy::Record("DatabaseServer")),
    (ProductKey::Queues, CountedBy::Record("MessageQueue")),
    (ProductKey::Rum, CountedBy::Record("RumApplication")),
    (ProductKey::Hosts, CountedBy::Record("Host")),
    (
        ProductKey::Kubernetes,
        CountedBy::Record("KubernetesCluster"),
    ),
    (ProductKey::Docker, CountedBy::Record("DockerHost")),
    (
        ProductKey::DockerSwarm,
        CountedBy::Record("DockerSwarmCluster"),
    ),
    (ProductKey::Podman, CountedBy::Record("PodmanHost")),
    (ProductKey::Proxmox, CountedBy::Record("ProxmoxCluster")),
    (ProductKey::OpenStack, CountedBy::Record("OpenStackCloud")),
    (ProductKey::VMware, CountedBy::Record("VMwareVCenter")),
    (ProductKey::XcpNg, CountedBy::Record("XcpNgPool")),
    (ProductKey::Ceph, CountedBy::Record("CephCluster")),
    (ProductKey::StorageArrays, CountedBy::Record("StorageArray")),
    (ProductKey::Network, CountedBy::Record("NetworkDevice")),
    (ProductKey::IoT, CountedBy::Record("IoTFleet")),
    (ProductKey::Cloud, CountedBy::Record("CloudConnection")),
    (
        ProductKey::AppPlatforms,
        CountedBy::SomeRecords(&[(
            "CloudResource",
            r#""isArchived" = false AND "cloudResourceKind" = 'environment'"#,
        )]),
    ),
    (
        ProductKey::Serverless,
        CountedBy::Record("ServerlessFunction"),
    ),
    (ProductKey::Dashboards, CountedBy::Record("Dashboard")),
    (ProductKey::Workflows, CountedBy::Record("Workflow")),
    (ProductKey::Runbooks, CountedBy::Record("Runbook")),
    (ProductKey::Forms, CountedBy::Record("Form")),
];

/// Each product with the table of its main record, whose plan is the one the product needs.
pub fn main_records() -> impl Iterator<Item = (ProductKey, &'static str)> {
    COUNTED_BY
        .iter()
        .filter_map(|(product, counted_by)| match counted_by {
            CountedBy::Record(table) => Some((*product, *table)),
            CountedBy::SomeRecords(_) | CountedBy::FirstData(_) => None,
        })
}

/// The products whose use is known, each with whether `has_something` says so.
pub fn usage_of(has_something: impl Fn(ProductKey) -> bool) -> ProductUsage {
    COUNTED_BY
        .iter()
        .map(|(product, _)| (*product, has_something(*product)))
        .collect()
}

/// Asks for every product in one statement: each question is a look into an index of its table.
fn usage_statement() -> String {
    let any = |table: &str, which: &str| {
        format!(
            r#"EXISTS (SELECT 1 FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND ({which}))"#
        )
    };
    let columns: Vec<String> = COUNTED_BY
        .iter()
        .map(|(product, counted_by)| {
            let exists = match counted_by {
                CountedBy::Record(table) => any(table, "true"),
                CountedBy::SomeRecords(tables) => tables
                    .iter()
                    .map(|(table, which)| any(table, which))
                    .collect::<Vec<_>>()
                    .join(" OR "),
                CountedBy::FirstData(milestone) => any(
                    "ProjectMilestone",
                    &format!(r#""milestone" = '{}'"#, milestone.as_str()),
                ),
            };
            format!(r#"({exists}) AS "{product}""#)
        })
        .collect();
    format!("SELECT {}", columns.join(", "))
}

/// Reads what the project uses (`getProjectUsage`).
pub async fn read_product_usage(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<ProductUsage, sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(usage_statement()))
        .bind(project_id)
        .bind(DATA_OBSERVABILITY_KINDS.as_slice())
        .bind(OBJECT_STORE_KINDS.as_slice())
        .bind(DECLARED_DATA_STORE_KINDS.as_slice())
        .fetch_one(pool)
        .await?;
    COUNTED_BY
        .iter()
        .map(|(product, _)| Ok((*product, row.try_get(product.as_str())?)))
        .collect()
}

/// The usage a person may hear of (`readableUsage`): of a product counted by its records, only
/// for whoever may read one of those tables. The first data of a product is no secret to anyone
/// in the project.
pub fn readable_usage(
    usage: ProductUsage,
    props: &InteractionProps,
    project_id: &str,
) -> ProductUsage {
    if props.is_master_admin {
        return usage;
    }
    let held = props
        .tenant_access(project_id)
        .map(|access| HeldPermissions::from_rows(&access.permissions, &[]))
        .unwrap_or_default();
    let may_read = |name: &str| {
        find_table(name).is_some_and(|table| {
            let model = ModelPermissions::for_table(table);
            let read = model.names(DatabaseRequestType::Read);
            held.find_table_wide_block(&read).is_none()
                && held.is_granted_any(&read, model.wildcard(DatabaseRequestType::Read))
        })
    };
    COUNTED_BY
        .iter()
        .filter(|(_, counted_by)| match counted_by {
            CountedBy::Record(table) => may_read(table),
            CountedBy::SomeRecords(tables) => tables.iter().any(|(table, _)| may_read(table)),
            CountedBy::FirstData(_) => true,
        })
        .filter_map(|(product, _)| usage.get(product).map(|has| (*product, *has)))
        .collect()
}

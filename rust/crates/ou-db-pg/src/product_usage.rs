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
    /// Its main record exists, or a record of the other table, archived or not.
    RecordOr(&'static str, &'static str),
    /// One of these tables has a record that meets the condition beside it.
    SomeRecords(&'static [Counted]),
    /// Its first data arrived.
    FirstData(ActivationMilestone),
}

impl CountedBy {
    /// Whether the records of `table` say the product is in use.
    fn counts(&self, table: &str) -> bool {
        match self {
            Self::Record(record) => *record == table,
            Self::RecordOr(record, other) => *record == table || *other == table,
            Self::SomeRecords(tables) => tables.iter().any(|(record, _)| *record == table),
            Self::FirstData(_) => false,
        }
    }

    /// Asks whether the project `$1` has something in the product, of the records that also meet
    /// `which`: a look into an index of each table.
    fn has_something(&self, which: &str) -> String {
        let any = |table: &str, counted: &str| {
            format!(
                r#"EXISTS (SELECT 1 FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND ({counted}) AND {which})"#
            )
        };
        match self {
            Self::Record(table) => any(table, "true"),
            Self::RecordOr(table, other) => {
                format!("{} OR {}", any(table, "true"), any(other, "true"))
            }
            Self::SomeRecords(tables) => tables
                .iter()
                .map(|(table, counted)| any(table, &counted()))
                .collect::<Vec<_>>()
                .join(" OR "),
            Self::FirstData(milestone) => any(
                "ProjectMilestone",
                &format!(r#""milestone" = '{}'"#, milestone.as_str()),
            ),
        }
    }
}

/// These kinds of data stores as a list in a statement.
fn kinds(kinds: &[&str]) -> String {
    let quoted: Vec<String> = kinds.iter().map(|kind| format!("'{kind}'")).collect();
    quoted.join(", ")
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
        CountedBy::SomeRecords(&[("DataStore", || {
            format!(
                r#""isArchived" = false AND ("kind" IN ({}) OR ("kind" IN ({}) AND "watchedPaths" IS NOT NULL))"#,
                kinds(&DATA_OBSERVABILITY_KINDS),
                kinds(&OBJECT_STORE_KINDS)
            )
        })]),
    ),
    // The map of services is drawn from their traces.
    (
        ProductKey::Topology,
        CountedBy::FirstData(ActivationMilestone::FirstTracesReceived),
    ),
    (
        ProductKey::SecurityEvents,
        CountedBy::SomeRecords(&[
            ("SecurityEventConnection", switched_on),
            ("SecurityLogSource", switched_on),
            ("SecurityTelemetrySource", switched_on),
        ]),
    ),
    // Not the stores OneUptime declares by itself: every project with security events has one.
    (
        ProductKey::DataSecurity,
        CountedBy::SomeRecords(&[("DataStore", || {
            format!(
                r#""isArchived" = false AND "kind" NOT IN ({})"#,
                kinds(&DECLARED_DATA_STORE_KINDS)
            )
        })]),
    ),
    (ProductKey::AIInsights, CountedBy::Record("AIInsight")),
    (ProductKey::Code, CountedBy::Record("CodeRepository")),
    (
        ProductKey::Inventory,
        CountedBy::SomeRecords(&[("InventoryItem", || r#""isArchived" = false"#.to_string())]),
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
    // Whoever made a site works with Network, whatever stands there yet.
    (
        ProductKey::Network,
        CountedBy::RecordOr("NetworkDevice", "NetworkSite"),
    ),
    (ProductKey::IoT, CountedBy::Record("IoTFleet")),
    (ProductKey::Cloud, CountedBy::Record("CloudConnection")),
    (
        ProductKey::AppPlatforms,
        CountedBy::SomeRecords(&[("CloudResource", || {
            r#""isArchived" = false AND "cloudResourceKind" = 'environment'"#.to_string()
        })]),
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
            CountedBy::Record(table) | CountedBy::RecordOr(table, _) => Some((*product, *table)),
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

/// A source of security events that is read.
fn switched_on() -> String {
    r#""isEnabled" = true"#.to_string()
}

/// Asks for every product in one statement.
fn usage_statement() -> String {
    let columns: Vec<String> = COUNTED_BY
        .iter()
        .map(|(product, counted_by)| {
            format!(r#"({}) AS "{product}""#, counted_by.has_something("true"))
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
        .fetch_one(pool)
        .await?;
    COUNTED_BY
        .iter()
        .map(|(product, _)| Ok((*product, row.try_get(product.as_str())?)))
        .collect()
}

/// Whether a product counts the records of `table`, so that its first record and its last one
/// change what a project uses (`getProductsOfTable`).
pub(crate) fn is_counted(table: &str) -> bool {
    COUNTED_BY
        .iter()
        .any(|(_, counted_by)| counted_by.counts(table))
}

/// Whether what a project uses changed with a write of `table`: with the record `made`, when it
/// is the first one a product counts, or, with none, with records deleted, when a product has
/// none left. Of several first records made at once, the oldest is the first.
pub(crate) async fn usage_changed(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    made: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    let is_older = format!(
        r#"("createdAt", "_id") < (SELECT made."createdAt", made."_id" FROM "{table}" AS made WHERE made."_id" = $2)"#
    );
    let changes: Vec<String> = COUNTED_BY
        .iter()
        .filter(|(_, counted_by)| counted_by.counts(table))
        .map(|(_, counted_by)| match made {
            Some(_) => format!(
                "(({}) AND NOT ({}))",
                counted_by.has_something(r#""_id" = $2"#),
                counted_by.has_something(&is_older)
            ),
            None => format!("NOT ({})", counted_by.has_something("true")),
        })
        .collect();
    if changes.is_empty() {
        return Ok(false);
    }
    let statement = format!("SELECT {}", changes.join(" OR "));
    let mut question = sqlx::query_scalar(sqlx::AssertSqlSafe(statement)).bind(project_id);
    if let Some(made) = made {
        question = question.bind(made);
    }
    question.fetch_one(pool).await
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
            CountedBy::RecordOr(table, other) => may_read(table) || may_read(other),
            CountedBy::SomeRecords(tables) => tables.iter().any(|(table, _)| may_read(table)),
            CountedBy::FirstData(_) => true,
        })
        .filter_map(|(product, _)| usage.get(product).map(|has| (*product, *has)))
        .collect()
}

//! What a production review reads of the project's data, against a real PostgreSQL holding the
//! Node release's schema: the Sensitive data section's knowledge of production (where the
//! service's telemetry held the data, the scrub rule that masks it, the store a migration's table
//! is in - for a private repository alone) and the Data section's watched tables (the services
//! that read them, the tables built from them, their dashboards and their copy on staging).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_ai::code_fix::telemetry_scope::{RepositoryServices, ScopedService};
use ou_ai::code_task::readiness::ResolvableRepository;
use ou_ai::production_review::report::ProductionReviewDataChange;
use ou_ai::production_review::runner::{RepositoryPrivacy, SensitiveDataInput};
use ou_ai::production_review::scope::{ProductionReviewScope, RumApplicationFacts, ScopeReads};
use ou_ai::production_review::sensitive_report::ProductionReviewSensitiveDataJson;
use ou_code_host::hosts::types::CodeHostChangedFile;
use ou_db_pg::DbError;
use ou_domain_platform::data_observability::collection::DatabaseHostGuard;
use ou_domain_platform::data_observability::staging_comparison::StagingTableComparison;
use ou_domain_platform::data_security::telemetry_scrub_coverage::scrub_coverage;
use ou_domain_platform::production_review::data_impact::DataImpactReads;
use ou_domain_platform::production_review::sensitive_data::section::SensitiveDataSection;
use uuid::Uuid;

use crate::support::{Harness, TestResult};

/// No RUM application: the files are a service's.
struct NoApplications;

#[async_trait]
impl ScopeReads for NoApplications {
    async fn repository_services(
        &self,
        _project_id: Uuid,
        _code_repository_id: Uuid,
    ) -> Result<RepositoryServices, DbError> {
        Ok(RepositoryServices {
            repository: None,
            services: Vec::new(),
            gap: None,
        })
    }

    async fn resolvable_repositories(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        Ok(Vec::new())
    }

    async fn rum_applications(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<RumApplicationFacts>, DbError> {
        Ok(Vec::new())
    }
}

/// A repository's visibility, as its host would say it, and how often it was asked.
struct Privacy {
    is_private: bool,
    asked: AtomicUsize,
}

impl Privacy {
    fn new(is_private: bool) -> Self {
        Self {
            is_private,
            asked: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl RepositoryPrivacy for Privacy {
    async fn is_private(&self) -> bool {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.is_private
    }
}

#[derive(Debug)]
struct AnyHost;

#[async_trait]
impl DatabaseHostGuard for AnyHost {
    async fn refusal(&self, _host: &str) -> Option<String> {
        None
    }
}

fn changed(filename: &str, patch: &str) -> CodeHostChangedFile {
    CodeHostChangedFile {
        filename: filename.to_string(),
        previous_filename: None,
        status: "modified".to_string(),
        additions: 1,
        deletions: 0,
        patch: Some(patch.to_string()),
    }
}

fn checkout(id: Uuid) -> ScopedService {
    ScopedService {
        id,
        name: "checkout-api".to_string(),
        method: "stack-trace",
        evidence: String::new(),
        path_in_repository: None,
    }
}

const SIGNUP_PATCH: &str = "@@ -10,2 +10,3 @@\n export async function signup(customer: Customer): Promise<void> {\n+  logger.info(\"signup\", { email: customer.email });\n   await customers.create(customer);";

async fn service(h: &Harness, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    h.run(&[&format!(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{id}', 1, '{{project}}', '{name}', '{name}')"#
    )])
    .await?;
    Ok(id)
}

#[tokio::test]
async fn the_sensitive_data_section_knows_where_productions_telemetry_held_it_and_the_rule_that_masks_it(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let api = service(&h, "checkout-api").await?;
    let logs = Uuid::new_v4();
    let seen = (Utc::now() - Duration::days(2)).to_rfc3339();
    let old = (Utc::now() - Duration::days(400)).to_rfc3339();
    h.run(&[
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
               VALUES ('{logs}', 1, '{{project}}', 'checkout-api logs', 'telemetry:{api}:Logs', 'Logs', '{api}')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "location", "lastSeenAt", "isSuppressed", "isScrubbed")
               VALUES (1, '{{project}}', '{logs}', 'a', 'email-address', 'Email address', 'attributes.email', '{seen}', false, false),
                      (1, '{{project}}', '{logs}', 'b', 'email-address', 'Email address', 'attributes.user.email', '{old}', false, false),
                      (1, '{{project}}', '{logs}', 'c', 'email-address', 'Email address', 'body', '{seen}', true, false)"#
        ),
        // A rule turned off, and one deleted, come first in the rules' order but mask nothing.
        r#"INSERT INTO "LogScrubRule" ("version", "projectId", "name", "patternType", "fieldsToScrub", "isEnabled", "sortOrder")
           VALUES (1, '{project}', 'Off', 'email', 'both', false, 1),
                  (1, '{project}', 'Mask emails', 'email', 'both', true, 3)"#,
        r#"INSERT INTO "LogScrubRule" ("version", "projectId", "name", "patternType", "fieldsToScrub", "isEnabled", "sortOrder", "deletedAt")
           VALUES (1, '{project}', 'Deleted', 'email', 'both', true, 2, now())"#,
    ])
    .await?;
    let coverage = scrub_coverage(&h.pool, h.project).await?;
    assert_eq!(
        coverage
            .rules
            .iter()
            .map(|rule| rule.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Mask emails"]
    );
    let section = SensitiveDataSection::new(
        h.pool.clone(),
        Arc::new(ProductionReviewScope::new(Arc::new(NoApplications))),
    );
    let files = [changed("services/checkout/src/signup.ts", SIGNUP_PATCH)];
    let services = [checkout(api)];
    let privacy = Privacy::new(true);
    let found = section
        .find(SensitiveDataInput {
            project_id: h.project,
            code_repository_id: Uuid::new_v4(),
            files: &files,
            services: &services,
            is_fail_on: true,
            now: Utc::now(),
            privacy: &privacy,
        })
        .await?;
    assert_eq!(found.points.len(), 1, "{found:?}");
    let point = &found.points[0];
    assert_eq!(point.check_id, "sensitive-data-in-telemetry");
    let production = point.production.clone().unwrap_or_default();
    // The finding of the window at the line's own place; the suppressed and the old ones are not.
    assert_eq!(
        production
            .held_before
            .unwrap_or_default()
            .iter()
            .map(|place| (
                place.location.as_str(),
                place.service_name.as_str(),
                place.store_kind.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![("attributes.email", "checkout-api", "Logs")]
    );
    assert_eq!(
        production.masked_at_ingest_by.as_deref(),
        Some("Mask emails")
    );
    // No migration: the repository's visibility is never asked.
    assert_eq!(privacy.asked.load(Ordering::SeqCst), 0);
    Ok(())
}

async fn migration_section(
    section: &SensitiveDataSection,
    project_id: Uuid,
    files: &[CodeHostChangedFile],
    privacy: &Privacy,
) -> Result<ProductionReviewSensitiveDataJson, String> {
    section
        .find(SensitiveDataInput {
            project_id,
            code_repository_id: Uuid::new_v4(),
            files,
            services: &[],
            is_fail_on: true,
            now: Utc::now(),
            privacy,
        })
        .await
}

const SSN_MIGRATION: &str =
    "@@ -0,0 +1,1 @@\n+ALTER TABLE customers ADD COLUMN customer_ssn VARCHAR(11);";

#[tokio::test]
async fn a_migrations_table_is_known_for_a_private_repository_alone() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let orders = Uuid::new_v4();
    let seen = (Utc::now() - Duration::days(1)).to_rfc3339();
    h.run(&[
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "environment", "sensitivity", "dataTypeIds", "exposure")
               VALUES ('{orders}', 1, '{{project}}', 'orders-db', 'db:orders', 'PostgreSQL',
                   'Production', 'Restricted', '["us-ssn", "email-address"]', 'Public')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "dataTypeName", "sensitivity", "location", "locationKind",
                   "matchCount", "lastSeenAt", "isSuppressed")
               VALUES (1, '{{project}}', '{orders}', 'a', 'us-ssn', 'US Social Security number', 'Restricted',
                   'public.customers.ssn_last4', 'Column', 40, '{seen}', false),
                      (1, '{{project}}', '{orders}', 'b', 'us-ssn', 'US Social Security number', 'Restricted',
                   'public.customers_audit.ssn', 'Column', 40, '{seen}', false)"#
        ),
    ])
    .await?;
    let section = SensitiveDataSection::new(
        h.pool.clone(),
        Arc::new(ProductionReviewScope::new(Arc::new(NoApplications))),
    );
    let files = [changed(
        "db/migrations/20261124_add_customer_ssn.sql",
        SSN_MIGRATION,
    )];
    let private = Privacy::new(true);
    let known = migration_section(&section, h.project, &files, &private).await?;
    assert_eq!(private.asked.load(Ordering::SeqCst), 1);
    let production = known
        .points
        .first()
        .and_then(|point| point.production.clone())
        .unwrap_or_default();
    let store = production.store.unwrap_or_default();
    assert_eq!(
        (
            store.name.as_str(),
            store.sensitivity.as_str(),
            store.exposure.as_deref()
        ),
        ("orders-db", "Restricted", Some("Public"))
    );
    let table = production.table.unwrap_or_default();
    assert_eq!(table.name, "public.customers");
    // Another table's column is not this table's.
    assert_eq!(
        table
            .same_data
            .iter()
            .map(|column| column.location.as_str())
            .collect::<Vec<_>>(),
        vec!["public.customers.ssn_last4"]
    );
    // A public repository's point says only what the diff shows.
    let public = Privacy::new(false);
    let unknown = migration_section(&section, h.project, &files, &public).await?;
    assert_eq!(public.asked.load(Ordering::SeqCst), 1);
    assert_eq!(
        unknown
            .points
            .first()
            .map(|point| point.production.is_none()),
        Some(true)
    );
    assert_eq!(
        unknown
            .points
            .first()
            .map(|point| (&point.severity, point.fails_check)),
        known
            .points
            .first()
            .map(|point| (&point.severity, point.fails_check))
    );
    Ok(())
}

const DROP_TOTAL: &str = "@@ -0,0 +1,1 @@\n+ALTER TABLE orders DROP COLUMN total;";

#[tokio::test]
async fn a_dropped_column_names_who_reads_the_table_what_is_built_from_it_and_its_copy_on_staging(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let api = service(&h, "checkout-api").await?;
    let (store, staging_store) = (Uuid::new_v4(), Uuid::new_v4());
    let (orders, daily, copy) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (connection, dashboard) = (Uuid::new_v4(), Uuid::new_v4());
    let seen = (Utc::now() - Duration::hours(3)).to_rfc3339();
    h.run(&[
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "environment")
               VALUES ('{store}', 1, '{{project}}', 'orders-db', 'db:orders', 'PostgreSQL', 'Production'),
                      ('{staging_store}', 1, '{{project}}', 'orders-db-staging', 'db:orders-staging', 'PostgreSQL', 'Staging')"#
        ),
        &format!(
            r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey",
                   "schemaName", "name", "rowCount", "columns", "isDropped")
               VALUES ('{orders}', 1, '{{project}}', '{store}', 'orders-db', 'public.orders', 'public', 'orders', 100,
                   '[{{"name": "total", "dataType": "numeric", "position": 1}}]', false),
                      ('{daily}', 1, '{{project}}', '{store}', 'orders-db', 'public.orders_daily', 'public', 'orders_daily', 10,
                   '[]', false),
                      ('{copy}', 1, '{{project}}', '{staging_store}', 'orders-db-staging', 'public.orders', 'public', 'orders', 90,
                   '[{{"name": "total", "dataType": "numeric", "position": 1}}, {{"name": "note", "dataType": "text", "position": 2}}]', false)"#
        ),
        &format!(
            r#"INSERT INTO "DataAssetUsage" ("version", "projectId", "dataAssetId", "dataStoreId", "serviceId",
                   "serviceName", "accessKind", "usageKey", "callCount", "firstSeenAt", "lastSeenAt")
               VALUES (1, '{{project}}', '{orders}', '{store}', '{api}', 'checkout-api', 'Read', 'u1', 10, '{seen}', '{seen}')"#
        ),
        &format!(
            r#"INSERT INTO "DataAssetLineage" ("version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId",
                   "edgeKey", "firstSeenAt", "lastSeenAt")
               VALUES (1, '{{project}}', '{orders}', '{daily}', 'e1', '{seen}', '{seen}')"#
        ),
        &format!(
            r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool")
               VALUES ('{connection}', 1, '{{project}}', 'Metabase', 'Metabase')"#
        ),
        &format!(
            r#"INSERT INTO "DataDashboard" ("_id", "version", "projectId", "dataBiConnectionId", "tool", "externalId", "name")
               VALUES ('{dashboard}', 1, '{{project}}', '{connection}', 'Metabase', '7', 'Revenue')"#
        ),
        &format!(
            r#"INSERT INTO "DataDashboardDataAsset" ("dataDashboardId", "dataAssetId") VALUES ('{dashboard}', '{daily}')"#
        ),
    ])
    .await?;
    let reads = DataImpactReads::new(
        h.pool.clone(),
        None,
        StagingTableComparison::new(h.pool.clone(), Arc::new(AnyHost), "secret", None),
    );
    let impacts = reads
        .find(
            h.project,
            &[changed("db/migrations/20261124_drop_total.sql", DROP_TOTAL)],
            &[api],
            Utc::now(),
        )
        .await?;
    assert_eq!(impacts.len(), 1, "{impacts:?}");
    let impact = &impacts[0];
    assert_eq!(
        (
            impact.table.as_str(),
            impact.change,
            impact.column.as_deref()
        ),
        (
            "public.orders",
            ProductionReviewDataChange::DropColumn,
            Some("total")
        )
    );
    assert_eq!(
        impact
            .services
            .iter()
            .map(|service| (service.name.as_str(), service.reads, service.writes))
            .collect::<Vec<_>>(),
        vec![("checkout-api", true, false)]
    );
    assert_eq!(
        impact
            .downstream_tables
            .iter()
            .map(|table| table.table.as_str())
            .collect::<Vec<_>>(),
        vec!["public.orders_daily"]
    );
    // A dashboard built on a table built from it.
    assert_eq!(
        impact.dashboards.as_ref().map(|dashboards| dashboards
            .iter()
            .map(|dashboard| dashboard.name.clone())
            .collect::<Vec<_>>()),
        Some(vec!["Revenue".to_string()])
    );
    // Its copy on staging: no connection to run its checks with, its catalog compared.
    let staging = impact.staging.clone().unwrap_or_default();
    assert_eq!(staging.store_name, "orders-db-staging");
    assert_eq!(
        (staging.production_rows, staging.staging_rows),
        (Some(100.0), Some(90.0))
    );
    assert_eq!(
        staging.column_differences,
        vec!["note is only on staging".to_string()]
    );
    assert!(!staging.are_checks_run);
    assert!(staging.checks.is_empty());
    Ok(())
}

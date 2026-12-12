//! Static zero-monomorphization schema descriptors generated from all OneUptime
//! Postgres (`DatabaseModels`) and ClickHouse (`AnalyticsModels`) definitions.

use serde::Serialize;

/// Static metadata descriptor for a PostgreSQL column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgColumnDescriptor {
    /// Database column name.
    pub name: &'static str,
    /// PostgreSQL SQL type (e.g. `uuid`, `varchar`, `timestamptz`, `jsonb`).
    pub sql_type: &'static str,
    /// OneUptime logical `TableColumnType`, if decorated with `@TableColumn`.
    pub column_type: Option<&'static str>,
    /// Whether the column allows NULL values.
    pub nullable: bool,
    /// Whether the column is part of the primary key.
    pub primary: bool,
    /// Whether the column is unique.
    pub unique: bool,
    /// Declared varchar/character length, if any.
    pub length: Option<&'static str>,
    /// Whether `@TableColumn({ required: true })`.
    pub required: bool,
    /// Whether `@TableColumn({ computed: true })`.
    pub computed: bool,
    /// Whether column values are encrypted at rest via `ou-crypto`.
    pub encrypted: bool,
    /// Whether column values are hashed via `PasswordHash`/`HashedString`.
    pub hashed: bool,
    /// Whether column is flagged as a secret.
    pub secret: bool,
    /// Whether column is shown once on creation.
    pub shown_once: bool,
    /// Whether a reader of a relation to the model may read the column through the relation,
    /// whoever its own lists name (`@TableColumn({ canReadOnRelationQuery: true })`).
    pub can_read_on_relation_query: bool,
    /// Who reads the column through a relation, as `@TableColumn({ relationReaders })` declares
    /// it (`"column-readers"`: only those its own read list names), or `None` for the default,
    /// every reader of the relation.
    pub relation_readers: Option<&'static str>,
    /// Optional `ServerOwned` policy (`"always"`, `"after-create"`, `"shared"`).
    pub server_owned: Option<&'static str>,
    /// Backing FK column name when this is a relation column.
    pub many_to_one_relation_column: Option<&'static str>,
    create_perms_id: u32,
    read_perms_id: u32,
    update_perms_id: u32,
}

impl PgColumnDescriptor {
    /// Permissions allowed to set this column on create.
    pub fn create_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.create_perms_id as usize]
    }

    /// Permissions allowed to read this column.
    pub fn read_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.read_perms_id as usize]
    }

    /// Permissions allowed to update this column.
    pub fn update_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.update_perms_id as usize]
    }
}

/// Static metadata descriptor for a PostgreSQL TypeORM relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgRelationDescriptor {
    /// Model property name.
    pub property_name: &'static str,
    /// Relation kind (`"many-to-one"` or `"many-to-many"`).
    pub relation_type: &'static str,
    /// Target PostgreSQL table name.
    pub target_table: &'static str,
    /// Join column name for `ManyToOne`, if declared.
    pub join_column: Option<&'static str>,
    /// Join table name for `ManyToMany`, if declared.
    pub join_table: Option<&'static str>,
    /// Whether the relation is nullable.
    pub nullable: bool,
    /// Foreign-key `ON DELETE` action, if declared.
    pub on_delete: Option<&'static str>,
}

/// Static metadata descriptor for a PostgreSQL index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgIndexDescriptor {
    /// Explicit index name, if any.
    pub name: Option<&'static str>,
    columns_id: u32,
    /// Whether the index enforces uniqueness.
    pub unique: bool,
    /// Optional partial-index `WHERE` predicate.
    pub where_clause: Option<&'static str>,
    /// Whether TypeORM manages this index (`false` for `UNSYNCHRONIZED_INDEX`).
    pub synchronize: bool,
}

impl PgIndexDescriptor {
    /// Indexed column names in declaration order.
    pub fn columns(&self) -> &'static [&'static str] {
        STRING_LISTS[self.columns_id as usize]
    }
}

/// Static metadata descriptor for a PostgreSQL table/model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgTableDescriptor {
    /// TypeScript model class name.
    pub class_name: &'static str,
    /// PostgreSQL table name (`@Entity({ name })`).
    pub table_name: &'static str,
    /// Human-readable singular display name.
    pub singular_name: &'static str,
    /// Human-readable plural display name.
    pub plural_name: &'static str,
    /// CRUD API path (`@CrudApiEndpoint`), if exposed.
    pub crud_api_path: Option<&'static str>,
    /// Tenant isolation column (`@TenantColumn`, e.g. `"projectId"` or `"_id"`).
    pub tenant_column: Option<&'static str>,
    /// Label-based ACL column (`@AccessControlColumn`, typically `"labels"`).
    pub access_control_column: Option<&'static str>,
    /// Whether cross-tenant queries are permitted (`@MultiTenentQueryAllowed`).
    pub is_multi_tenant_query_allowed: bool,
    /// Whether user queries without tenant header are permitted.
    pub allow_user_query_without_tenant: bool,
    /// Whether access stays open when subscription is unpaid.
    pub allow_access_if_subscription_is_unpaid: bool,
    /// Whether rows use UUIDv7 time-ordered IDs (`@TimeOrderedIds`).
    pub has_time_ordered_ids: bool,
    /// Whether this model is an operational resource (`@OperationalResource`).
    pub is_operational_resource: bool,
    /// Whether table requires Enterprise Edition (`@TableEditionAccessControl`).
    pub requires_enterprise: bool,
    /// Whether included in generated API docs (`@EnableDocumentation`).
    pub enable_documentation: bool,
    /// Whether exposed through MCP (`@EnableMCP`).
    pub enable_mcp: bool,
    /// Whether audit logging is explicitly configured (`@EnableAuditLog`).
    pub enable_audit_log: bool,
    /// Workflow trigger enabled on create.
    pub workflow_create: bool,
    /// Workflow trigger enabled on read.
    pub workflow_read: bool,
    /// Workflow trigger enabled on update.
    pub workflow_update: bool,
    /// Workflow trigger enabled on delete.
    pub workflow_delete: bool,
    /// Source column for automatic slug generation (`@SlugifyColumn`).
    pub slugify_column: Option<&'static str>,
    /// Destination column for automatic slug generation.
    pub save_slug_to_column: Option<&'static str>,
    /// The column a record is known by (`@TableMetadata`'s `displayNameColumn`), when the
    /// model names one.
    pub display_name_column: Option<&'static str>,
    create_perms_id: u32,
    read_perms_id: u32,
    update_perms_id: u32,
    delete_perms_id: u32,
    columns_start: usize,
    columns_len: usize,
    relations_start: usize,
    relations_len: usize,
    indexes_start: usize,
    indexes_len: usize,
}

impl PgTableDescriptor {
    /// All columns belonging to this PostgreSQL table (sorted by column name).
    pub fn columns(&self) -> &'static [PgColumnDescriptor] {
        &PG_COLUMNS[self.columns_start..self.columns_start + self.columns_len]
    }

    /// Looks up a column on this table by exact name in O(log N) time.
    pub fn find_column(&self, name: &str) -> Option<&'static PgColumnDescriptor> {
        let cols = self.columns();
        cols.binary_search_by_key(&name, |c| c.name)
            .ok()
            .map(|idx| &cols[idx])
    }

    /// All relations declared on this table.
    pub fn relations(&self) -> &'static [PgRelationDescriptor] {
        &PG_RELATIONS[self.relations_start..self.relations_start + self.relations_len]
    }

    /// All indexes declared on this table.
    pub fn indexes(&self) -> &'static [PgIndexDescriptor] {
        &PG_INDEXES[self.indexes_start..self.indexes_start + self.indexes_len]
    }

    /// Table-level create permissions.
    pub fn create_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.create_perms_id as usize]
    }

    /// Table-level read permissions.
    pub fn read_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.read_perms_id as usize]
    }

    /// Table-level update permissions.
    pub fn update_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.update_perms_id as usize]
    }

    /// Table-level delete permissions.
    pub fn delete_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.delete_perms_id as usize]
    }
}

/// Static metadata descriptor for a ClickHouse analytics column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChColumnDescriptor {
    /// Column name.
    pub key: &'static str,
    /// OneUptime logical `AnalyticsTableColumnType`.
    pub column_type: &'static str,
    /// ClickHouse SQL DDL type (including `Nullable`/`LowCardinality`/`AggregateFunction`).
    pub clickhouse_type: &'static str,
    /// Whether column is non-null.
    pub required: bool,
    /// Whether column is the tenant/project identifier.
    pub is_tenant_id: bool,
    /// Whether column uses `LowCardinality(...)`.
    pub is_low_cardinality: bool,
    /// Optional compression codec expression.
    pub codec: Option<&'static str>,
    /// Optional ClickHouse `DEFAULT` expression.
    pub default_expression: Option<&'static str>,
}

/// Static metadata descriptor for a ClickHouse analytics table/model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChTableDescriptor {
    /// TypeScript model class name.
    pub class_name: &'static str,
    /// ClickHouse logical table name (physical storage is `<table_name>Local`).
    pub table_name: &'static str,
    /// Singular display name.
    pub singular_name: &'static str,
    /// Plural display name.
    pub plural_name: &'static str,
    /// ClickHouse table engine (`MergeTree`, `ReplacingMergeTree`, `AggregatingMergeTree`).
    pub table_engine: &'static str,
    /// CRUD API path, if exposed.
    pub crud_api_path: Option<&'static str>,
    /// ClickHouse `PARTITION BY` expression.
    pub partition_key: &'static str,
    primary_keys_id: u32,
    sort_keys_id: u32,
    /// ClickHouse `Distributed` sharding key expression.
    pub sharding_key: Option<&'static str>,
    /// Default sort column (usually `"time"` or `"createdAt"`).
    pub default_sort_column: &'static str,
    /// Optional TTL expression.
    pub ttl_expression: Option<&'static str>,
    /// Whether included in API documentation.
    pub enable_documentation: bool,
    /// Whether exposed through MCP.
    pub enable_mcp: bool,
    /// Whether marked `@OperationalResource`.
    pub is_operational_resource: bool,
    /// Whether exported in `AnalyticsModels/Index.ts` (`false` for internal-only tables).
    pub is_exported: bool,
    columns_start: usize,
    columns_len: usize,
    projections_id: u32,
    materialized_views_id: u32,
    create_perms_id: u32,
    read_perms_id: u32,
    update_perms_id: u32,
    delete_perms_id: u32,
}

impl ChTableDescriptor {
    /// All columns belonging to this ClickHouse table.
    pub fn columns(&self) -> &'static [ChColumnDescriptor] {
        &CH_COLUMNS[self.columns_start..self.columns_start + self.columns_len]
    }

    /// Finds a column by exact key.
    pub fn find_column(&self, key: &str) -> Option<&'static ChColumnDescriptor> {
        self.columns().iter().find(|c| c.key == key)
    }

    /// ClickHouse `PRIMARY KEY` column list.
    pub fn primary_keys(&self) -> &'static [&'static str] {
        STRING_LISTS[self.primary_keys_id as usize]
    }

    /// ClickHouse `ORDER BY` sort key list.
    pub fn sort_keys(&self) -> &'static [&'static str] {
        STRING_LISTS[self.sort_keys_id as usize]
    }

    /// Projection names defined on this table.
    pub fn projections(&self) -> &'static [&'static str] {
        STRING_LISTS[self.projections_id as usize]
    }

    /// Materialized view names defined on this table.
    pub fn materialized_views(&self) -> &'static [&'static str] {
        STRING_LISTS[self.materialized_views_id as usize]
    }

    /// Table-level create permissions: the model's `accessControl.create`, empty for a model that
    /// gives no `accessControl` (AnalyticsBaseModel reads a missing list as nobody's).
    pub fn create_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.create_perms_id as usize]
    }

    /// Table-level read permissions (`accessControl.read`; empty when the model gives none).
    pub fn read_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.read_perms_id as usize]
    }

    /// Table-level update permissions (`accessControl.update`; empty when the model gives none).
    pub fn update_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.update_perms_id as usize]
    }

    /// Table-level delete permissions (`accessControl.delete`; empty when the model gives none).
    pub fn delete_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.delete_perms_id as usize]
    }
}

/// Summary statistics of the compiled Schema-IR registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaSummary {
    /// Schema-IR format version.
    pub schema_version: u32,
    /// Deterministic SHA-256 hash of the extracted model set.
    pub sha256: &'static str,
    /// Total PostgreSQL models.
    pub postgres_table_count: usize,
    /// Total PostgreSQL columns across all tables.
    pub postgres_column_count: usize,
    /// Total PostgreSQL relations across all tables.
    pub postgres_relation_count: usize,
    /// Total PostgreSQL indexes across all tables.
    pub postgres_index_count: usize,
    /// Total ClickHouse models (exported + internal).
    pub clickhouse_table_count: usize,
    /// Exported ClickHouse models in `AnalyticsModels/Index.ts`.
    pub clickhouse_exported_count: usize,
}

include!(concat!(env!("OUT_DIR"), "/generated_schema.rs"));

/// Returns all compiled PostgreSQL table descriptors (sorted by `table_name`).
pub fn pg_tables() -> &'static [PgTableDescriptor] {
    PG_TABLES
}

/// Looks up a PostgreSQL table descriptor by exact `table_name` in O(log N) time.
pub fn find_pg_table(table_name: &str) -> Option<&'static PgTableDescriptor> {
    PG_TABLES
        .binary_search_by_key(&table_name, |t| t.table_name)
        .ok()
        .map(|idx| &PG_TABLES[idx])
}

/// Looks up a PostgreSQL table descriptor by `@CrudApiEndpoint` path in O(log N) time.
pub fn find_pg_table_by_crud_path(crud_path: &str) -> Option<&'static PgTableDescriptor> {
    PG_CRUD_INDEX
        .binary_search_by_key(&crud_path, |&(p, _)| p)
        .ok()
        .map(|idx| &PG_TABLES[PG_CRUD_INDEX[idx].1])
}

/// Returns all compiled ClickHouse table descriptors (sorted by `table_name`).
pub fn ch_tables() -> &'static [ChTableDescriptor] {
    CH_TABLES
}

/// Looks up a ClickHouse table descriptor by exact `table_name` in O(log N) time.
pub fn find_ch_table(table_name: &str) -> Option<&'static ChTableDescriptor> {
    CH_TABLES
        .binary_search_by_key(&table_name, |t| t.table_name)
        .ok()
        .map(|idx| &CH_TABLES[idx])
}

/// Looks up a ClickHouse table descriptor by CRUD API path in O(log N) time.
pub fn find_ch_table_by_crud_path(crud_path: &str) -> Option<&'static ChTableDescriptor> {
    CH_CRUD_INDEX
        .binary_search_by_key(&crud_path, |&(p, _)| p)
        .ok()
        .map(|idx| &CH_TABLES[CH_CRUD_INDEX[idx].1])
}

/// Returns summary counts and fingerprint of the compiled schema metadata.
pub fn schema_summary() -> SchemaSummary {
    SchemaSummary {
        schema_version: SCHEMA_IR_VERSION,
        sha256: SCHEMA_IR_SHA256,
        postgres_table_count: PG_TABLES.len(),
        postgres_column_count: PG_COLUMNS.len(),
        postgres_relation_count: PG_RELATIONS.len(),
        postgres_index_count: PG_INDEXES.len(),
        clickhouse_table_count: CH_TABLES.len(),
        clickhouse_exported_count: CH_TABLES.iter().filter(|t| t.is_exported).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_every_postgres_and_clickhouse_model() {
        let summary = schema_summary();
        assert_eq!(summary.schema_version, 1);
        assert_eq!(summary.sha256.len(), 64);
        assert!(summary.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(summary.postgres_table_count >= 705);
        assert!(summary.postgres_column_count > 10_000);
        assert!(summary.postgres_relation_count > 2_000);
        assert!(summary.postgres_index_count > 2_000);
        assert!(summary.clickhouse_table_count >= 35);
        assert!(summary.clickhouse_exported_count >= 30);
        assert!(summary.clickhouse_exported_count < summary.clickhouse_table_count);

        assert_eq!(pg_tables().len(), summary.postgres_table_count);
        assert_eq!(ch_tables().len(), summary.clickhouse_table_count);
    }

    #[test]
    fn postgres_tables_are_found_by_name_and_crud_path() -> Result<(), Box<dyn std::error::Error>> {
        let project = find_pg_table("Project").ok_or("missing Project")?;
        assert_eq!(project.crud_api_path, Some("/project"));
        assert_eq!(project.tenant_column, Some("_id"));
        assert!(project.allow_access_if_subscription_is_unpaid);
        assert!(project.is_multi_tenant_query_allowed);
        assert_eq!(find_pg_table_by_crud_path("/project"), Some(project));
        assert!(find_pg_table("NoSuchTable").is_none());
        assert!(find_pg_table_by_crud_path("/no-such-path").is_none());

        let monitor = find_pg_table("Monitor").ok_or("missing Monitor")?;
        assert_eq!(monitor.crud_api_path, Some("/monitor"));
        assert!(monitor.slugify_column.is_some());
        Ok(())
    }

    #[test]
    fn postgres_table_carries_permissions_relations_indexes_and_columns(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("missing Incident")?;
        assert_eq!(incident.crud_api_path, Some("/incident"));
        assert_eq!(incident.tenant_column, Some("projectId"));
        assert_eq!(incident.access_control_column, Some("labels"));
        assert!(incident.is_operational_resource);
        assert!(incident.enable_mcp);
        assert!(incident.enable_audit_log);
        assert!(!incident.create_permissions().is_empty());
        assert!(!incident.read_permissions().is_empty());
        assert!(!incident.update_permissions().is_empty());
        assert!(!incident.delete_permissions().is_empty());
        assert!(!incident.relations().is_empty());
        assert!(!incident.indexes().is_empty());
        assert!(!incident.indexes()[0].columns().is_empty());

        let title_col = incident
            .find_column("title")
            .ok_or("missing Incident.title")?;
        assert!(!title_col.create_permissions().is_empty());
        assert!(!title_col.read_permissions().is_empty());
        assert!(!title_col.update_permissions().is_empty());
        assert!(incident.find_column("nonexistentColumn").is_none());
        Ok(())
    }

    #[test]
    fn clickhouse_tables_are_found_by_name_and_crud_path() -> Result<(), Box<dyn std::error::Error>>
    {
        let logs = find_ch_table("LogItemV3").ok_or("missing LogItemV3")?;
        assert_eq!(logs.table_engine, "MergeTree");
        assert_eq!(logs.crud_api_path, Some("/logs"));
        assert!(logs.is_exported);
        assert!(logs.is_operational_resource);
        assert!(logs.enable_mcp);
        assert!(!logs.primary_keys().is_empty());
        assert!(!logs.sort_keys().is_empty());
        assert!(!logs.projections().is_empty());
        assert!(logs.materialized_views().is_empty());
        assert_eq!(find_ch_table_by_crud_path("/logs"), Some(logs));
        assert!(find_ch_table("MissingChTable").is_none());
        assert!(find_ch_table_by_crud_path("/missing-ch").is_none());

        let body_col = logs.find_column("body").ok_or("missing LogItemV3.body")?;
        assert_eq!(body_col.clickhouse_type, "Nullable(String)");
        assert!(logs.find_column("nonexistent").is_none());

        let metrics = find_ch_table("MetricItemV3").ok_or("missing MetricItemV3")?;
        assert_eq!(metrics.crud_api_path, Some("/metrics"));
        assert!(metrics.find_column("value").is_some());

        let baseline = find_ch_table("LogCountBaseline").ok_or("missing LogCountBaseline")?;
        assert_eq!(baseline.materialized_views(), ["LogCountBaseline_mv"]);
        Ok(())
    }

    #[test]
    fn clickhouse_tables_carry_their_table_access() -> Result<(), Box<dyn std::error::Error>> {
        // As the model gives it, and nobody's where it gives none.
        let logs = find_ch_table("LogItemV3").ok_or("missing LogItemV3")?;
        assert!(!logs.create_permissions().is_empty());
        assert!(!logs.read_permissions().is_empty());
        assert!(!logs.update_permissions().is_empty());
        assert!(!logs.delete_permissions().is_empty());
        let audit_log = find_ch_table("AuditLogV2").ok_or("missing AuditLogV2")?;
        assert!(audit_log.create_permissions().is_empty());
        assert!(audit_log.read_permissions().contains(&"ReadAuditLog"));
        assert!(audit_log.update_permissions().is_empty());
        assert!(audit_log.delete_permissions().is_empty());
        for table_name in ["LogCountBaseline", "SecurityUserVaultV1"] {
            let table = find_ch_table(table_name).ok_or(table_name)?;
            assert!(table.create_permissions().is_empty(), "{table_name}");
            assert!(table.read_permissions().is_empty(), "{table_name}");
            assert!(table.update_permissions().is_empty(), "{table_name}");
            assert!(table.delete_permissions().is_empty(), "{table_name}");
        }
        Ok(())
    }

    #[test]
    fn columns_say_whether_a_relation_read_may_return_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let column = |table_name: &str, column_name: &str| {
            find_pg_table(table_name)
                .and_then(|table| table.find_column(column_name))
                .ok_or(format!("missing {table_name}.{column_name}"))
        };
        // Every record's id, and a probe's being global, which its own lists let nobody read.
        let id = column("Incident", "_id")?;
        assert!(id.can_read_on_relation_query);
        let is_global = column("Probe", "isGlobalProbe")?;
        assert!(is_global.can_read_on_relation_query);
        assert!(is_global.read_permissions().is_empty());
        assert_eq!(is_global.relation_readers, None);
        // A probe's trap report, which every relation holds to the probe's own readers.
        let traps = column("Probe", "snmpTrapReceiver")?;
        assert!(traps.can_read_on_relation_query);
        assert_eq!(traps.relation_readers, Some("column-readers"));
        assert!(!traps.read_permissions().is_empty());
        // A reset token is read through no relation.
        assert!(!column("User", "resetPasswordToken")?.can_read_on_relation_query);
        assert!(!column("Incident", "rootCause")?.can_read_on_relation_query);
        Ok(())
    }

    // Regression test: every Postgres and ClickHouse table and column must be
    // reachable via binary-search lookup regardless of mixed-case names (e.g. AIAgent).
    #[test]
    fn every_table_and_column_is_found_by_its_own_name() {
        for table in pg_tables() {
            assert_eq!(find_pg_table(table.table_name), Some(table));
            for col in table.columns() {
                assert_eq!(table.find_column(col.name), Some(col));
            }
        }
        for table in ch_tables() {
            assert_eq!(find_ch_table(table.table_name), Some(table));
            for col in table.columns() {
                assert_eq!(table.find_column(col.key), Some(col));
            }
        }
    }
}

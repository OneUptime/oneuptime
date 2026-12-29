//! Canonical editable Schema IR document model, deterministic JSON/gzip serialization,
//! SHA-256 fingerprinting, and directory unpack/pack helpers (`#13762`, `#21826`).
//!
//! `rust/schema-ir/` (`manifest.json`, `permission-titles.json`, `postgres/<ClassName>.json`,
//! and `clickhouse/<ClassName>.json`) is the single source of truth for all PostgreSQL
//! (`DatabaseModels`) and ClickHouse (`AnalyticsModels`) schemas. Models are kept as readable,
//! line-oriented JSON files so pull requests show schema changes directly in text diffs and can
//! merge without binary conflicts.

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Default relative path of the canonical per-model Schema IR directory from the repository root.
pub const DEFAULT_SCHEMA_IR_REL_PATH: &str = "rust/schema-ir";

/// Default relative directory for unpacked per-model Schema IR JSON files.
pub const DEFAULT_UNPACKED_SCHEMA_IR_REL_DIR: &str = "rust/schema-ir";

/// Current canonical Schema IR format version.
pub const CANONICAL_SCHEMA_VERSION: u32 = 1;

/// Errors reading, writing, unpacking, or packing the canonical Schema IR document.
#[derive(Debug, Error)]
pub enum SchemaIrError {
    /// An I/O operation failed on `path`.
    #[error("could not {action} {path}: {source}")]
    Io {
        /// What operation was attempted (`read`, `write`, `create directory`, ...).
        action: &'static str,
        /// The path affected.
        path: String,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// JSON parsing or serialization failed.
    #[error("JSON error for {path}: {source}")]
    Json {
        /// File or logical target.
        path: String,
        /// Underlying serde_json error.
        #[source]
        source: serde_json::Error,
    },
    /// A symbolic link was encountered where only regular files or directories are allowed.
    #[error("refusing to follow symbolic link at {0}")]
    SymlinkRefused(String),
    /// An unpacked directory is missing a required subdirectory or has invalid layout.
    #[error("invalid unpacked Schema IR layout in {path}: {reason}")]
    InvalidLayout {
        /// Directory inspected.
        path: String,
        /// Human-readable description of what is wrong.
        reason: String,
    },
    /// Schema validation failed with one or more issues.
    #[error("schema validation failed with {count} issue(s):\n{details}")]
    ValidationFailed {
        /// Total number of issues reported.
        count: usize,
        /// Formatted bullet list of issues.
        details: String,
    },
}

fn io_err<'a>(
    action: &'static str,
    path: &'a Path,
) -> impl FnOnce(std::io::Error) -> SchemaIrError + 'a {
    move |source| SchemaIrError::Io {
        action,
        path: path.display().to_string(),
        source,
    }
}

fn json_err(path: &Path) -> impl FnOnce(serde_json::Error) -> SchemaIrError + '_ {
    move |source| SchemaIrError::Json {
        path: path.display().to_string(),
        source,
    }
}

fn refuse_symlink(path: &Path) -> Result<(), SchemaIrError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(SchemaIrError::SymlinkRefused(path.display().to_string()));
        }
    }
    Ok(())
}

/// Table-level CRUD permission lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrTableAccessControl {
    /// Permissions allowed to create records.
    pub create: Vec<String>,
    /// Permissions allowed to read records.
    pub read: Vec<String>,
    /// Permissions allowed to update records.
    pub update: Vec<String>,
    /// Permissions allowed to delete records.
    #[serde(default)]
    pub delete: Vec<String>,
}

/// Column-level CRUD permission lists (no `delete` list).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrColumnAccessControl {
    /// Permissions allowed to set this column on create.
    pub create: Vec<String>,
    /// Permissions allowed to read this column.
    pub read: Vec<String>,
    /// Permissions allowed to update this column.
    pub update: Vec<String>,
}

/// Table-level billing plan gating.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrTableBillingAccessControl {
    /// Minimum plan for create.
    pub create: Option<String>,
    /// Minimum plan for read.
    pub read: Option<String>,
    /// Minimum plan for update.
    pub update: Option<String>,
    /// Minimum plan for delete.
    pub delete: Option<String>,
    /// Whether existing rows stay readable below the read plan.
    #[serde(default)]
    pub readable_below_plan: bool,
    /// Whether delete stays gated below the delete plan.
    #[serde(default)]
    pub delete_stays_gated: bool,
}

/// Column-level billing plan gating.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrColumnBillingAccessControl {
    /// Minimum plan for create.
    pub create: Option<String>,
    /// Minimum plan for read.
    pub read: Option<String>,
    /// Minimum plan for update.
    pub update: Option<String>,
}

/// Workflow trigger flags on a PostgreSQL model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrWorkflowFlags {
    /// Workflow trigger enabled on create.
    pub create: bool,
    /// Workflow trigger enabled on read.
    pub read: bool,
    /// Workflow trigger enabled on update.
    pub update: bool,
    /// Workflow trigger enabled on delete.
    pub delete: bool,
}

/// A JSON object preserving its key insertion order during round-trip serialization.
///
/// Used for `uniqueBy` entries whose key order participates in the canonical SHA-256 digest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrderedJsonObject(pub Vec<(String, serde_json::Value)>);

impl Serialize for OrderedJsonObject {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for OrderedJsonObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OrderedVisitor;
        impl<'de> Visitor<'de> for OrderedVisitor {
            type Value = OrderedJsonObject;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((k, v)) = map.next_entry()? {
                    entries.push((k, v));
                }
                Ok(OrderedJsonObject(entries))
            }
        }
        deserializer.deserialize_map(OrderedVisitor)
    }
}

/// An entry in `uniqueBy`, either an order-preserving JSON object or a column name string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SchemaIrUniqueByEntry {
    /// Key-ordered map (e.g. `{"name": "projectId"}`).
    Object(OrderedJsonObject),
    /// Plain column name string.
    String(String),
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Drag-ordered list metadata for a `@ListOrderColumn` table (`x-oneuptime-list-order`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrListOrder {
    /// The number column (`order`, `sortOrder`, or `priority`).
    pub column: String,
    /// Whether the top of the list is its highest number.
    pub descending: bool,
    /// Singular record name as prose (e.g. `"incident severity"`).
    pub singular: String,
    /// Plural record name as prose (e.g. `"incident severities"`).
    pub plural: String,
    /// Parent record holding the list (e.g. `"project"`, `"status page"`).
    pub parent: String,
    /// Optional sibling scope column name as prose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_as: Option<String>,
    /// Optional built-in row role above which new unnumbered rows insert.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inserts_above: Option<String>,
    /// Optional built-in row roles kept in order, top first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keeps_in_order: Vec<String>,
}

/// Maximum number of records allowed per parent/scope column (`@TotalItemsBy`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrTotalItemsBy {
    /// Column scoping the count (e.g. `"statusPageId"`).
    pub column: String,
    /// Maximum allowed active rows per value of `column` (e.g. `3`).
    pub max_count: u64,
    /// BadData refusal message returned when creating a row beyond `max_count`.
    pub error_message: String,
}

/// Editable PostgreSQL column definition in the canonical Schema IR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrPgColumn {
    /// Column name.
    pub name: String,
    /// PostgreSQL SQL type (e.g. `uuid`, `varchar`, `timestamptz`, `jsonb`).
    pub sql_type: String,
    /// OneUptime logical `TableColumnType`, if set.
    pub column_type: Option<String>,
    /// Whether NULL values are allowed.
    pub nullable: bool,
    /// Whether this column is part of the primary key.
    pub primary: bool,
    /// Whether values must be unique.
    pub unique: bool,
    /// Declared character length, if any.
    pub length: Option<String>,
    /// Default SQL/JS expression representation, if any.
    pub default_value: Option<String>,
    /// Whether creation requires this column.
    pub required: bool,
    /// Whether the server computes this column.
    pub computed: bool,
    /// Whether column values are encrypted at rest.
    pub encrypted: bool,
    /// Whether column values are stored hashed.
    pub hashed: bool,
    /// Whether this column holds a secret.
    pub secret: bool,
    /// Whether this column is shown once on creation.
    pub shown_once: bool,
    /// Whether a relation query may return this column.
    pub can_read_on_relation_query: bool,
    /// Who reads this column through a relation (`"column-readers"` or `None`).
    pub relation_readers: Option<String>,
    /// Optional `ServerOwned` policy (`"always"`, `"after-create"`, `"shared"`, `"once-true"`).
    pub server_owned: Option<String>,
    /// Backing FK column when this column relates many-to-one.
    pub many_to_one_relation_column: Option<String>,
    /// Columns scoping uniqueness (`@UniqueColumnBy`).
    pub unique_by: Vec<SchemaIrUniqueByEntry>,
    /// Declared column-level permission lists, if any.
    pub access_control: Option<SchemaIrColumnAccessControl>,
    /// Declared column-level billing access control, if any.
    pub billing_access_control: Option<SchemaIrColumnBillingAccessControl>,
    /// Human-readable column description (`@TableColumn({ description })`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The column's title (`@TableColumn({ title })`): what the CLI's `fields`, the docs and
    /// the dashboard call it. `None` where the model gives none; readers then use its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Whether the API reference leaves the column out, and no create or update sets it
    /// through the API's documented schema (`@TableColumn({ hideColumnInDocumentation })`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_column_in_documentation: bool,
    /// Whether a create that leaves it out gets a value: the model marks it a default-value
    /// column (`@TableColumn({ isDefaultValueColumn: true })`) or gives it a default
    /// (`@TableColumn({ defaultValue })`), so a create need not give it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub default_on_create: bool,
    /// The default the API's documentation tells, as JSON (`@TableColumn({ defaultValue })`):
    /// what every create that leaves the column out gets. `None` where there is none, or where
    /// the value depends on other records, as a rule's place in its list does: the Terraform
    /// and Crossplane providers send this value for every record that does not say another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documented_default: Option<String>,
    /// Whether OneUptime rewrites this column as the record runs (`@TableColumn({ volatile: true })`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub volatile: bool,
    /// Enumerated allowed string values (`@TableColumn({ allowedValues })`), if any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_values: Vec<String>,
    /// Companion column required when changing this column (`@TableColumn({ changesOnlyWith })`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes_only_with: Option<String>,
    /// A value of a text column for the API's documentation (`@TableColumn({ example })`), where
    /// the column has one of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<String>,
}

/// Editable PostgreSQL relation definition in the canonical Schema IR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrPgRelation {
    /// Model property name.
    pub property_name: String,
    /// Relation kind (`"many-to-one"` or `"many-to-many"`).
    pub relation_type: String,
    /// Target PostgreSQL table name.
    pub target_table: String,
    /// Backing join column for `many-to-one`, if declared.
    pub join_column: Option<String>,
    /// Join table name for `many-to-many`, if declared.
    pub join_table: Option<String>,
    /// Whether the relation may be NULL.
    pub nullable: bool,
    /// Foreign key `ON DELETE` behavior, if declared.
    pub on_delete: Option<String>,
    /// Human-readable relation description (`@TableColumn({ description })`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The relation's title (`@TableColumn({ title })`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Whether a create must give the relation (`@TableColumn({ required: true })`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    /// The column holding the related record's ID that the relation's `@TableColumn` names
    /// (`manyToOneRelationColumn`), if it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub many_to_one_relation_column: Option<String>,
    /// Optional `ServerOwned` policy on a `many-to-many` relation (e.g. `"shared"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_owned: Option<String>,
    /// Whether a `many-to-many` relation is read-only (no create or update permissions).
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    /// Declared relation-level permission lists (`@ColumnAccessControl`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_control: Option<SchemaIrColumnAccessControl>,
}

/// Editable PostgreSQL index definition in the canonical Schema IR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrPgIndex {
    /// Explicit index name, if declared.
    pub name: Option<String>,
    /// Indexed column names in declaration order.
    pub columns: Vec<String>,
    /// Whether this is a unique index.
    pub unique: bool,
    /// Partial-index `WHERE` predicate, if any.
    pub where_clause: Option<String>,
    /// Whether schema synchronization manages this index.
    pub synchronize: bool,
}

/// Editable PostgreSQL model definition in the canonical Schema IR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrPgModel {
    /// TypeScript class name.
    pub class_name: String,
    /// Historical/logical source path relative to repository root.
    pub source_file: String,
    /// PostgreSQL table name.
    pub table_name: String,
    /// Singular display name.
    pub singular_name: String,
    /// Plural display name.
    pub plural_name: String,
    /// CRUD API path under `/api`, if exposed.
    pub crud_api_path: Option<String>,
    /// Tenant isolation column (`projectId` or `_id`).
    pub tenant_column: Option<String>,
    /// Access control column (`labels`).
    pub access_control_column: Option<String>,
    /// Whether cross-tenant queries are allowed.
    pub is_multi_tenant_query_allowed: bool,
    /// Whether user queries without tenant header are allowed.
    pub allow_user_query_without_tenant: bool,
    /// Whether access remains open when subscription is unpaid.
    pub allow_access_if_subscription_is_unpaid: bool,
    /// Whether new rows use time-ordered UUIDv7 IDs.
    pub has_time_ordered_ids: bool,
    /// Whether this model is an operational resource.
    pub is_operational_resource: bool,
    /// Whether this model requires Enterprise Edition.
    pub requires_enterprise: bool,
    /// Whether included in generated API docs.
    pub enable_documentation: bool,
    /// Whether included in master-admin API docs.
    pub is_master_admin_api_docs: bool,
    /// Whether exposed via MCP.
    pub enable_mcp: bool,
    /// Whether audit logging is enabled.
    pub enable_audit_log: bool,
    /// Workflow trigger flags.
    pub enable_workflow: SchemaIrWorkflowFlags,
    /// Source column for automatic slug generation.
    pub slugify_column: Option<String>,
    /// Destination column for automatic slug generation.
    pub save_slug_to_column: Option<String>,
    /// Display name column, if explicitly declared.
    pub display_name_column: Option<String>,
    /// Parent relation column for inherited read access.
    pub can_access_if_can_read_on: Option<String>,
    /// Column matching current user ID for access.
    pub current_user_can_access_column_by: Option<String>,
    /// Composite uniqueness constraints.
    pub unique_columns_together: Vec<Vec<String>>,
    /// Legacy decorator names recorded during initial extraction.
    pub decorators: Vec<String>,
    /// Table-level CRUD access control lists.
    pub table_access_control: SchemaIrTableAccessControl,
    /// Table-level billing plan gating, if any.
    pub table_billing_access_control: Option<SchemaIrTableBillingAccessControl>,
    /// Primary key column names.
    pub primary_keys: Vec<String>,
    /// All table columns.
    pub columns: Vec<SchemaIrPgColumn>,
    /// All table relations.
    pub relations: Vec<SchemaIrPgRelation>,
    /// All table indexes.
    pub indexes: Vec<SchemaIrPgIndex>,
    /// Human-readable table description (`@TableMetadata({ tableDescription })`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_description: Option<String>,
    /// Former singular name before a rename (`@TableMetadata({ formerSingularName })`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub former_singular_name: Option<String>,
    /// Drag-ordered list metadata (`@ListOrderColumn`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_order: Option<SchemaIrListOrder>,
    /// Plural record name formatted for the middle of an English sentence
    /// (`PermissionRefusalUtil.getRecordsInSentence`, e.g. `"monitors"`, `"API keys"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records_in_sentence: Option<String>,
    /// Every column and relation, in the order the model declares them (the base model's
    /// first): the order the CLI's `fields`, its create and update flags and its
    /// `count-by-group` list them in. `columns` and `relations` are sorted by name, so this
    /// keeps the declared order. Empty means none was recorded: name order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_order: Vec<String>,
    /// Maximum number of rows allowed per parent/scope column (`@TotalItemsBy`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_items_by: Option<SchemaIrTotalItemsBy>,
}

/// Editable ClickHouse column definition in the canonical Schema IR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrChColumn {
    /// Column name.
    pub key: String,
    /// Logical `AnalyticsTableColumnType`.
    pub column_type: String,
    /// ClickHouse SQL DDL type.
    pub clickhouse_type: String,
    /// Whether column is non-null / required.
    pub required: bool,
    /// Whether column is the tenant/project identifier.
    pub is_tenant_id: bool,
    /// Whether column uses `LowCardinality(...)`.
    pub is_low_cardinality: bool,
    /// Compression codec expression, if any.
    pub codec: Option<String>,
    /// ClickHouse `DEFAULT` expression, if any.
    pub default_expression: Option<String>,
    /// What a row that leaves the column out gets, as JSON (`defaultValue`), if the model gives a
    /// default: a create need not send the column then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documented_default: Option<String>,
    /// Skip index name, if declared.
    pub skip_index: Option<String>,
    /// Declared ClickHouse column-level permission lists (`accessControl`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_control: Option<SchemaIrColumnAccessControl>,
    /// The column's title (`AnalyticsTableColumn`'s `title`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What the column holds (`AnalyticsTableColumn`'s `description`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Editable ClickHouse model definition in the canonical Schema IR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrChModel {
    /// TypeScript class name.
    pub class_name: String,
    /// Historical/logical source path relative to repository root.
    pub source_file: String,
    /// ClickHouse logical table name.
    pub table_name: String,
    /// Singular display name.
    pub singular_name: String,
    /// Plural display name.
    pub plural_name: String,
    /// ClickHouse table engine (`MergeTree`, `ReplacingMergeTree`, `AggregatingMergeTree`).
    pub table_engine: String,
    /// CRUD API path under `/api`, if exposed.
    pub crud_api_path: Option<String>,
    /// ClickHouse `PARTITION BY` expression.
    pub partition_key: String,
    /// ClickHouse `PRIMARY KEY` columns.
    pub primary_keys: Vec<String>,
    /// ClickHouse `ORDER BY` sort keys.
    pub sort_keys: Vec<String>,
    /// Distributed table sharding key expression, if any.
    pub sharding_key: Option<String>,
    /// Default sort column.
    pub default_sort_column: String,
    /// Optional TTL expression.
    pub ttl_expression: Option<String>,
    /// Optional ClickHouse table `SETTINGS`.
    pub table_settings: Option<String>,
    /// Whether included in API docs.
    pub enable_documentation: bool,
    /// Whether exposed via MCP.
    pub enable_mcp: bool,
    /// Whether marked as an operational resource.
    pub is_operational_resource: bool,
    /// Whether exported in `AnalyticsModels/Index.ts`.
    pub is_exported: bool,
    /// Whether access remains open when subscription is unpaid.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_access_if_subscription_is_unpaid: bool,
    /// Table-level CRUD access control, or `None` for internal-only tables.
    pub table_access_control: Option<SchemaIrTableAccessControl>,
    /// Table-level billing plan gating, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_billing_access_control: Option<SchemaIrTableBillingAccessControl>,
    /// All table columns in declaration order.
    pub columns: Vec<SchemaIrChColumn>,
    /// Projection names defined on this table.
    pub projections: Vec<String>,
    /// Materialized view names defined on this table.
    pub materialized_views: Vec<String>,
}

/// Complete canonical Schema IR document (`rust/schema-ir/`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIrDocument {
    /// Format version (currently `1`).
    pub schema_version: u32,
    /// Deterministic SHA-256 hex digest of `{"postgresModels":...,"clickhouseModels":...}`.
    pub sha256: String,
    /// Number of PostgreSQL models.
    pub postgres_count: usize,
    /// Total number of ClickHouse models.
    pub clickhouse_count: usize,
    /// Number of exported ClickHouse models.
    pub clickhouse_exported_count: usize,
    /// All PostgreSQL models in canonical order.
    pub postgres_models: Vec<SchemaIrPgModel>,
    /// All ClickHouse models in canonical order.
    pub clickhouse_models: Vec<SchemaIrChModel>,
    /// Human-readable `PermissionHelper` display titles keyed by permission enum identifier.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub permission_titles: BTreeMap<String, String>,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

/// Lightweight manifest written beside unpacked per-model JSON files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnpackedSchemaManifest {
    /// Format version.
    pub schema_version: u32,
    /// Optional SHA-256 of the unpacked model set (omitted in committed `manifest.json` so
    /// unrelated model edits never conflict on one shared hash line).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
    /// Optional count of PostgreSQL model files under `postgres/`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub postgres_count: usize,
    /// Optional count of ClickHouse model files under `clickhouse/`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub clickhouse_count: usize,
    /// Optional count of exported ClickHouse models.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub clickhouse_exported_count: usize,
}

/// Summary of an unpack operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpackSummary {
    /// Number of PostgreSQL model files written.
    pub postgres_files: usize,
    /// Number of ClickHouse model files written.
    pub clickhouse_files: usize,
    /// SHA-256 of the unpacked document.
    pub sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HashBody<'a> {
    postgres_models: &'a [SchemaIrPgModel],
    clickhouse_models: &'a [SchemaIrChModel],
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    permission_titles: &'a BTreeMap<String, String>,
}

/// Canonical case-insensitive-first sort key matching `ExtractSchemaIR.ts`'s `localeCompare` order.
fn canonical_name_key(s: &str) -> (String, &str) {
    (s.to_ascii_lowercase(), s)
}

/// Removes duplicate permission strings while preserving the declared order.
fn dedup_preserve_order(values: &mut Vec<String>) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    values.retain(|value| seen.insert(value.clone()));
}

/// Keeps a model's `fieldOrder` to its own columns and relations, each once: a name it no
/// longer has is dropped, and one the order does not name yet (a column added since) goes
/// last, columns before relations, in name order. An empty order stays empty.
fn canonicalize_field_order(model: &mut SchemaIrPgModel) {
    if model.field_order.is_empty() {
        return;
    }
    let names: Vec<&str> = model
        .columns
        .iter()
        .map(|col| col.name.as_str())
        .chain(model.relations.iter().map(|rel| rel.property_name.as_str()))
        .collect();
    let known: BTreeSet<&str> = names.iter().copied().collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    model
        .field_order
        .retain(|name| known.contains(name.as_str()) && seen.insert(name.clone()));
    for name in names {
        if !seen.contains(name) {
            seen.insert(name.to_string());
            model.field_order.push(name.to_string());
        }
    }
}

impl SchemaIrDocument {
    /// Reads a Schema IR document from an unpacked directory (`rust/schema-ir/`), a `.json.gz`
    /// gzip file, or a plain `.json` file.
    pub fn from_path(path: &Path) -> Result<Self, SchemaIrError> {
        refuse_symlink(path)?;
        if path.is_dir() {
            Self::pack_from_directory(path)
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gz"))
        {
            Self::from_gzip_path(path)
        } else {
            Self::from_json_path(path)
        }
    }

    /// Reads and parses a gzipped Schema IR document (`schema-ir.json.gz`).
    pub fn from_gzip_path(path: &Path) -> Result<Self, SchemaIrError> {
        refuse_symlink(path)?;
        let file = File::open(path).map_err(io_err("open", path))?;
        let mut decoder = GzDecoder::new(file);
        let mut text = String::new();
        decoder
            .read_to_string(&mut text)
            .map_err(io_err("decompress", path))?;
        serde_json::from_str(&text).map_err(json_err(path))
    }

    /// Reads and parses a plain JSON Schema IR document.
    pub fn from_json_path(path: &Path) -> Result<Self, SchemaIrError> {
        refuse_symlink(path)?;
        let text = fs::read_to_string(path).map_err(io_err("read", path))?;
        serde_json::from_str(&text).map_err(json_err(path))
    }

    /// Computes the canonical SHA-256 hex digest of the canonical model set and permission titles.
    pub fn compute_sha256(&self) -> Result<String, SchemaIrError> {
        let body = HashBody {
            postgres_models: &self.postgres_models,
            clickhouse_models: &self.clickhouse_models,
            permission_titles: &self.permission_titles,
        };
        let canonical =
            serde_json::to_value(&body).map_err(json_err(Path::new("<sha256-body>")))?;
        let compact =
            serde_json::to_string(&canonical).map_err(json_err(Path::new("<sha256-body>")))?;
        let digest = Sha256::digest(compact.as_bytes());
        Ok(hex::encode(digest))
    }

    /// Canonically sorts models, columns, relations, and indexes, deduplicates permission lists
    /// while preserving their declared order, and recomputes counts and `sha256`.
    ///
    /// ClickHouse column declaration order is preserved because ClickHouse DDL depends on it.
    pub fn canonicalize(&mut self) -> Result<(), SchemaIrError> {
        for model in &mut self.postgres_models {
            model.primary_keys.sort();
            model.primary_keys.dedup();
            model.decorators.sort();
            model.decorators.dedup();
            dedup_preserve_order(&mut model.table_access_control.create);
            dedup_preserve_order(&mut model.table_access_control.read);
            dedup_preserve_order(&mut model.table_access_control.update);
            dedup_preserve_order(&mut model.table_access_control.delete);
            for col in &mut model.columns {
                if let Some(ref mut acl) = col.access_control {
                    dedup_preserve_order(&mut acl.create);
                    dedup_preserve_order(&mut acl.read);
                    dedup_preserve_order(&mut acl.update);
                }
            }
            for rel in &mut model.relations {
                if let Some(ref mut acl) = rel.access_control {
                    dedup_preserve_order(&mut acl.create);
                    dedup_preserve_order(&mut acl.read);
                    dedup_preserve_order(&mut acl.update);
                }
            }
            model
                .columns
                .sort_by(|a, b| canonical_name_key(&a.name).cmp(&canonical_name_key(&b.name)));
            model.relations.sort_by(|a, b| {
                canonical_name_key(&a.property_name).cmp(&canonical_name_key(&b.property_name))
            });
            canonicalize_field_order(model);
            model.indexes.sort_by(|a, b| {
                let a_key = format!(
                    "{}:{}",
                    a.name.as_deref().unwrap_or(""),
                    a.columns.join(",")
                );
                let b_key = format!(
                    "{}:{}",
                    b.name.as_deref().unwrap_or(""),
                    b.columns.join(",")
                );
                canonical_name_key(&a_key).cmp(&canonical_name_key(&b_key))
            });
        }
        self.postgres_models.sort_by(|a, b| {
            canonical_name_key(&a.table_name).cmp(&canonical_name_key(&b.table_name))
        });

        for model in &mut self.clickhouse_models {
            model.projections.sort();
            model.projections.dedup();
            model.materialized_views.sort();
            model.materialized_views.dedup();
            if let Some(ref mut acl) = model.table_access_control {
                dedup_preserve_order(&mut acl.create);
                dedup_preserve_order(&mut acl.read);
                dedup_preserve_order(&mut acl.update);
                dedup_preserve_order(&mut acl.delete);
            }
            for col in &mut model.columns {
                if let Some(ref mut acl) = col.access_control {
                    dedup_preserve_order(&mut acl.create);
                    dedup_preserve_order(&mut acl.read);
                    dedup_preserve_order(&mut acl.update);
                }
            }
        }
        self.clickhouse_models.sort_by(|a, b| {
            canonical_name_key(&a.table_name).cmp(&canonical_name_key(&b.table_name))
        });

        self.recompute_metadata()
    }

    /// Recomputes `postgres_count`, `clickhouse_count`, `clickhouse_exported_count`, and `sha256`.
    pub fn recompute_metadata(&mut self) -> Result<(), SchemaIrError> {
        self.postgres_count = self.postgres_models.len();
        self.clickhouse_count = self.clickhouse_models.len();
        self.clickhouse_exported_count = self
            .clickhouse_models
            .iter()
            .filter(|m| m.is_exported)
            .count();
        self.sha256 = self.compute_sha256()?;
        Ok(())
    }

    /// Serializes the document as canonical compact JSON terminated by `\n`.
    pub fn to_canonical_json(&self) -> Result<String, SchemaIrError> {
        let mut s = serde_json::to_string(self).map_err(json_err(Path::new("<schema-ir.json>")))?;
        s.push('\n');
        Ok(s)
    }

    /// Serializes the document as pretty-printed JSON terminated by `\n`.
    pub fn to_pretty_json(&self) -> Result<String, SchemaIrError> {
        let mut s =
            serde_json::to_string_pretty(self).map_err(json_err(Path::new("<schema-ir.json>")))?;
        s.push('\n');
        Ok(s)
    }

    /// Compresses the canonical JSON into deterministic gzip bytes (zero mtime, Unix OS byte).
    pub fn to_deterministic_gzip_bytes(&self) -> Result<Vec<u8>, SchemaIrError> {
        let text = self.to_canonical_json()?;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        encoder
            .write_all(text.as_bytes())
            .map_err(io_err("compress", Path::new("<schema-ir.json.gz>")))?;
        let mut bytes = encoder
            .finish()
            .map_err(io_err("finish gzip", Path::new("<schema-ir.json.gz>")))?;
        if bytes.len() >= 10 {
            // Zero mtime (bytes 4..8) and pin OS byte (byte 9) = 3 (Unix) for reproducibility.
            bytes[4] = 0;
            bytes[5] = 0;
            bytes[6] = 0;
            bytes[7] = 0;
            bytes[9] = 3;
        }
        Ok(bytes)
    }

    /// Writes the document to `path` (deterministic `.json.gz` if ending in `.gz`, else pretty JSON).
    pub fn write_to_path(&self, path: &Path) -> Result<(), SchemaIrError> {
        refuse_symlink(path)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(io_err("create directory", parent))?;
            }
        }
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gz"))
        {
            let bytes = self.to_deterministic_gzip_bytes()?;
            fs::write(path, bytes).map_err(io_err("write", path))?;
        } else {
            let text = self.to_pretty_json()?;
            fs::write(path, text).map_err(io_err("write", path))?;
        }
        Ok(())
    }

    /// Unpacks the document into an editable directory tree:
    /// - `<dir>/manifest.json`
    /// - `<dir>/postgres/<ClassName>.json`
    /// - `<dir>/clickhouse/<ClassName>.json`
    ///
    /// Stale `.json` files in `postgres/` or `clickhouse/` that are no longer in the schema are
    /// removed so the unpacked directory stays an exact representation of the document.
    pub fn unpack_to_directory(&self, dir: &Path) -> Result<UnpackSummary, SchemaIrError> {
        refuse_symlink(dir)?;
        let pg_dir = dir.join("postgres");
        let ch_dir = dir.join("clickhouse");
        refuse_symlink(&pg_dir)?;
        refuse_symlink(&ch_dir)?;
        fs::create_dir_all(&pg_dir).map_err(io_err("create directory", &pg_dir))?;
        fs::create_dir_all(&ch_dir).map_err(io_err("create directory", &ch_dir))?;

        let mut expected_pg: BTreeSet<String> = BTreeSet::new();
        for model in &self.postgres_models {
            let file_name = format!("{}.json", model.class_name);
            let path = pg_dir.join(&file_name);
            refuse_symlink(&path)?;
            let mut text = serde_json::to_string_pretty(model).map_err(json_err(&path))?;
            text.push('\n');
            fs::write(&path, text).map_err(io_err("write", &path))?;
            expected_pg.insert(file_name);
        }
        remove_stale_json_files(&pg_dir, &expected_pg)?;

        let mut expected_ch: BTreeSet<String> = BTreeSet::new();
        for model in &self.clickhouse_models {
            let file_name = format!("{}.json", model.class_name);
            let path = ch_dir.join(&file_name);
            refuse_symlink(&path)?;
            let mut text = serde_json::to_string_pretty(model).map_err(json_err(&path))?;
            text.push('\n');
            fs::write(&path, text).map_err(io_err("write", &path))?;
            expected_ch.insert(file_name);
        }
        remove_stale_json_files(&ch_dir, &expected_ch)?;

        let manifest = UnpackedSchemaManifest {
            schema_version: self.schema_version,
            sha256: String::new(),
            postgres_count: 0,
            clickhouse_count: 0,
            clickhouse_exported_count: 0,
        };
        let manifest_path = dir.join("manifest.json");
        refuse_symlink(&manifest_path)?;
        let mut manifest_text =
            serde_json::to_string_pretty(&manifest).map_err(json_err(&manifest_path))?;
        manifest_text.push('\n');
        fs::write(&manifest_path, manifest_text).map_err(io_err("write", &manifest_path))?;

        let titles_path = dir.join("permission-titles.json");
        refuse_symlink(&titles_path)?;
        if !self.permission_titles.is_empty() {
            let mut titles_text = serde_json::to_string_pretty(&self.permission_titles)
                .map_err(json_err(&titles_path))?;
            titles_text.push('\n');
            fs::write(&titles_path, titles_text).map_err(io_err("write", &titles_path))?;
        } else if titles_path.exists() {
            fs::remove_file(&titles_path).map_err(io_err("remove", &titles_path))?;
        }

        Ok(UnpackSummary {
            postgres_files: self.postgres_models.len(),
            clickhouse_files: self.clickhouse_models.len(),
            sha256: self.sha256.clone(),
        })
    }

    /// Packs an unpacked directory (`postgres/*.json`, `clickhouse/*.json`, optional
    /// `manifest.json`) back into a canonical [`SchemaIrDocument`] with recomputed counts and
    /// SHA-256.
    pub fn pack_from_directory(dir: &Path) -> Result<Self, SchemaIrError> {
        refuse_symlink(dir)?;
        let pg_dir = dir.join("postgres");
        let ch_dir = dir.join("clickhouse");
        refuse_symlink(&pg_dir)?;
        refuse_symlink(&ch_dir)?;
        if !pg_dir.is_dir() || !ch_dir.is_dir() {
            return Err(SchemaIrError::InvalidLayout {
                path: dir.display().to_string(),
                reason: "expected `postgres/` and `clickhouse/` subdirectories".to_string(),
            });
        }

        let manifest_path = dir.join("manifest.json");
        let schema_version = if manifest_path.exists() {
            refuse_symlink(&manifest_path)?;
            let text =
                fs::read_to_string(&manifest_path).map_err(io_err("read", &manifest_path))?;
            let manifest: UnpackedSchemaManifest =
                serde_json::from_str(&text).map_err(json_err(&manifest_path))?;
            manifest.schema_version
        } else {
            CANONICAL_SCHEMA_VERSION
        };

        let postgres_models: Vec<SchemaIrPgModel> = read_json_dir(&pg_dir)?;
        let clickhouse_models: Vec<SchemaIrChModel> = read_json_dir(&ch_dir)?;

        let titles_path = dir.join("permission-titles.json");
        let permission_titles: BTreeMap<String, String> = if titles_path.exists() {
            refuse_symlink(&titles_path)?;
            let text = fs::read_to_string(&titles_path).map_err(io_err("read", &titles_path))?;
            serde_json::from_str(&text).map_err(json_err(&titles_path))?
        } else {
            BTreeMap::new()
        };

        let mut doc = Self {
            schema_version,
            sha256: String::new(),
            postgres_count: 0,
            clickhouse_count: 0,
            clickhouse_exported_count: 0,
            postgres_models,
            clickhouse_models,
            permission_titles,
        };
        doc.canonicalize()?;
        Ok(doc)
    }
}

fn remove_stale_json_files(dir: &Path, expected: &BTreeSet<String>) -> Result<(), SchemaIrError> {
    for entry in fs::read_dir(dir).map_err(io_err("list", dir))? {
        let entry = entry.map_err(io_err("list", dir))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".json") || expected.contains(&name) {
            continue;
        }
        let path = entry.path();
        refuse_symlink(&path)?;
        fs::remove_file(&path).map_err(io_err("remove", &path))?;
    }
    Ok(())
}

fn read_json_dir<T: for<'de> Deserialize<'de>>(dir: &Path) -> Result<Vec<T>, SchemaIrError> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_err("list", dir))? {
        let entry = entry.map_err(io_err("list", dir))?;
        let path = entry.path();
        refuse_symlink(&path)?;
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            paths.push(path);
        }
    }
    paths.sort();

    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let text = fs::read_to_string(&path).map_err(io_err("read", &path))?;
        let parsed: T = serde_json::from_str(&text).map_err(json_err(&path))?;
        items.push(parsed);
    }
    Ok(items)
}

//! Static zero-monomorphization schema descriptors generated from all OneUptime
//! Postgres (`DatabaseModels`) and ClickHouse (`AnalyticsModels`) definitions.

mod answer_envelope;
pub mod api_categories;
mod api_names;
mod column_facts;
pub mod document;
mod refused_requests;
pub mod validate;

pub use answer_envelope::{answer_envelope, AnswerEnvelope, EnvelopeValue};
pub use api_categories::{
    api_resource_category, openapi_spec_group, table_matches_openapi_groups, OpenApiSpecGroup,
    API_RESOURCE_CATEGORY_ORDER, CORE_OPENAPI_TABLES, OPENAPI_SPEC_GROUPS,
};
pub use api_names::{api_plural_name, api_singular_name};
pub use column_facts::{QueryOperatorFamily, MONITOR_TYPES};

pub use document::{
    OrderedJsonObject, SchemaIrChColumn, SchemaIrChModel, SchemaIrColumnAccessControl,
    SchemaIrColumnBillingAccessControl, SchemaIrDocument, SchemaIrError, SchemaIrListOrder,
    SchemaIrPgColumn, SchemaIrPgIndex, SchemaIrPgModel, SchemaIrPgRelation,
    SchemaIrTableAccessControl, SchemaIrTableBillingAccessControl, SchemaIrUniqueByEntry,
    SchemaIrWorkflowFlags, UnpackSummary, UnpackedSchemaManifest, CANONICAL_SCHEMA_VERSION,
    DEFAULT_SCHEMA_IR_REL_PATH, DEFAULT_UNPACKED_SCHEMA_IR_REL_DIR,
};
pub use refused_requests::{made_without_a_create, removed_without_a_delete};
pub use validate::{
    expected_clickhouse_base_type, validate_compiled_schema, validate_document,
    validate_document_or_err, SchemaValidationIssue, SchemaValidationReport,
};

use serde::Serialize;

/// A permission identifier paired with its `PermissionHelper` human-readable title.
pub type TitledPermission = (&'static str, &'static str);

/// Static table-level permission metadata generated from a PostgreSQL model's `@TableAccessControl`
/// in Node's declared order, paired with `PermissionHelper` display titles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TablePermissionsDescriptor {
    /// PostgreSQL table name.
    pub table_name: &'static str,
    /// Human-readable singular display name.
    pub singular_name: &'static str,
    /// Plural record name formatted for the middle of an English sentence.
    pub records_in_sentence: &'static str,
    /// Whether operations accept the `*AllOperationalResources` wildcards.
    pub is_operational_resource: bool,
    /// Whether records carry labels (`@AccessControlColumn`).
    pub has_labels: bool,
    /// Permissions allowed to create records, in declared order.
    pub create: &'static [TitledPermission],
    /// Permissions allowed to read records, in declared order.
    pub read: &'static [TitledPermission],
    /// Permissions allowed to update records, in declared order.
    pub update: &'static [TitledPermission],
    /// Permissions allowed to delete records, in declared order.
    pub delete: &'static [TitledPermission],
}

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
    /// Default SQL/JS expression representation, if any.
    pub default_value: Option<&'static str>,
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
    /// Optional `ServerOwned` policy (`"always"`, `"after-create"`, `"shared"`, `"once-true"`).
    pub server_owned: Option<&'static str>,
    /// Backing FK column name when this is a relation column.
    pub many_to_one_relation_column: Option<&'static str>,
    /// Human-readable column description (`@TableColumn({ description })`), if any.
    pub description: Option<&'static str>,
    /// The column's title (`@TableColumn({ title })`), if the model gives one.
    pub title: Option<&'static str>,
    /// Whether the API reference leaves the column out, and the API's documented create and
    /// update schemas with it (`@TableColumn({ hideColumnInDocumentation })`).
    pub hide_column_in_documentation: bool,
    /// Whether a create that leaves it out gets a value (`isDefaultValueColumn`, or a
    /// `defaultValue`), so a create need not give it.
    pub default_on_create: bool,
    /// The default the API's documentation tells, as JSON (`@TableColumn({ defaultValue })`),
    /// or `None` where there is none or the value depends on other records.
    pub documented_default: Option<&'static str>,
    /// Whether OneUptime rewrites this column as the record runs (`@TableColumn({ volatile: true })`).
    pub volatile: bool,
    /// Companion column required when changing this column (`@TableColumn({ changesOnlyWith })`).
    pub changes_only_with: Option<&'static str>,
    /// A text column's own value for the API's documentation (`@TableColumn({ example })`).
    pub example: Option<&'static str>,
    /// Whether this column explicitly declared `@ColumnAccessControl` (`true`), as opposed to
    /// omitting the decorator (`false`) so base-model merges apply.
    pub has_declared_access_control: bool,
    allowed_values_id: u32,
    create_perms_id: u32,
    read_perms_id: u32,
    update_perms_id: u32,
}

impl PgColumnDescriptor {
    /// Enumerated allowed string values (`@TableColumn({ allowedValues })`), if any.
    pub fn allowed_values(&self) -> &'static [&'static str] {
        STRING_LISTS[self.allowed_values_id as usize]
    }

    /// Whether the model explicitly declared `@ColumnAccessControl` on this column.
    pub fn has_declared_access_control(&self) -> bool {
        self.has_declared_access_control
    }

    /// Permissions allowed to set this column on create (empty when undeclared or declared empty).
    pub fn create_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.create_perms_id as usize]
    }

    /// Permissions allowed to read this column (empty when undeclared or declared empty).
    pub fn read_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.read_perms_id as usize]
    }

    /// Permissions allowed to update this column (empty when undeclared or declared empty).
    pub fn update_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.update_perms_id as usize]
    }

    /// Explicitly declared create permissions (`None` when `@ColumnAccessControl` was omitted).
    pub fn declared_create_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control
            .then(|| self.create_permissions())
    }

    /// Explicitly declared read permissions (`None` when `@ColumnAccessControl` was omitted).
    pub fn declared_read_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control
            .then(|| self.read_permissions())
    }

    /// Explicitly declared update permissions (`None` when `@ColumnAccessControl` was omitted).
    pub fn declared_update_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control
            .then(|| self.update_permissions())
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
    /// Human-readable relation description (`@TableColumn({ description })`), if any.
    pub description: Option<&'static str>,
    /// The relation's title (`@TableColumn({ title })`), if the model gives one.
    pub title: Option<&'static str>,
    /// Whether a create must give the relation (`@TableColumn({ required: true })`).
    pub required: bool,
    /// The column holding the related record's ID that the relation's `@TableColumn` names
    /// (`manyToOneRelationColumn`), if it names one.
    pub many_to_one_relation_column: Option<&'static str>,
    /// Optional `ServerOwned` policy on a `many-to-many` relation (e.g. `"shared"`).
    pub server_owned: Option<&'static str>,
    /// Whether a `many-to-many` relation is read-only (no create or update permissions).
    pub read_only: bool,
    /// Whether this relation explicitly declared `@ColumnAccessControl`.
    pub has_declared_access_control: bool,
    /// Permissions allowed to set this relation on create (in declared order).
    pub create_perms: &'static [&'static str],
    /// Permissions allowed to read this relation (in declared order).
    pub read_perms: &'static [&'static str],
    /// Permissions allowed to update this relation (in declared order).
    pub update_perms: &'static [&'static str],
}

impl PgRelationDescriptor {
    /// Whether the model explicitly declared `@ColumnAccessControl` on this relation.
    pub fn has_declared_access_control(&self) -> bool {
        self.has_declared_access_control
    }

    /// Permissions allowed to set this relation on create.
    pub fn create_permissions(&self) -> &'static [&'static str] {
        self.create_perms
    }

    /// Permissions allowed to read this relation.
    pub fn read_permissions(&self) -> &'static [&'static str] {
        self.read_perms
    }

    /// Permissions allowed to update this relation.
    pub fn update_permissions(&self) -> &'static [&'static str] {
        self.update_perms
    }

    /// Explicitly declared create permissions (`None` when `@ColumnAccessControl` was omitted).
    pub fn declared_create_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control
            .then_some(self.create_perms)
    }

    /// Explicitly declared read permissions (`None` when `@ColumnAccessControl` was omitted).
    pub fn declared_read_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control.then_some(self.read_perms)
    }

    /// Explicitly declared update permissions (`None` when `@ColumnAccessControl` was omitted).
    pub fn declared_update_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control
            .then_some(self.update_perms)
    }
}

/// Static drag-ordered list metadata for a `@ListOrderColumn` table (`x-oneuptime-list-order`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgListOrderDescriptor {
    /// The number column (`order`, `sortOrder`, or `priority`).
    pub column: &'static str,
    /// Whether the top of the list is its highest number.
    pub descending: bool,
    /// Singular record name as prose (e.g. `"incident severity"`).
    pub singular: &'static str,
    /// Plural record name as prose (e.g. `"incident severities"`).
    pub plural: &'static str,
    /// Parent record holding the list (e.g. `"project"`, `"status page"`).
    pub parent: &'static str,
    /// Optional sibling scope column name as prose.
    pub same_as: Option<&'static str>,
    /// Optional built-in row role above which new unnumbered rows insert.
    pub inserts_above: Option<&'static str>,
    keeps_in_order_id: u32,
}

impl PgListOrderDescriptor {
    /// Built-in row roles kept in order, top first.
    pub fn keeps_in_order(&self) -> &'static [&'static str] {
        STRING_LISTS[self.keeps_in_order_id as usize]
    }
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
    /// Human-readable table description (`@TableMetadata({ tableDescription })`), if any.
    pub table_description: Option<&'static str>,
    /// Former singular name before a rename (`@TableMetadata({ formerSingularName })`), if any.
    pub former_singular_name: Option<&'static str>,
    /// Drag-ordered list metadata (`@ListOrderColumn`), if any.
    pub list_order: Option<PgListOrderDescriptor>,
    /// Plural record name formatted for the middle of an English sentence
    /// (`PermissionRefusalUtil.getRecordsInSentence`).
    pub records_in_sentence: &'static str,
    field_order_id: u32,
    create_perms_id: u32,
    read_perms_id: u32,
    update_perms_id: u32,
    delete_perms_id: u32,
    create_titled_perms_id: u32,
    read_titled_perms_id: u32,
    update_titled_perms_id: u32,
    delete_titled_perms_id: u32,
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

    /// One of its records as the middle of a sentence names it: "network device", and with the
    /// capitals of a proper name or an abbreviation, which [`Self::records_in_sentence`] keeps
    /// too, "SLO burn rate rule" and "Kubernetes cluster".
    pub fn record_in_sentence(&self) -> String {
        let keeps_its_capitals = |word: &str| {
            self.records_in_sentence
                .split(' ')
                .any(|known| known.starts_with(word))
        };
        self.singular_name
            .split(' ')
            .map(|word| {
                if keeps_its_capitals(word) {
                    word.to_string()
                } else {
                    word.to_lowercase()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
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

    /// The names of every column and relation, in the order the model declares them, the
    /// base model's first (the Schema IR's `fieldOrder`; name order, columns then
    /// relations, where it records none).
    pub fn field_order(&self) -> &'static [&'static str] {
        STRING_LISTS[self.field_order_id as usize]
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

    /// Table-level create permissions paired with `PermissionHelper` titles, in declared order.
    pub fn titled_create_permissions(&self) -> &'static [TitledPermission] {
        TITLED_PERMISSION_LISTS[self.create_titled_perms_id as usize]
    }

    /// Table-level read permissions paired with `PermissionHelper` titles, in declared order.
    pub fn titled_read_permissions(&self) -> &'static [TitledPermission] {
        TITLED_PERMISSION_LISTS[self.read_titled_perms_id as usize]
    }

    /// Table-level update permissions paired with `PermissionHelper` titles, in declared order.
    pub fn titled_update_permissions(&self) -> &'static [TitledPermission] {
        TITLED_PERMISSION_LISTS[self.update_titled_perms_id as usize]
    }

    /// Table-level delete permissions paired with `PermissionHelper` titles, in declared order.
    pub fn titled_delete_permissions(&self) -> &'static [TitledPermission] {
        TITLED_PERMISSION_LISTS[self.delete_titled_perms_id as usize]
    }

    /// Full table-level permission descriptor generated from the Schema IR.
    pub fn table_permissions(&self) -> TablePermissionsDescriptor {
        TablePermissionsDescriptor {
            table_name: self.table_name,
            singular_name: self.singular_name,
            records_in_sentence: self.records_in_sentence,
            is_operational_resource: self.is_operational_resource,
            has_labels: self.access_control_column.is_some(),
            create: self.titled_create_permissions(),
            read: self.titled_read_permissions(),
            update: self.titled_update_permissions(),
            delete: self.titled_delete_permissions(),
        }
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
    /// What a row that leaves the column out gets, as JSON, if the model gives a default.
    pub documented_default: Option<&'static str>,
    /// Whether this ClickHouse column explicitly declared `accessControl`.
    pub has_declared_access_control: bool,
    /// The column's title (`AnalyticsTableColumn`'s `title`), if the model gives one.
    pub title: Option<&'static str>,
    /// What the column holds (`AnalyticsTableColumn`'s `description`), if the model says.
    pub description: Option<&'static str>,
    create_perms_id: u32,
    read_perms_id: u32,
    update_perms_id: u32,
}

impl ChColumnDescriptor {
    /// Whether the analytics model explicitly declared `accessControl` on this column.
    pub fn has_declared_access_control(&self) -> bool {
        self.has_declared_access_control
    }

    /// Permissions allowed to set this ClickHouse column on create (in declared order).
    pub fn create_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.create_perms_id as usize]
    }

    /// Permissions allowed to read this ClickHouse column (in declared order).
    pub fn read_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.read_perms_id as usize]
    }

    /// Permissions allowed to update this ClickHouse column (in declared order).
    pub fn update_permissions(&self) -> &'static [&'static str] {
        STRING_LISTS[self.update_perms_id as usize]
    }

    /// Explicitly declared create permissions (`None` when `accessControl` was omitted).
    pub fn declared_create_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control
            .then(|| self.create_permissions())
    }

    /// Explicitly declared read permissions (`None` when `accessControl` was omitted).
    pub fn declared_read_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control
            .then(|| self.read_permissions())
    }

    /// Explicitly declared update permissions (`None` when `accessControl` was omitted).
    pub fn declared_update_permissions(&self) -> Option<&'static [&'static str]> {
        self.has_declared_access_control
            .then(|| self.update_permissions())
    }
}

/// Static table-level billing plan gate for a ClickHouse analytics model
/// (`tableBillingAccessControl` on `AnalyticsBaseModel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChTableBillingAccessControl {
    /// Minimum plan for create (`"Free"`, `"Growth"`, `"Scale"`, `"Enterprise"`).
    pub create: Option<&'static str>,
    /// Minimum plan for read.
    pub read: Option<&'static str>,
    /// Minimum plan for update.
    pub update: Option<&'static str>,
    /// Minimum plan for delete.
    pub delete: Option<&'static str>,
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
    /// Whether access stays open when subscription is unpaid.
    pub allow_access_if_subscription_is_unpaid: bool,
    /// Table-level billing plan gating, if any.
    pub table_billing_access_control: Option<ChTableBillingAccessControl>,
    columns_start: usize,
    columns_len: usize,
    column_order_id: u32,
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

    /// The column keys in the order the model declares them (`columns` is sorted by key).
    pub fn column_order(&self) -> &'static [&'static str] {
        STRING_LISTS[self.column_order_id as usize]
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

/// Returns all `PermissionHelper` `(permission_key, title)` entries sorted by key.
pub fn permission_titles() -> &'static [(&'static str, &'static str)] {
    PERMISSION_TITLES
}

/// Looks up the `PermissionHelper` display title for `permission` in O(log N) time.
pub fn permission_title(permission: &str) -> Option<&'static str> {
    PERMISSION_TITLES
        .binary_search_by_key(&permission, |&(key, _)| key)
        .ok()
        .map(|idx| PERMISSION_TITLES[idx].1)
}

/// Returns the human-readable display title for `permission`, falling back to `permission` itself
/// when `PermissionHelper` defines no title (`PermissionRefusalUtil.getPermissionDisplayTitle`).
pub fn permission_display_title(permission: &str) -> &str {
    permission_title(permission).unwrap_or(permission)
}

/// The columns OneUptime keeps once a record exists (`ServerOwned.AfterCreate`) that an update
/// through the API may set all the same, by table and column. Node's API took every one of them
/// from whoever its permissions let update it ("an update through the API changes it by hand",
/// `ServerOwned.ts`), and the record's service then did what follows: a monitor's status an
/// update writes is a status event (`MonitorService.onUpdateSuccess`); an incident's, an
/// alert's, an episode's or a maintenance event's state is held to its state timeline's rule
/// and then recorded on it (`StateMoveCheck.assertUpdateMovesAllowed`, `changeIncidentState`
/// and its kin). An exception's details, a cluster's provider and a fix pull request's state are
/// taken as written.
///
/// The after-create columns left out are those no permission may update (the state and status
/// timelines' `endsAt`, a cloud resource's account, platform, provider and region, a message
/// queue's system, a workspace user group's handle, name and group): only OneUptime and a
/// master admin write them, as Node's column permissions had it.
///
/// A column is listed once its record's update hooks do what Node's service did with it. Until
/// then an update that names it is refused (`ou-db-pg`'s `is_server_owned_on_update`), and the
/// API's update schemas, the MCP server's update tools and the CLI's update flags leave it out:
/// written alone, it would move the record past everything that follows a move (#14949).
pub const AFTER_CREATE_COLUMNS_AN_UPDATE_SETS: &[(&str, &str)] = &[
    ("AIAgentTaskPullRequest", "pullRequestState"),
    ("Alert", "currentAlertStateId"),
    ("AlertEpisode", "currentAlertStateId"),
    ("Incident", "currentIncidentStateId"),
    ("IncidentEpisode", "currentIncidentStateId"),
    ("KubernetesCluster", "provider"),
    ("Monitor", "currentMonitorStatusId"),
    ("ScheduledMaintenance", "currentScheduledMaintenanceStateId"),
    ("TelemetryException", "environment"),
    ("TelemetryException", "exceptionType"),
    ("TelemetryException", "firstSeenAt"),
    ("TelemetryException", "firstSeenInRelease"),
    ("TelemetryException", "lastSeenAt"),
    ("TelemetryException", "lastSeenInRelease"),
    ("TelemetryException", "message"),
    ("TelemetryException", "occuranceCount"),
    ("TelemetryException", "stackTrace"),
];

/// Whether an update through the API may not set `column` of `table_name`: a column OneUptime
/// keeps once the record exists (`ServerOwned.AfterCreate`) whose record's update hooks do not
/// move the record as Node's service did (not in [`AFTER_CREATE_COLUMNS_AN_UPDATE_SETS`]).
pub fn is_after_create_column_kept_from_updates(
    table_name: &str,
    column: &PgColumnDescriptor,
) -> bool {
    column.server_owned == Some("after-create")
        && !AFTER_CREATE_COLUMNS_AN_UPDATE_SETS.contains(&(table_name, column.name))
}

/// Base columns written only by OneUptime (`BASE_SHARED_COLUMNS` / `AUTO_GENERATED_COLUMNS`).
const BASE_AUTO_COLUMNS: &[&str] = &[
    "_id",
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "createdByUserId",
    "deletedByUserId",
    "lastModifiedByUserId",
    "lastModifiedAt",
    "createdByActorType",
    "createdByActorId",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
];

/// Rule columns from `RuleBaseModel` whose permissions inherit the concrete rule's table ACL.
const RULE_CRITERIA_COLUMN: &str = "criteria";
const RULE_EMPTIED_LIMITS_COLUMN: &str = "emptiedLimits";

/// On-call rule columns from `OnCallRuleBaseModel` whose permissions inherit the concrete rule's
/// table ACL.
const ON_CALL_RULE_COLUMNS: [&str; 6] = [
    "whenToPage",
    "workingHours",
    "workingHoursTimezone",
    "workingHoursHolidayCalendarId",
    "aiHoldTimeInMinutes",
    "pageAs",
];

fn is_rule_model(table: &PgTableDescriptor) -> bool {
    table.find_column(RULE_CRITERIA_COLUMN).is_some()
        && table.find_column(RULE_EMPTIED_LIMITS_COLUMN).is_some()
}

fn is_on_call_rule_model(table: &PgTableDescriptor) -> bool {
    ON_CALL_RULE_COLUMNS
        .iter()
        .all(|name| table.find_column(name).is_some())
}

/// Returns `true` when an operation or field is excluded from the public API:
/// no permissions, or only `Public` and `CurrentUser` (`OpenAPIUtil.shouldExcludeAPIForPermissions`).
pub fn is_api_excluded_permissions(permissions: &[&str]) -> bool {
    permissions.is_empty()
        || permissions
            .iter()
            .all(|&p| p == "Public" || p == "CurrentUser")
}

/// Effective read permissions for a PostgreSQL column, inheriting table read permissions for
/// `RuleBaseModel` and `OnCallRuleBaseModel` shared columns.
pub fn effective_pg_column_read_permissions(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
) -> &'static [&'static str] {
    if (is_rule_model(table)
        && (col.name == RULE_CRITERIA_COLUMN || col.name == RULE_EMPTIED_LIMITS_COLUMN))
        || (is_on_call_rule_model(table) && ON_CALL_RULE_COLUMNS.contains(&col.name))
    {
        return table.read_permissions();
    }
    col.read_permissions()
}

/// Effective create permissions for a PostgreSQL column, inheriting table create permissions for
/// `RuleBaseModel` and `OnCallRuleBaseModel` shared columns.
pub fn effective_pg_column_create_permissions(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
) -> &'static [&'static str] {
    if (is_rule_model(table) && col.name == RULE_CRITERIA_COLUMN)
        || (is_on_call_rule_model(table) && ON_CALL_RULE_COLUMNS.contains(&col.name))
    {
        return table.create_permissions();
    }
    if is_rule_model(table) && col.name == RULE_EMPTIED_LIMITS_COLUMN {
        return &[];
    }
    col.create_permissions()
}

/// Effective update permissions for a PostgreSQL column, inheriting table update permissions for
/// `RuleBaseModel` and `OnCallRuleBaseModel` shared columns.
pub fn effective_pg_column_update_permissions(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
) -> &'static [&'static str] {
    if (is_rule_model(table) && col.name == RULE_CRITERIA_COLUMN)
        || (is_on_call_rule_model(table) && ON_CALL_RULE_COLUMNS.contains(&col.name))
    {
        return table.update_permissions();
    }
    if is_rule_model(table) && col.name == RULE_EMPTIED_LIMITS_COLUMN {
        return &[];
    }
    col.update_permissions()
}

/// Whether `col` is required in `table`'s public API create schema, matching Node's `ModelSchema`
/// and `TerraformSchema.isColumnRequiredOnCreate`:
/// - writable on create (not primary, computed, hidden in docs, `server_owned == "always"`,
///   base auto column, or API-excluded by create permissions);
/// - `col.required` is `true` and `!col.default_on_create` (covers both
///   `@TableColumn({ isDefaultValueColumn: true })` and `@TableColumn({ defaultValue })`);
/// - not `Slug`, `JSON`, `File`, or `Buffer` (Node's `ModelSchema` uses `z.any()` for the last
///   three, which Zod marks optional, and auto-generates slugs);
/// - not the project ID column (`projectId` or `Object ID` titled `"Project ID"`).
pub fn is_pg_column_required_in_create_schema(
    table: &PgTableDescriptor,
    col: &PgColumnDescriptor,
) -> bool {
    if col.primary
        || col.computed
        || col.hide_column_in_documentation
        || col.server_owned == Some("always")
        || BASE_AUTO_COLUMNS.contains(&col.name)
        || is_api_excluded_permissions(effective_pg_column_create_permissions(table, col))
    {
        return false;
    }
    let col_type = col.column_type.unwrap_or_default();
    let is_project_id = col.name == "projectId"
        || (col_type == "Object ID"
            && col
                .title
                .is_some_and(|title| title.eq_ignore_ascii_case("project id")));
    col.required
        && !col.default_on_create
        && !matches!(col_type, "Slug" | "JSON" | "File" | "Buffer")
        && !is_project_id
}

/// Whether `rel` is required in its table's public API create schema, matching Node's `ModelSchema`:
/// writable `many-to-many` (`EntityArray`) relations with `@TableColumn({ required: true })`.
pub fn is_pg_relation_required_in_create_schema(rel: &PgRelationDescriptor) -> bool {
    rel.relation_type == "many-to-many"
        && !rel.read_only
        && rel.server_owned != Some("always")
        && rel.required
        && !is_api_excluded_permissions(rel.create_permissions())
}

/// Every field name (column or many-to-many relation) required in `table`'s public API create
/// schema, matching Node's `ModelSchema` / `TerraformSchema.getColumnsRequiredOnCreate`.
/// Returns an empty list when `table` cannot be created over the public API.
pub fn pg_fields_required_on_create(table: &PgTableDescriptor) -> Vec<&'static str> {
    if !table.enable_documentation
        || table.crud_api_path.is_none()
        || is_api_excluded_permissions(table.create_permissions())
    {
        return Vec::new();
    }
    let mut required: Vec<&'static str> = table
        .columns()
        .iter()
        .filter(|col| is_pg_column_required_in_create_schema(table, col))
        .map(|col| col.name)
        .collect();
    for rel in table.relations() {
        if is_pg_relation_required_in_create_schema(rel) && !required.contains(&rel.property_name) {
            required.push(rel.property_name);
        }
    }
    required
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
    use std::collections::{BTreeMap, HashMap};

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
    fn clickhouse_tables_carry_billing_access_control_metadata(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let audit_log = find_ch_table("AuditLogV2").ok_or("missing AuditLogV2")?;
        assert!(!audit_log.allow_access_if_subscription_is_unpaid);
        assert_eq!(
            audit_log.table_billing_access_control,
            Some(ChTableBillingAccessControl {
                create: Some("Enterprise"),
                read: Some("Enterprise"),
                update: Some("Enterprise"),
                delete: Some("Enterprise"),
            })
        );

        for rum_table in [
            "RumSessionV1",
            "RumSessionChunkV1",
            "RumProductAnalyticsEventV1",
            "RumProductAnalyticsSessionV1",
            "RumProductAnalyticsUserV1",
        ] {
            let desc = find_ch_table(rum_table).ok_or(rum_table)?;
            assert!(!desc.allow_access_if_subscription_is_unpaid);
            assert_eq!(
                desc.table_billing_access_control,
                Some(ChTableBillingAccessControl {
                    create: Some("Growth"),
                    read: Some("Growth"),
                    update: Some("Growth"),
                    delete: Some("Growth"),
                }),
                "unexpected billing gate on {rum_table}"
            );
        }

        for ungated in ["LogItemV3", "SpanItemV3", "MetricItemV3"] {
            let desc = find_ch_table(ungated).ok_or(ungated)?;
            assert!(!desc.allow_access_if_subscription_is_unpaid);
            assert_eq!(desc.table_billing_access_control, None);
        }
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
        assert_eq!(title_col.default_value, None);
        assert!(incident.find_column("nonexistentColumn").is_none());

        let severity = find_pg_table("AlertSeverity").ok_or("missing AlertSeverity")?;
        let is_archived = severity
            .find_column("isArchived")
            .ok_or("missing AlertSeverity.isArchived")?;
        assert_eq!(is_archived.default_value, Some("false"));
        assert!(incident.table_description.is_some());

        let inc_state = find_pg_table("IncidentState").ok_or("missing IncidentState")?;
        let list_order = inc_state
            .list_order
            .ok_or("missing IncidentState.list_order")?;
        assert_eq!(list_order.column, "order");
        assert!(!list_order.descending);
        assert_eq!(list_order.inserts_above, Some("resolved state"));
        assert!(list_order.keeps_in_order().contains(&"created state"));

        let ai_rule = find_pg_table("AutoRemediationRule").ok_or("missing AutoRemediationRule")?;
        assert_eq!(ai_rule.former_singular_name, Some("Auto Remediation Rule"));

        let monitor = find_pg_table("Monitor").ok_or("missing Monitor")?;
        let last_mon = monitor
            .find_column("telemetryMonitorLastMonitorAt")
            .ok_or("missing telemetryMonitorLastMonitorAt")?;
        assert!(last_mon.volatile);
        let labels_rel = monitor
            .relations()
            .iter()
            .find(|r| r.property_name == "labels")
            .ok_or("missing Monitor.labels")?;
        assert_eq!(labels_rel.server_owned, Some("shared"));

        let drop_filter = find_pg_table("LogDropFilter").ok_or("missing LogDropFilter")?;
        let action_col = drop_filter
            .find_column("action")
            .ok_or("missing LogDropFilter.action")?;
        assert!(action_col.allowed_values().contains(&"drop"));

        let secret = find_pg_table("MonitorSecret").ok_or("missing MonitorSecret")?;
        let secret_type = secret
            .find_column("secretType")
            .ok_or("missing MonitorSecret.secretType")?;
        assert_eq!(secret_type.changes_only_with, Some("secretValue"));

        let probe = find_pg_table("Probe").ok_or("missing Probe")?;
        let probe_key = probe.find_column("key").ok_or("missing Probe.key")?;
        assert!(probe_key
            .description
            .is_some_and(|d| d.contains("Leave it out and")));
        Ok(())
    }

    /// A monitor's status and an incident's state are after-create columns an update may set:
    /// their update hooks do what Node's did. One no permission may update is kept from
    /// updates. A yes that is asked for, as a domain's verification is, and a column OneUptime
    /// does not keep are never kept from them.
    #[test]
    fn only_listed_after_create_columns_may_be_set_by_an_update(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let column = |table: &str, name: &str| -> Result<_, String> {
            find_pg_table(table)
                .and_then(|t| t.find_column(name))
                .ok_or(format!("missing {table}.{name}"))
        };
        let status = column("Monitor", "currentMonitorStatusId")?;
        assert_eq!(status.server_owned, Some("after-create"));
        assert!(!is_after_create_column_kept_from_updates("Monitor", status));
        let state = column("Incident", "currentIncidentStateId")?;
        assert!(!is_after_create_column_kept_from_updates("Incident", state));

        for (table, name) in [
            ("Domain", "isVerified"),
            ("StatusPageSubscriber", "isSubscriptionConfirmed"),
            ("StatusPageSubscriber", "isUnsubscribed"),
        ] {
            let asked_for = column(table, name)?;
            assert_eq!(asked_for.server_owned, Some("once-true"), "{table}.{name}");
            assert!(!is_after_create_column_kept_from_updates(table, asked_for));
        }

        // No permission may update a timeline row's end: OneUptime writes it.
        let ends_at = column("IncidentStateTimeline", "endsAt")?;
        assert_eq!(ends_at.server_owned, Some("after-create"));
        assert!(ends_at.update_permissions().is_empty());
        assert!(is_after_create_column_kept_from_updates(
            "IncidentStateTimeline",
            ends_at
        ));
        // Listed for its table only.
        assert!(is_after_create_column_kept_from_updates(
            "IncidentStateTimeline",
            status
        ));

        let name = column("Monitor", "name")?;
        assert!(!is_after_create_column_kept_from_updates("Monitor", name));
        let last_monitored = column("Monitor", "telemetryMonitorLastMonitorAt")?;
        assert_eq!(last_monitored.server_owned, Some("always"));
        assert!(!is_after_create_column_kept_from_updates(
            "Monitor",
            last_monitored
        ));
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

    #[test]
    fn committed_schema_ir_validates_and_round_trips_through_unpacked_directory(
    ) -> Result<(), Box<dyn std::error::Error>> {
        validate_compiled_schema().map_err(|issues| format!("compiled issues: {issues:?}"))?;

        let ir_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../schema-ir/schema-ir.json.gz");
        let doc = SchemaIrDocument::from_path(&ir_path)?;
        let report = validate_document_or_err(&doc)?;
        assert_eq!(report.schema_version, CANONICAL_SCHEMA_VERSION);
        assert_eq!(report.sha256, SCHEMA_IR_SHA256);
        assert!(report.matches_compiled_schema);
        assert_eq!(report.postgres_tables, PG_TABLES.len());
        assert_eq!(report.clickhouse_tables, CH_TABLES.len());
        assert_eq!(doc.compute_sha256()?, SCHEMA_IR_SHA256);

        // Unpack to editable per-model JSON files and pack back to deterministic gzip.
        let dir = tempfile::tempdir()?;
        let unpacked_dir = dir.path().join("unpacked");
        let summary = doc.unpack_to_directory(&unpacked_dir)?;
        assert_eq!(summary.postgres_files, doc.postgres_models.len());
        assert_eq!(summary.clickhouse_files, doc.clickhouse_models.len());
        assert_eq!(summary.sha256, SCHEMA_IR_SHA256);
        assert!(unpacked_dir.join("manifest.json").is_file());
        assert!(unpacked_dir.join("postgres/Incident.json").is_file());
        assert!(unpacked_dir.join("postgres/ResellerPlan.json").is_file());
        assert!(unpacked_dir.join("clickhouse/Log.json").is_file());

        // Stale files in postgres/ or clickhouse/ are removed on subsequent unpack.
        let stale = unpacked_dir.join("postgres/ObsoleteModel.json");
        std::fs::write(&stale, "{}\n")?;
        doc.unpack_to_directory(&unpacked_dir)?;
        assert!(!stale.exists());

        // Pack back and verify byte-for-byte canonical equivalence and exact SHA-256 parity.
        let repacked = SchemaIrDocument::pack_from_directory(&unpacked_dir)?;
        assert_eq!(repacked.sha256, doc.sha256);
        assert_eq!(repacked, doc);
        validate_document_or_err(&repacked)?;

        // Write both .json.gz and plain .json and reload via from_path.
        let gz_out = dir.path().join("schema-ir.json.gz");
        let gz_out2 = dir.path().join("schema-ir-2.json.gz");
        repacked.write_to_path(&gz_out)?;
        repacked.write_to_path(&gz_out2)?;
        assert_eq!(std::fs::read(&gz_out)?, std::fs::read(&gz_out2)?);
        assert_eq!(SchemaIrDocument::from_path(&gz_out)?, doc);

        let json_out = dir.path().join("schema-ir.json");
        repacked.write_to_path(&json_out)?;
        assert_eq!(SchemaIrDocument::from_path(&json_out)?, doc);

        // Packing without manifest.json defaults to CANONICAL_SCHEMA_VERSION.
        std::fs::remove_file(unpacked_dir.join("manifest.json"))?;
        let without_manifest = SchemaIrDocument::pack_from_directory(&unpacked_dir)?;
        assert_eq!(without_manifest.schema_version, CANONICAL_SCHEMA_VERSION);
        assert_eq!(without_manifest.sha256, SCHEMA_IR_SHA256);

        Ok(())
    }

    fn minimal_valid_document() -> Result<SchemaIrDocument, Box<dyn std::error::Error>> {
        let mut doc = SchemaIrDocument {
            schema_version: CANONICAL_SCHEMA_VERSION,
            sha256: String::new(),
            postgres_count: 0,
            clickhouse_count: 0,
            clickhouse_exported_count: 0,
            permission_titles: BTreeMap::new(),
            postgres_models: vec![SchemaIrPgModel {
                class_name: "Widget".to_string(),
                source_file: "packages/Common/Models/DatabaseModels/Widget.ts".to_string(),
                table_name: "Widget".to_string(),
                singular_name: "Widget".to_string(),
                plural_name: "Widgets".to_string(),
                crud_api_path: Some("/widget".to_string()),
                tenant_column: Some("projectId".to_string()),
                access_control_column: Some("labels".to_string()),
                slugify_column: Some("name".to_string()),
                save_slug_to_column: Some("slug".to_string()),
                display_name_column: Some("name".to_string()),
                primary_keys: vec!["_id".to_string()],
                columns: vec![
                    SchemaIrPgColumn {
                        name: "_id".to_string(),
                        sql_type: "uuid".to_string(),
                        column_type: Some("Object ID".to_string()),
                        primary: true,
                        ..SchemaIrPgColumn::default()
                    },
                    SchemaIrPgColumn {
                        name: "projectId".to_string(),
                        sql_type: "uuid".to_string(),
                        column_type: Some("Object ID".to_string()),
                        ..SchemaIrPgColumn::default()
                    },
                    SchemaIrPgColumn {
                        name: "name".to_string(),
                        sql_type: "varchar".to_string(),
                        column_type: Some("Name".to_string()),
                        ..SchemaIrPgColumn::default()
                    },
                    SchemaIrPgColumn {
                        name: "slug".to_string(),
                        sql_type: "varchar".to_string(),
                        column_type: Some("Slug".to_string()),
                        ..SchemaIrPgColumn::default()
                    },
                ],
                relations: vec![SchemaIrPgRelation {
                    property_name: "labels".to_string(),
                    relation_type: "many-to-many".to_string(),
                    target_table: "Widget".to_string(),
                    join_table: Some("WidgetLabel".to_string()),
                    ..SchemaIrPgRelation::default()
                }],
                indexes: vec![SchemaIrPgIndex {
                    name: Some("idx_widget_slug".to_string()),
                    columns: vec!["slug".to_string()],
                    unique: true,
                    where_clause: None,
                    synchronize: true,
                }],
                ..SchemaIrPgModel::default()
            }],
            clickhouse_models: vec![SchemaIrChModel {
                class_name: "WidgetEvent".to_string(),
                source_file: "packages/Common/Models/AnalyticsModels/WidgetEvent.ts".to_string(),
                table_name: "WidgetEventV1".to_string(),
                singular_name: "Widget Event".to_string(),
                plural_name: "Widget Events".to_string(),
                table_engine: "MergeTree".to_string(),
                crud_api_path: Some("/widget-events".to_string()),
                partition_key: "toYYYYMM(time)".to_string(),
                primary_keys: vec!["projectId".to_string(), "time".to_string()],
                sort_keys: vec!["projectId".to_string(), "time".to_string()],
                default_sort_column: "time".to_string(),
                is_exported: true,
                columns: vec![
                    SchemaIrChColumn {
                        key: "projectId".to_string(),
                        column_type: "Object ID".to_string(),
                        clickhouse_type: "String".to_string(),
                        required: true,
                        is_tenant_id: true,
                        ..SchemaIrChColumn::default()
                    },
                    SchemaIrChColumn {
                        key: "time".to_string(),
                        column_type: "DateTime64".to_string(),
                        clickhouse_type: "DateTime64(9)".to_string(),
                        required: true,
                        ..SchemaIrChColumn::default()
                    },
                ],
                ..SchemaIrChModel::default()
            }],
        };
        doc.canonicalize()?;
        Ok(doc)
    }

    #[test]
    fn validator_catches_every_structural_and_referential_violation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let valid = minimal_valid_document()?;
        let ok = validate_document_or_err(&valid)?;
        assert_eq!(ok.postgres_tables, 1);
        assert_eq!(ok.clickhouse_tables, 1);
        assert!(!ok.matches_compiled_schema);

        // Header / metadata violations.
        let mut bad_header = valid.clone();
        bad_header.schema_version = 99;
        bad_header.postgres_count = 0;
        bad_header.clickhouse_count = 0;
        bad_header.clickhouse_exported_count = 99;
        bad_header.sha256 = "not-a-sha".to_string();
        let issues = validate_document(&bad_header)
            .err()
            .ok_or("expected validation errors")?;
        assert_eq!(issues.len(), 5);
        assert!(validate_document_or_err(&bad_header)
            .err()
            .is_some_and(|e| e.to_string().contains("schema validation failed")));

        // SHA-256 mismatch with valid hex length.
        let mut bad_sha = valid.clone();
        bad_sha.sha256 = "0".repeat(64);
        let sha_issues = validate_document(&bad_sha)
            .err()
            .ok_or("expected sha mismatch")?;
        assert!(sha_issues
            .iter()
            .any(|i| i.message.contains("sha256 mismatch")));

        // Postgres model structural and referential errors.
        let mut bad_pg = valid.clone();
        let m = &mut bad_pg.postgres_models[0];
        m.crud_api_path = Some("missing-slash".to_string());
        m.tenant_column = Some("missingTenant".to_string());
        m.slugify_column = Some("missingSlugify".to_string());
        m.save_slug_to_column = Some("missingSaveSlug".to_string());
        m.display_name_column = Some("missingDisplay".to_string());
        m.access_control_column = Some("missingAcl".to_string());
        m.primary_keys = vec!["missingPk".to_string()];
        m.columns[0].sql_type = String::new();
        m.columns[0].relation_readers = Some("invalid-readers".to_string());
        m.columns[0].server_owned = Some("invalid-owned".to_string());
        m.columns[0].many_to_one_relation_column = Some("missingFk".to_string());
        m.relations.push(SchemaIrPgRelation {
            property_name: "name".to_string(),
            relation_type: "bogus".to_string(),
            target_table: "DoesNotExist".to_string(),
            join_column: Some("missingJoin".to_string()),
            ..SchemaIrPgRelation::default()
        });
        m.indexes.push(SchemaIrPgIndex {
            name: Some("idx_empty".to_string()),
            columns: vec![],
            unique: false,
            where_clause: None,
            synchronize: true,
        });
        m.indexes.push(SchemaIrPgIndex {
            name: Some("idx_missing".to_string()),
            columns: vec!["ghost".to_string()],
            unique: false,
            where_clause: None,
            synchronize: true,
        });
        bad_pg.recompute_metadata()?;
        let pg_issues = validate_document(&bad_pg)
            .err()
            .ok_or("expected pg validation issues")?;
        for expected in [
            "must start with '/'",
            "tenantColumn",
            "slugifyColumn",
            "saveSlugToColumn",
            "displayNameColumn",
            "accessControlColumn",
            "primaryKey",
            "empty sqlType",
            "invalid relationReaders",
            "invalid serverOwned",
            "missing manyToOneRelationColumn",
            "both a column and a relation",
            "invalid relationType",
            "unknown targetTable",
            "missing joinColumn",
            "declares no columns",
            "missing column or relation",
        ] {
            assert!(
                pg_issues.iter().any(|i| i.message.contains(expected)),
                "missing expected pg issue {expected:?} in {pg_issues:?}"
            );
        }

        // ClickHouse model structural errors.
        let mut bad_ch = valid.clone();
        let ch = &mut bad_ch.clickhouse_models[0];
        ch.table_engine = "Memory".to_string();
        ch.crud_api_path = Some("no-slash".to_string());
        ch.columns[0].required = false;
        ch.primary_keys.push("missingPk".to_string());
        ch.sort_keys.push("missingSort".to_string());
        ch.default_sort_column = "missingDefault".to_string();
        bad_ch.recompute_metadata()?;
        let ch_issues = validate_document(&bad_ch)
            .err()
            .ok_or("expected ch validation issues")?;
        for expected in [
            "invalid ClickHouse tableEngine",
            "must start with '/'",
            "must have required=true",
            "primaryKey \"missingPk\"",
            "sortKey \"missingSort\"",
            "defaultSortColumn",
        ] {
            assert!(
                ch_issues.iter().any(|i| i.message.contains(expected)),
                "missing expected ch issue {expected:?} in {ch_issues:?}"
            );
        }

        // Duplicate table / class / CRUD paths across models.
        let mut dup = valid.clone();
        let mut pg2 = dup.postgres_models[0].clone();
        pg2.class_name = "WIDGET".to_string();
        dup.postgres_models.push(pg2);
        let mut ch2 = dup.clickhouse_models[0].clone();
        ch2.class_name = "WIDGETEVENT".to_string();
        dup.clickhouse_models.push(ch2);
        dup.recompute_metadata()?;
        let dup_issues = validate_document(&dup)
            .err()
            .ok_or("expected duplicate issues")?;
        assert!(dup_issues
            .iter()
            .any(|i| i.message.contains("duplicate Postgres tableName")));
        assert!(dup_issues
            .iter()
            .any(|i| i.message.contains("collides case-insensitively")));
        assert!(dup_issues
            .iter()
            .any(|i| i.message.contains("duplicate Postgres crudApiPath")));
        assert!(dup_issues
            .iter()
            .any(|i| i.message.contains("duplicate ClickHouse tableName")));
        assert!(dup_issues
            .iter()
            .any(|i| i.message.contains("duplicate ClickHouse crudApiPath")));

        // Invalid layout when packing a directory missing postgres/ and clickhouse/.
        let empty = tempfile::tempdir()?;
        assert!(matches!(
            SchemaIrDocument::pack_from_directory(empty.path()),
            Err(SchemaIrError::InvalidLayout { .. })
        ));

        Ok(())
    }

    #[test]
    fn every_clickhouse_column_type_matches_baseline_schema_sql(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Parse every table's columns from rust/crates/ou-db-ch/baseline/schema.sql (#13844).
        let sql_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../ou-db-ch/baseline/schema.sql");
        let sql = std::fs::read_to_string(&sql_path)?;
        let mut baseline: HashMap<String, HashMap<String, String>> = HashMap::new();
        let mut current_table: Option<String> = None;
        for raw_line in sql.lines() {
            let line = raw_line.trim();
            if let Some(rest) = line.strip_prefix("CREATE TABLE __OU_DATABASE__.") {
                let table_name = rest
                    .split(|c: char| c.is_whitespace() || c == '(')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                current_table = Some(table_name);
                continue;
            }
            if line.starts_with("ENGINE") || line == ")" {
                current_table = None;
                continue;
            }
            if let Some(ref table_name) = current_table {
                let cleaned = line.trim_end_matches(',');
                if let Some(after_backtick) = cleaned.strip_prefix('`') {
                    if let Some((col_name, rest)) = after_backtick.split_once("` ") {
                        let ty = rest
                            .split(" DEFAULT ")
                            .next()
                            .unwrap_or(rest)
                            .split(" CODEC(")
                            .next()
                            .unwrap_or(rest)
                            .split(" MATERIALIZED ")
                            .next()
                            .unwrap_or(rest)
                            .split(" ALIAS ")
                            .next()
                            .unwrap_or(rest)
                            .trim()
                            .to_string();
                        baseline
                            .entry(table_name.clone())
                            .or_default()
                            .insert(col_name.to_string(), ty);
                    }
                }
            }
        }

        // Verify every ClickHouse table and column in the compiled Schema IR matches baseline SQL.
        for table in ch_tables() {
            let local_name = format!("{}Local", table.table_name);
            let sql_cols = baseline
                .get(&local_name)
                .or_else(|| baseline.get(table.table_name))
                .ok_or_else(|| {
                    format!("missing table {} in baseline/schema.sql", table.table_name)
                })?;
            for col in table.columns() {
                let expected_sql_type = sql_cols.get(col.key).ok_or_else(|| {
                    format!(
                        "missing column {}.{} in baseline/schema.sql",
                        table.table_name, col.key
                    )
                })?;
                assert_eq!(
                    col.clickhouse_type, expected_sql_type,
                    "ClickHouse type mismatch for {}.{} (columnType={:?})",
                    table.table_name, col.key, col.column_type
                );
            }
        }

        // Spot-check every previously broken TableColumnType mapping (#13844).
        let log = find_ch_table("LogItemV3").ok_or("LogItemV3")?;
        assert_eq!(
            log.find_column("attributes")
                .ok_or("attributes")?
                .clickhouse_type,
            "Map(String, String)"
        );
        assert_eq!(
            log.find_column("attributeKeys")
                .ok_or("attributeKeys")?
                .clickhouse_type,
            "Array(String)"
        );
        let span = find_ch_table("SpanItemV3").ok_or("SpanItemV3")?;
        assert_eq!(
            span.find_column("durationUnixNano")
                .ok_or("durationUnixNano")?
                .clickhouse_type,
            "Int128"
        );
        let metric = find_ch_table("MetricItemV3").ok_or("MetricItemV3")?;
        assert_eq!(
            metric.find_column("count").ok_or("count")?.clickhouse_type,
            "Nullable(Int64)"
        );
        assert_eq!(
            metric
                .find_column("bucketCounts")
                .ok_or("bucketCounts")?
                .clickhouse_type,
            "Array(Int64)"
        );
        assert_eq!(
            metric
                .find_column("explicitBounds")
                .ok_or("explicitBounds")?
                .clickhouse_type,
            "Array(Float64)"
        );

        // Verify validator rejects mis-typed ClickHouse columns.
        let mut bad = minimal_valid_document()?;
        bad.clickhouse_models[0].columns.push(SchemaIrChColumn {
            key: "attributes".to_string(),
            column_type: "Map(String, String)".to_string(),
            clickhouse_type: "String".to_string(),
            required: true,
            ..SchemaIrChColumn::default()
        });
        bad.recompute_metadata()?;
        let issues = validate_document(&bad)
            .err()
            .ok_or("expected bad ch type")?;
        assert!(issues
            .iter()
            .any(|i| i.message.contains("Map(String, String)")));
        Ok(())
    }

    #[test]
    fn schema_ir_tracks_ch_column_and_pg_relation_permissions_and_undeclared_vs_empty(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // ClickHouse column permissions (#13918).
        let logs = find_ch_table("LogItemV3").ok_or("LogItemV3")?;
        let retention = logs.find_column("retentionDate").ok_or("retentionDate")?;
        assert!(!retention.has_declared_access_control());
        assert_eq!(retention.declared_read_permissions(), None);
        assert!(retention.read_permissions().is_empty());

        let body = logs.find_column("body").ok_or("body")?;
        assert!(body.has_declared_access_control());
        assert!(body.read_permissions().contains(&"ReadTelemetryServiceLog"));
        assert_eq!(
            body.declared_read_permissions(),
            Some(body.read_permissions())
        );

        // PG relation permissions (#13918).
        let on_call_log = find_pg_table("UserOnCallLog").ok_or("UserOnCallLog")?;
        let ack_rel = on_call_log
            .relations()
            .iter()
            .find(|r| r.property_name == "acknowledgedByUser")
            .ok_or("acknowledgedByUser")?;
        assert!(ack_rel.has_declared_access_control());
        assert_eq!(ack_rel.declared_read_permissions(), Some(&[][..]));
        assert!(ack_rel.read_permissions().is_empty());

        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let project_rel = incident
            .relations()
            .iter()
            .find(|r| r.property_name == "project")
            .ok_or("Incident.project")?;
        assert!(project_rel.has_declared_access_control());
        assert!(project_rel
            .read_permissions()
            .contains(&"ReadProjectIncident"));

        // PG column undeclared vs declared empty (#13918).
        let rule = find_pg_table("AIPostmortemRule").ok_or("AIPostmortemRule")?;
        let criteria = rule.find_column("criteria").ok_or("criteria")?;
        assert!(!criteria.has_declared_access_control());
        assert_eq!(criteria.declared_read_permissions(), None);

        let probe = find_pg_table("Probe").ok_or("Probe")?;
        let is_global = probe.find_column("isGlobalProbe").ok_or("isGlobalProbe")?;
        assert!(is_global.has_declared_access_control());
        assert_eq!(is_global.declared_read_permissions(), Some(&[][..]));
        Ok(())
    }

    #[test]
    fn a_record_in_a_sentence_keeps_the_capitals_of_names_and_abbreviations(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (table, record) in [
            ("NetworkDevice", "network device"),
            ("OnCallDutyPolicy", "on-call policy"),
            ("ServiceLevelObjectiveBurnRateRule", "SLO burn rate rule"),
            ("IncidentSla", "incident SLA"),
            ("ApiKey", "API key"),
            (
                "KubernetesClusterOwnerTeam",
                "Kubernetes cluster team owner",
            ),
            ("VMwareVCenter", "vCenter"),
        ] {
            let table = find_pg_table(table).ok_or(table)?;
            assert_eq!(table.record_in_sentence(), record);
        }
        for table in pg_tables() {
            let record = table.record_in_sentence();
            assert!(
                record.eq_ignore_ascii_case(table.singular_name),
                "{record}: {}",
                table.singular_name
            );
        }
        Ok(())
    }

    #[test]
    fn schema_ir_preserves_permission_order_titles_and_generated_table_permissions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Declared order preserved (#13941): NetworkDevice create lists CreateNetworkDevice before NetworkAdmin.
        let device = find_pg_table("NetworkDevice").ok_or("NetworkDevice")?;
        assert_eq!(
            device.create_permissions(),
            &[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "SettingsAdmin",
                "SettingsMember",
                "CreateNetworkDevice",
                "NetworkAdmin",
                "NetworkMember",
            ]
        );
        assert_eq!(device.records_in_sentence, "network devices");

        // PermissionHelper titles carried through IR (#13941).
        assert_eq!(permission_title("ProjectOwner"), Some("Project Owner"));
        assert_eq!(
            permission_title("CreateProjectMonitor"),
            Some("Create Monitor")
        );
        assert_eq!(permission_display_title("ProjectApiKey"), "ProjectApiKey");
        assert!(permission_titles().len() >= 1800);

        // Generated const TablePermissionsDescriptor matches table descriptor.
        assert_eq!(table_permissions::MONITOR.table_name, "Monitor");
        assert_eq!(table_permissions::MONITOR.records_in_sentence, "monitors");
        assert_eq!(
            table_permissions::MONITOR.read[0],
            ("ProjectOwner", "Project Owner")
        );
        assert_eq!(
            table_permissions::MONITOR.read.last().copied(),
            Some(("ReadProjectMonitor", "Read Monitor"))
        );
        assert_eq!(
            table_permissions::MONITOR,
            find_pg_table("Monitor")
                .ok_or("Monitor")?
                .table_permissions()
        );
        Ok(())
    }

    #[test]
    fn the_fields_keep_their_titles_and_the_order_the_models_declare_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A column's and a relation's title, and the base model's columns first.
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let title = incident.find_column("title").ok_or("Incident.title")?;
        assert_eq!(title.title, Some("Title"));
        assert_eq!(
            incident.find_column("_id").ok_or("_id")?.description,
            Some("ID of this object")
        );
        let order = incident.field_order();
        assert_eq!(&order[..3], &["_id", "createdAt", "updatedAt"]);
        let position = |name: &str| order.iter().position(|field| *field == name);
        assert!(position("project") < position("projectId"));
        assert!(position("title") < position("description"));
        let names = incident.columns().len() + incident.relations().len();
        assert_eq!(order.len(), names);

        // A column the API reference leaves out.
        let project = find_pg_table("Project").ok_or("Project")?;
        assert!(
            project
                .find_column("utmSource")
                .ok_or("Project.utmSource")?
                .hide_column_in_documentation
        );
        assert!(
            !project
                .find_column("name")
                .ok_or("name")?
                .hide_column_in_documentation
        );

        // ClickHouse columns keep their titles and the order they are declared in.
        let logs = find_ch_table("LogItemV3").ok_or("LogItemV3")?;
        assert_eq!(logs.column_order().len(), logs.columns().len());
        assert_eq!(logs.column_order().first(), Some(&"projectId"));
        assert_eq!(
            logs.find_column("projectId").ok_or("projectId")?.title,
            Some("Project ID")
        );
        Ok(())
    }

    #[test]
    fn a_field_order_is_kept_to_the_models_own_fields() -> Result<(), Box<dyn std::error::Error>> {
        let mut doc = minimal_valid_document()?;
        // Recorded with a name the model no longer has, one twice, and one left out.
        doc.postgres_models[0].field_order = ["slug", "gone", "_id", "slug", "labels", "name"]
            .map(String::from)
            .to_vec();
        let mut unordered = doc.clone();
        let issues = validate_document(&unordered)
            .err()
            .ok_or("expected fieldOrder issues")?;
        let messages: Vec<&str> = issues.iter().map(|i| i.message.as_str()).collect();
        assert!(messages
            .contains(&"fieldOrder names \"gone\", which is neither a column nor a relation"));
        assert!(messages.contains(&"fieldOrder names \"slug\" twice"));
        assert!(messages.contains(&"fieldOrder leaves out \"projectId\""));

        unordered.canonicalize()?;
        assert_eq!(
            unordered.postgres_models[0].field_order,
            ["slug", "_id", "labels", "name", "projectId"].map(String::from)
        );
        validate_document_or_err(&unordered)?;

        // An order never recorded stays empty, and is valid.
        doc.postgres_models[0].field_order.clear();
        doc.canonicalize()?;
        assert!(doc.postgres_models[0].field_order.is_empty());
        validate_document_or_err(&doc)?;

        // A relation's column is one of the model's.
        doc.postgres_models[0].relations[0].many_to_one_relation_column =
            Some("labelId".to_string());
        doc.canonicalize()?;
        let issues = validate_document(&doc)
            .err()
            .ok_or("expected a relation column issue")?;
        let messages: Vec<&str> = issues.iter().map(|i| i.message.as_str()).collect();
        assert_eq!(
            messages,
            ["relation \"labels\" names \"labelId\" as its column, which the model does not have"]
        );
        doc.postgres_models[0].relations[0].many_to_one_relation_column =
            Some("projectId".to_string());
        doc.canonicalize()?;
        validate_document_or_err(&doc)?;
        Ok(())
    }

    /// What a create need not give, and the column a relation names, are kept from the models.
    #[test]
    fn create_defaults_and_relation_columns_are_kept() -> Result<(), Box<dyn std::error::Error>> {
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        // The database fills in the first state; nothing gives the severity.
        assert!(
            incident
                .find_column("currentIncidentStateId")
                .ok_or("currentIncidentStateId")?
                .default_on_create
        );
        assert!(
            !incident
                .find_column("incidentSeverityId")
                .ok_or("incidentSeverityId")?
                .default_on_create
        );
        let relation = |table: &str, property: &str| {
            find_pg_table(table)
                .and_then(|t| t.relations().iter().find(|r| r.property_name == property))
        };
        assert_eq!(
            relation("Incident", "project")
                .ok_or("Incident.project")?
                .many_to_one_relation_column,
            Some("projectId")
        );
        // A global AI agent's project names no column of its own.
        assert_eq!(
            relation("AIAgent", "project")
                .ok_or("AIAgent.project")?
                .many_to_one_relation_column,
            None
        );
        // The many-to-many relations a create must give.
        assert!(
            relation("NetworkDeviceLinkRule", "childDeviceLabels")
                .ok_or("rule")?
                .required
        );
        assert!(
            !relation("Incident", "monitors")
                .ok_or("Incident.monitors")?
                .required
        );
        Ok(())
    }

    #[test]
    fn pg_fields_required_on_create_matches_node_model_schema_rules(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let req_of = |table_name: &str| -> Result<Vec<&'static str>, String> {
            let table = find_pg_table(table_name).ok_or_else(|| format!("missing {table_name}"))?;
            Ok(pg_fields_required_on_create(table))
        };

        // DetectionRule.isEnabled has default_on_create -> not required; name is required.
        let det = req_of("DetectionRule")?;
        assert!(det.contains(&"name"));
        assert!(!det.contains(&"isEnabled"));

        // Monitor: name & monitorType required; defaults, slug, projectId, server-defaulted state omitted.
        let mon = req_of("Monitor")?;
        assert!(mon.contains(&"name"));
        assert!(mon.contains(&"monitorType"));
        for omitted in [
            "_id",
            "projectId",
            "slug",
            "isArchived",
            "disableActiveMonitoring",
            "currentMonitorStatusId",
        ] {
            assert!(!mon.contains(&omitted), "Monitor must omit {omitted}");
        }

        // Columns with a DB @Column default but NO @TableColumn default (`default_on_create == false`):
        // Node's ModelSchema requires them.
        assert!(req_of("LogDropFilter")?.contains(&"action"));
        assert!(req_of("TraceDropFilter")?.contains(&"action"));
        assert!(req_of("AIAgentTaskPullRequest")?.contains(&"pullRequestState"));
        assert!(req_of("InventoryItemRelationship")?.contains(&"source"));

        // JSON / File / Buffer columns are z.any() in Node's ModelSchema -> optional.
        let log_view = req_of("LogSavedView")?;
        assert!(log_view.contains(&"name"));
        assert!(!log_view.contains(&"columns"));
        assert!(!log_view.contains(&"query"));
        assert!(!req_of("Dashboard")?.contains(&"dashboardViewConfig"));
        assert!(!req_of("File")?.contains(&"file"));

        // Required many-to-many relations are included.
        assert!(req_of("WorkspaceUserGroup")?.contains(&"onCallDutyPolicySchedules"));
        let link_rule = req_of("NetworkDeviceLinkRule")?;
        assert!(link_rule.contains(&"childDeviceLabels"));
        assert!(link_rule.contains(&"parentDeviceLabels"));

        // Non-creatable tables return empty.
        assert!(req_of("User")?.is_empty());

        // Global invariants across every PostgreSQL table.
        for table in pg_tables() {
            for field_name in pg_fields_required_on_create(table) {
                assert_ne!(field_name, "projectId");
                assert!(!BASE_AUTO_COLUMNS.contains(&field_name));
                if let Some(col) = table.find_column(field_name) {
                    assert!(col.required);
                    assert!(!col.default_on_create);
                    assert!(!col.hide_column_in_documentation);
                    assert_ne!(col.server_owned, Some("always"));
                    assert!(!matches!(
                        col.column_type,
                        Some("Slug" | "JSON" | "File" | "Buffer")
                    ));
                } else {
                    let rel = table
                        .relations()
                        .iter()
                        .find(|r| r.property_name == field_name)
                        .ok_or_else(|| {
                            format!(
                                "{}.{field_name} not found as column or relation",
                                table.table_name
                            )
                        })?;
                    assert_eq!(rel.relation_type, "many-to-many");
                    assert!(rel.required);
                    assert!(!rel.read_only);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn rule_emptied_limits_column_has_no_effective_create_or_update_permissions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut checked = 0usize;
        for table in pg_tables() {
            if let Some(col) = table.find_column(RULE_EMPTIED_LIMITS_COLUMN) {
                if is_rule_model(table) {
                    assert!(effective_pg_column_create_permissions(table, col).is_empty());
                    assert!(effective_pg_column_update_permissions(table, col).is_empty());
                    checked += 1;
                }
            }
        }
        assert!(
            checked > 0,
            "expected at least one rule model with emptiedLimits"
        );
        Ok(())
    }
}

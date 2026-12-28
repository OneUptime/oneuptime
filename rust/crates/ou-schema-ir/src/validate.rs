//! Schema IR invariant validation (`#13762`).
//!
//! Ensures any hand-edited or generated `SchemaIrDocument` satisfies every structural,
//! referential, and integrity invariant required by `ou-schema-ir`, `ou-db-pg`, `ou-db-ch`,
//! `ou-base-api`, `ou-analytics-api`, and `ou-codegen`.

use crate::document::{
    SchemaIrChModel, SchemaIrDocument, SchemaIrError, SchemaIrPgColumn, SchemaIrPgModel,
    CANONICAL_SCHEMA_VERSION,
};
use crate::{
    find_pg_table, AFTER_CREATE_COLUMNS_AN_UPDATE_SETS, CH_TABLES, PG_TABLES, SCHEMA_IR_SHA256,
    SCHEMA_IR_VERSION,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// A single validation issue discovered in a Schema IR document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaValidationIssue {
    /// Subject of the error (e.g. `"document"`, `"pg:Incident"`, `"ch:LogItemV3"`).
    pub subject: String,
    /// Human-readable description of what failed.
    pub message: String,
}

impl SchemaValidationIssue {
    fn new(subject: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for SchemaValidationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.subject, self.message)
    }
}

/// Summary produced when a Schema IR document passes all validation checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaValidationReport {
    /// Format version validated.
    pub schema_version: u32,
    /// Verified canonical SHA-256 hex digest.
    pub sha256: String,
    /// Number of PostgreSQL tables validated.
    pub postgres_tables: usize,
    /// Total PostgreSQL columns validated.
    pub postgres_columns: usize,
    /// Total PostgreSQL relations validated.
    pub postgres_relations: usize,
    /// Total PostgreSQL indexes validated.
    pub postgres_indexes: usize,
    /// Number of ClickHouse tables validated.
    pub clickhouse_tables: usize,
    /// Number of exported ClickHouse tables validated.
    pub clickhouse_exported_tables: usize,
    /// Total ClickHouse columns validated.
    pub clickhouse_columns: usize,
    /// Whether the validated document matches the compiled `ou-schema-ir` crate's SHA-256.
    pub matches_compiled_schema: bool,
}

/// Allowed `relationType` values for PostgreSQL relations.
const VALID_RELATION_TYPES: &[&str] = &["many-to-one", "many-to-many", "one-to-many", "one-to-one"];

/// Allowed `relationReaders` values for PostgreSQL columns.
const VALID_RELATION_READERS: &[&str] = &["every-reader-of-the-relation", "column-readers"];

/// Allowed `serverOwned` values for PostgreSQL columns.
const VALID_SERVER_OWNED: &[&str] = &["always", "after-create", "shared", "once-true"];

/// Allowed ClickHouse `tableEngine` values.
const VALID_CH_ENGINES: &[&str] = &["MergeTree", "ReplacingMergeTree", "AggregatingMergeTree"];

/// Allowed `tableBillingAccessControl` plan names (`PlanType`).
const VALID_BILLING_PLANS: &[&str] = &["Free", "Growth", "Scale", "Enterprise"];

/// Returns the expected ClickHouse base DDL type for a logical `TableColumnType` value
/// (`packages/Common/Types/AnalyticsDatabase/TableColumnType.ts`), matching `ou-db-ch/baseline/schema.sql`.
pub fn expected_clickhouse_base_type(column_type: &str) -> Option<&'static str> {
    match column_type {
        "Text" | "Object ID" | "JSON" | "JSON Array" | "IP" | "Port" => Some("String"),
        "Boolean" => Some("Bool"),
        "Number" => Some("Int32"),
        "Big Number" => Some("Int64"),
        "Long Number" => Some("Int128"),
        "UInt8" => Some("UInt8"),
        "UInt64" => Some("UInt64"),
        "Decimal" => Some("Float64"),
        "Date" => Some("DateTime"),
        "DateTime64" => Some("DateTime64(9)"),
        "Array of Text" => Some("Array(String)"),
        "Array of Numbers" => Some("Array(Int32)"),
        "Array of Big Numbers" => Some("Array(Int64)"),
        "Array of Decimals" => Some("Array(Float64)"),
        "Map(String, String)" => Some("Map(String, String)"),
        _ => None,
    }
}

/// Validates that a ClickHouse column's `clickhouse_type` matches its logical `column_type`,
/// `required`, and `is_low_cardinality` flags.
fn validate_clickhouse_column_type(
    column_type: &str,
    clickhouse_type: &str,
    required: bool,
    is_low_cardinality: bool,
) -> Result<(), String> {
    if column_type == "AggregateFunction" {
        if clickhouse_type.starts_with("AggregateFunction(") && clickhouse_type.ends_with(')') {
            return Ok(());
        }
        return Err(format!(
            "columnType \"AggregateFunction\" must have clickhouseType AggregateFunction(...), found {clickhouse_type:?}"
        ));
    }

    let Some(base) = expected_clickhouse_base_type(column_type) else {
        return Err(format!("unknown ClickHouse columnType {column_type:?}"));
    };

    if let Some(inner) = clickhouse_type
        .strip_prefix("SimpleAggregateFunction(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        if let Some((_, arg_type)) = inner.split_once(", ") {
            if arg_type == base {
                return Ok(());
            }
        }
        return Err(format!(
            "SimpleAggregateFunction clickhouseType {clickhouse_type:?} does not match base type {base:?} for columnType {column_type:?}"
        ));
    }

    let is_composite = base.starts_with("Array(") || base.starts_with("Map(");
    let expected = if !required && !is_composite {
        if is_low_cardinality {
            format!("LowCardinality(Nullable({base}))")
        } else {
            format!("Nullable({base})")
        }
    } else if is_low_cardinality {
        format!("LowCardinality({base})")
    } else {
        base.to_string()
    };

    if clickhouse_type != expected {
        return Err(format!(
            "clickhouseType {clickhouse_type:?} does not match expected {expected:?} for columnType {column_type:?} (required={required}, isLowCardinality={is_low_cardinality})"
        ));
    }

    Ok(())
}

/// Validates every structural, referential, and fingerprint invariant of `doc`.
///
/// Returns a [`SchemaValidationReport`] on success or every discovered [`SchemaValidationIssue`]
/// on failure.
pub fn validate_document(
    doc: &SchemaIrDocument,
) -> Result<SchemaValidationReport, Vec<SchemaValidationIssue>> {
    let mut issues: Vec<SchemaValidationIssue> = Vec::new();

    if doc.schema_version != CANONICAL_SCHEMA_VERSION {
        issues.push(SchemaValidationIssue::new(
            "document",
            format!(
                "unsupported schemaVersion {} (expected {CANONICAL_SCHEMA_VERSION})",
                doc.schema_version
            ),
        ));
    }

    if doc.postgres_count != doc.postgres_models.len() {
        issues.push(SchemaValidationIssue::new(
            "document",
            format!(
                "postgresCount is {} but postgresModels has {} entries",
                doc.postgres_count,
                doc.postgres_models.len()
            ),
        ));
    }
    if doc.clickhouse_count != doc.clickhouse_models.len() {
        issues.push(SchemaValidationIssue::new(
            "document",
            format!(
                "clickhouseCount is {} but clickhouseModels has {} entries",
                doc.clickhouse_count,
                doc.clickhouse_models.len()
            ),
        ));
    }
    let actual_ch_exported = doc
        .clickhouse_models
        .iter()
        .filter(|m| m.is_exported)
        .count();
    if doc.clickhouse_exported_count != actual_ch_exported {
        issues.push(SchemaValidationIssue::new(
            "document",
            format!(
                "clickhouseExportedCount is {} but {} ClickHouse models have isExported=true",
                doc.clickhouse_exported_count, actual_ch_exported
            ),
        ));
    }

    if doc.sha256.len() != 64 || !doc.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        issues.push(SchemaValidationIssue::new(
            "document",
            format!("sha256 {:?} is not a 64-character hex digest", doc.sha256),
        ));
    } else {
        match doc.compute_sha256() {
            Ok(computed) if computed != doc.sha256 => {
                issues.push(SchemaValidationIssue::new(
                    "document",
                    format!(
                        "sha256 mismatch: header says {}, computed {}",
                        doc.sha256, computed
                    ),
                ));
            }
            Err(err) => {
                issues.push(SchemaValidationIssue::new(
                    "document",
                    format!("could not compute sha256: {err}"),
                ));
            }
            Ok(_) => {}
        }
    }

    let pg_table_names: BTreeSet<&str> = doc
        .postgres_models
        .iter()
        .map(|m| m.table_name.as_str())
        .collect();

    let (pg_columns_total, pg_relations_total, pg_indexes_total) =
        validate_postgres_models(&doc.postgres_models, &pg_table_names, &mut issues);
    let ch_columns_total = validate_clickhouse_models(&doc.clickhouse_models, &mut issues);

    for (perm, title) in &doc.permission_titles {
        if perm.trim().is_empty() || title.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                "document",
                format!("permissionTitles entry ({perm:?}, {title:?}) must have non-empty key and title"),
            ));
        }
    }

    if !issues.is_empty() {
        return Err(issues);
    }

    let matches_compiled_schema =
        doc.schema_version == SCHEMA_IR_VERSION && doc.sha256 == SCHEMA_IR_SHA256;

    Ok(SchemaValidationReport {
        schema_version: doc.schema_version,
        sha256: doc.sha256.clone(),
        postgres_tables: doc.postgres_models.len(),
        postgres_columns: pg_columns_total,
        postgres_relations: pg_relations_total,
        postgres_indexes: pg_indexes_total,
        clickhouse_tables: doc.clickhouse_models.len(),
        clickhouse_exported_tables: actual_ch_exported,
        clickhouse_columns: ch_columns_total,
        matches_compiled_schema,
    })
}

fn validate_postgres_models(
    models: &[SchemaIrPgModel],
    pg_table_names: &BTreeSet<&str>,
    issues: &mut Vec<SchemaValidationIssue>,
) -> (usize, usize, usize) {
    let mut seen_pg_tables: BTreeSet<&str> = BTreeSet::new();
    let mut seen_pg_classes: BTreeSet<&str> = BTreeSet::new();
    let mut seen_pg_classes_lower: BTreeMap<String, &str> = BTreeMap::new();
    let mut seen_pg_cruds: BTreeMap<&str, &str> = BTreeMap::new();

    let mut pg_columns_total = 0usize;
    let mut pg_relations_total = 0usize;
    let mut pg_indexes_total = 0usize;

    for model in models {
        let subject = format!("pg:{}", model.table_name);
        if model.table_name.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                "pg:<empty>",
                "tableName must not be empty",
            ));
        } else if !seen_pg_tables.insert(model.table_name.as_str()) {
            issues.push(SchemaValidationIssue::new(
                &subject,
                format!("duplicate Postgres tableName {:?}", model.table_name),
            ));
        }

        if model.class_name.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                &subject,
                "className must not be empty",
            ));
        } else {
            if !seen_pg_classes.insert(model.class_name.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("duplicate Postgres className {:?}", model.class_name),
                ));
            }
            let lower = model.class_name.to_ascii_lowercase();
            if let Some(prev) = seen_pg_classes_lower.insert(lower, model.class_name.as_str()) {
                if prev != model.class_name {
                    issues.push(SchemaValidationIssue::new(
                        &subject,
                        format!(
                            "Postgres className {:?} collides case-insensitively with {:?}",
                            model.class_name, prev
                        ),
                    ));
                }
            }
        }

        if model.singular_name.trim().is_empty() || model.plural_name.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                &subject,
                "singularName and pluralName must not be empty",
            ));
        }

        if let Some(ref crud) = model.crud_api_path {
            if !crud.starts_with('/') {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("crudApiPath {crud:?} must start with '/'"),
                ));
            }
            if let Some(prev) = seen_pg_cruds.insert(crud.as_str(), model.table_name.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("duplicate Postgres crudApiPath {crud:?} (also on {prev:?})"),
                ));
            }
        }

        let has_total_items_by_decorator = model.decorators.iter().any(|d| d == "TotalItemsBy");
        match (&model.total_items_by, has_total_items_by_decorator) {
            (None, true) => {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    "decorators lists TotalItemsBy but totalItemsBy metadata is missing",
                ));
            }
            (Some(tib), has_dec) => {
                if !has_dec {
                    issues.push(SchemaValidationIssue::new(
                        &subject,
                        "totalItemsBy metadata is set without TotalItemsBy in decorators",
                    ));
                }
                if tib.column.trim().is_empty()
                    || !model.columns.iter().any(|c| c.name == tib.column)
                {
                    issues.push(SchemaValidationIssue::new(
                        &subject,
                        format!(
                            "totalItemsBy column {:?} does not match any column on {}",
                            tib.column, model.table_name
                        ),
                    ));
                }
                if tib.max_count == 0 {
                    issues.push(SchemaValidationIssue::new(
                        &subject,
                        "totalItemsBy maxCount must be greater than zero",
                    ));
                }
                if tib.error_message.trim().is_empty() {
                    issues.push(SchemaValidationIssue::new(
                        &subject,
                        "totalItemsBy errorMessage must not be empty",
                    ));
                }
            }
            (None, false) => {}
        }

        let (cols, rels, idxs) =
            validate_postgres_model_fields(model, &subject, pg_table_names, issues);
        pg_columns_total += cols;
        pg_relations_total += rels;
        pg_indexes_total += idxs;
    }

    (pg_columns_total, pg_relations_total, pg_indexes_total)
}

/// What is wrong with the default `col` tells the API's documentation, if anything. The Terraform
/// and Crossplane providers send it for every record that names no other, so it has to be what a
/// create that leaves the column out gets.
fn documented_default_fault(model: &SchemaIrPgModel, col: &SchemaIrPgColumn) -> Option<String> {
    let told = col.documented_default.as_deref()?;
    let name = &col.name;
    let Ok(value) = serde_json::from_str::<Value>(told) else {
        return Some(format!(
            "column {name:?} has a documentedDefault that is not JSON: {told:?}"
        ));
    };
    if model
        .list_order
        .as_ref()
        .is_some_and(|list| list.column == *name)
    {
        return Some(format!(
            "column {name:?} is a record's place in its list: a new record goes to the end of it, so it has no documentedDefault"
        ));
    }
    if !col.default_on_create {
        return Some(format!(
            "column {name:?} has a documentedDefault without defaultOnCreate"
        ));
    }
    let is_of_its_type = match col.column_type.as_deref().unwrap_or_default() {
        "Boolean" => value.is_boolean(),
        "Number"
        | "Positive Number"
        | "Small Number"
        | "Small Positive Number"
        | "Big Number"
        | "Big Positive Number" => value.is_number(),
        "Text" | "Long Text" | "Very Long Text" => value.is_string(),
        _ => !value.is_null(),
    };
    if !is_of_its_type {
        return Some(format!(
            "column {name:?} has a documentedDefault {told} that its columnType does not hold"
        ));
    }
    let stored = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string);
    col.default_value
        .as_ref()
        .filter(|default| default.as_str() != "<fn>" && **default != stored)
        .map(|default| {
            format!("column {name:?} has the documentedDefault {told}, but the defaultValue {default:?}")
        })
}

fn validate_postgres_model_fields(
    model: &SchemaIrPgModel,
    subject: &str,
    pg_table_names: &BTreeSet<&str>,
    issues: &mut Vec<SchemaValidationIssue>,
) -> (usize, usize, usize) {
    if model.columns.is_empty() {
        issues.push(SchemaValidationIssue::new(
            subject,
            "Postgres model must declare at least one column",
        ));
    }

    let mut col_names: BTreeSet<&str> = BTreeSet::new();
    for col in &model.columns {
        if col.name.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                subject,
                "column name must not be empty",
            ));
        } else if !col_names.insert(col.name.as_str()) {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!("duplicate column {:?}", col.name),
            ));
        }
        if col.sql_type.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!("column {:?} has empty sqlType", col.name),
            ));
        }
        if let Some(ref readers) = col.relation_readers {
            if !VALID_RELATION_READERS.contains(&readers.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!(
                        "column {:?} has invalid relationReaders {readers:?}",
                        col.name
                    ),
                ));
            }
        }
        if let Some(ref owned) = col.server_owned {
            if !VALID_SERVER_OWNED.contains(&owned.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!("column {:?} has invalid serverOwned {owned:?}", col.name),
                ));
            }
        }
        if let Some(fault) = documented_default_fault(model, col) {
            issues.push(SchemaValidationIssue::new(subject, fault));
        }
    }

    for col in &model.columns {
        if let Some(ref fk) = col.many_to_one_relation_column {
            if !col_names.contains(fk.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!(
                        "column {:?} references missing manyToOneRelationColumn {fk:?}",
                        col.name
                    ),
                ));
            }
        }
    }

    let mut rel_names: BTreeSet<&str> = BTreeSet::new();
    for rel in &model.relations {
        if rel.property_name.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                subject,
                "relation propertyName must not be empty",
            ));
        } else if !rel_names.insert(rel.property_name.as_str()) {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!("duplicate relation {:?}", rel.property_name),
            ));
        }
        if col_names.contains(rel.property_name.as_str()) {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!(
                    "property {:?} is declared as both a column and a relation",
                    rel.property_name
                ),
            ));
        }
        if !VALID_RELATION_TYPES.contains(&rel.relation_type.as_str()) {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!(
                    "relation {:?} has invalid relationType {:?}",
                    rel.property_name, rel.relation_type
                ),
            ));
        }
        if !pg_table_names.contains(rel.target_table.as_str()) {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!(
                    "relation {:?} points to unknown targetTable {:?}",
                    rel.property_name, rel.target_table
                ),
            ));
        }
        if let Some(ref jc) = rel.join_column {
            if !col_names.contains(jc.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!(
                        "relation {:?} references missing joinColumn {jc:?}",
                        rel.property_name
                    ),
                ));
            }
        }
        if let Some(column) = &rel.many_to_one_relation_column {
            if !col_names.contains(column.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!(
                        "relation {:?} names {column:?} as its column, which the model does not have",
                        rel.property_name
                    ),
                ));
            }
        }
    }

    if model.primary_keys.is_empty() {
        issues.push(SchemaValidationIssue::new(
            subject,
            "Postgres model must declare at least one primary key",
        ));
    }
    for pk in &model.primary_keys {
        if !col_names.contains(pk.as_str()) {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!("primaryKey {pk:?} is not a column on the table"),
            ));
        }
    }

    for (field_name, col_ref) in [
        ("tenantColumn", model.tenant_column.as_deref()),
        ("slugifyColumn", model.slugify_column.as_deref()),
        ("saveSlugToColumn", model.save_slug_to_column.as_deref()),
        ("displayNameColumn", model.display_name_column.as_deref()),
    ] {
        if let Some(col_name) = col_ref {
            if !col_names.contains(col_name) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!("{field_name} {col_name:?} is not a column on the table"),
                ));
            }
        }
    }

    if let Some(ref acl_col) = model.access_control_column {
        if !col_names.contains(acl_col.as_str()) && !rel_names.contains(acl_col.as_str()) {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!("accessControlColumn {acl_col:?} is neither a column nor a relation"),
            ));
        }
    }

    for idx in &model.indexes {
        if idx.columns.is_empty() {
            issues.push(SchemaValidationIssue::new(
                subject,
                format!("index {:?} declares no columns", idx.name),
            ));
        }
        for col in &idx.columns {
            if !col_names.contains(col.as_str()) && !rel_names.contains(col.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!(
                        "index {:?} references missing column or relation {col:?}",
                        idx.name
                    ),
                ));
            }
        }
    }

    if !model.field_order.is_empty() {
        let mut ordered: BTreeSet<&str> = BTreeSet::new();
        for name in &model.field_order {
            if !col_names.contains(name.as_str()) && !rel_names.contains(name.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!("fieldOrder names {name:?}, which is neither a column nor a relation"),
                ));
            } else if !ordered.insert(name.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!("fieldOrder names {name:?} twice"),
                ));
            }
        }
        for name in col_names.iter().chain(rel_names.iter()) {
            if !ordered.contains(name) {
                issues.push(SchemaValidationIssue::new(
                    subject,
                    format!("fieldOrder leaves out {name:?}"),
                ));
            }
        }
    }

    (
        model.columns.len(),
        model.relations.len(),
        model.indexes.len(),
    )
}

fn validate_clickhouse_models(
    models: &[SchemaIrChModel],
    issues: &mut Vec<SchemaValidationIssue>,
) -> usize {
    let mut seen_ch_tables: BTreeSet<&str> = BTreeSet::new();
    let mut seen_ch_classes: BTreeSet<&str> = BTreeSet::new();
    let mut seen_ch_classes_lower: BTreeMap<String, &str> = BTreeMap::new();
    let mut seen_ch_cruds: BTreeMap<&str, &str> = BTreeMap::new();
    let mut ch_columns_total = 0usize;

    for model in models {
        let subject = format!("ch:{}", model.table_name);
        if model.table_name.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                "ch:<empty>",
                "tableName must not be empty",
            ));
        } else if !seen_ch_tables.insert(model.table_name.as_str()) {
            issues.push(SchemaValidationIssue::new(
                &subject,
                format!("duplicate ClickHouse tableName {:?}", model.table_name),
            ));
        }

        if model.class_name.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                &subject,
                "className must not be empty",
            ));
        } else {
            if !seen_ch_classes.insert(model.class_name.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("duplicate ClickHouse className {:?}", model.class_name),
                ));
            }
            let lower = model.class_name.to_ascii_lowercase();
            if let Some(prev) = seen_ch_classes_lower.insert(lower, model.class_name.as_str()) {
                if prev != model.class_name {
                    issues.push(SchemaValidationIssue::new(
                        &subject,
                        format!(
                            "ClickHouse className {:?} collides case-insensitively with {:?}",
                            model.class_name, prev
                        ),
                    ));
                }
            }
        }

        if model.singular_name.trim().is_empty() || model.plural_name.trim().is_empty() {
            issues.push(SchemaValidationIssue::new(
                &subject,
                "singularName and pluralName must not be empty",
            ));
        }

        if !VALID_CH_ENGINES.contains(&model.table_engine.as_str()) {
            issues.push(SchemaValidationIssue::new(
                &subject,
                format!("invalid ClickHouse tableEngine {:?}", model.table_engine),
            ));
        }

        if let Some(ref crud) = model.crud_api_path {
            if !crud.starts_with('/') {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("crudApiPath {crud:?} must start with '/'"),
                ));
            }
            if let Some(prev) = seen_ch_cruds.insert(crud.as_str(), model.table_name.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("duplicate ClickHouse crudApiPath {crud:?} (also on {prev:?})"),
                ));
            }
        }

        if model.columns.is_empty() {
            issues.push(SchemaValidationIssue::new(
                &subject,
                "ClickHouse model must declare at least one column",
            ));
        }

        let mut col_required: BTreeMap<&str, bool> = BTreeMap::new();
        for col in &model.columns {
            ch_columns_total += 1;
            if col.key.trim().is_empty() {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    "ClickHouse column key must not be empty",
                ));
            } else if col_required
                .insert(col.key.as_str(), col.required)
                .is_some()
            {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("duplicate ClickHouse column {:?}", col.key),
                ));
            }
            if col.column_type.trim().is_empty() || col.clickhouse_type.trim().is_empty() {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!(
                        "column {:?} must have non-empty columnType and clickhouseType",
                        col.key
                    ),
                ));
            } else if let Err(reason) = validate_clickhouse_column_type(
                &col.column_type,
                &col.clickhouse_type,
                col.required,
                col.is_low_cardinality,
            ) {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("column {:?}: {reason}", col.key),
                ));
            }
            if let Some(told) = &col.documented_default {
                if serde_json::from_str::<Value>(told).is_err() {
                    issues.push(SchemaValidationIssue::new(
                        &subject,
                        format!(
                            "column {:?} has a documentedDefault that is not JSON: {told:?}",
                            col.key
                        ),
                    ));
                }
            }
        }

        if model.primary_keys.is_empty() {
            issues.push(SchemaValidationIssue::new(
                &subject,
                "ClickHouse model must declare at least one primaryKey",
            ));
        }
        for pk in &model.primary_keys {
            match col_required.get(pk.as_str()) {
                None => issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("primaryKey {pk:?} is not a column on the table"),
                )),
                Some(false) => issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("primaryKey {pk:?} must have required=true"),
                )),
                Some(true) => {}
            }
        }

        for sk in &model.sort_keys {
            if !col_required.contains_key(sk.as_str()) {
                issues.push(SchemaValidationIssue::new(
                    &subject,
                    format!("sortKey {sk:?} is not a column on the table"),
                ));
            }
        }

        if !col_required.contains_key(model.default_sort_column.as_str()) {
            issues.push(SchemaValidationIssue::new(
                &subject,
                format!(
                    "defaultSortColumn {:?} is not a column on the table",
                    model.default_sort_column
                ),
            ));
        }

        if let Some(ref bac) = model.table_billing_access_control {
            for (op_name, plan) in [
                ("create", &bac.create),
                ("read", &bac.read),
                ("update", &bac.update),
                ("delete", &bac.delete),
            ] {
                if let Some(plan) = plan {
                    if !VALID_BILLING_PLANS.contains(&plan.as_str()) {
                        issues.push(SchemaValidationIssue::new(
                            &subject,
                            format!(
                                "tableBillingAccessControl.{op_name} has invalid plan {plan:?}"
                            ),
                        ));
                    }
                }
            }
        }
    }

    ch_columns_total
}

/// Validates `doc` and wraps any issues into a single [`SchemaIrError::ValidationFailed`].
pub fn validate_document_or_err(
    doc: &SchemaIrDocument,
) -> Result<SchemaValidationReport, SchemaIrError> {
    validate_document(doc).map_err(|issues| {
        let details = issues
            .iter()
            .take(25)
            .map(|issue| format!("  - {issue}"))
            .collect::<Vec<_>>()
            .join("\n");
        let suffix = if issues.len() > 25 {
            format!("\n  ... and {} more", issues.len() - 25)
        } else {
            String::new()
        };
        SchemaIrError::ValidationFailed {
            count: issues.len(),
            details: format!("{details}{suffix}"),
        }
    })
}

/// Validates that the compiled static descriptor tables (`PG_TABLES`, `CH_TABLES`) satisfy basic
/// integrity invariants (sorted order, binary-search reachability, valid SHA-256).
pub fn validate_compiled_schema() -> Result<(), Vec<SchemaValidationIssue>> {
    let mut issues = Vec::new();
    if SCHEMA_IR_VERSION != CANONICAL_SCHEMA_VERSION {
        issues.push(SchemaValidationIssue::new(
            "compiled",
            format!("compiled SCHEMA_IR_VERSION is {SCHEMA_IR_VERSION}, expected {CANONICAL_SCHEMA_VERSION}"),
        ));
    }
    if SCHEMA_IR_SHA256.len() != 64 || !SCHEMA_IR_SHA256.bytes().all(|b| b.is_ascii_hexdigit()) {
        issues.push(SchemaValidationIssue::new(
            "compiled",
            format!("compiled SCHEMA_IR_SHA256 {SCHEMA_IR_SHA256:?} is not valid 64-char hex"),
        ));
    }
    if !PG_TABLES
        .windows(2)
        .all(|w| w[0].table_name < w[1].table_name)
    {
        issues.push(SchemaValidationIssue::new(
            "compiled",
            "PG_TABLES is not strictly sorted by table_name",
        ));
    }
    if !CH_TABLES
        .windows(2)
        .all(|w| w[0].table_name < w[1].table_name)
    {
        issues.push(SchemaValidationIssue::new(
            "compiled",
            "CH_TABLES is not strictly sorted by table_name",
        ));
    }
    for table in PG_TABLES {
        if !table.columns().windows(2).all(|w| w[0].name < w[1].name) {
            issues.push(SchemaValidationIssue::new(
                format!("compiled:pg:{}", table.table_name),
                "columns are not strictly sorted by name",
            ));
        }
    }
    // An after-create column an update may set is one OneUptime keeps once the record exists,
    // and one some permission may update.
    for &(table_name, column_name) in AFTER_CREATE_COLUMNS_AN_UPDATE_SETS {
        let is_updatable_after_create = find_pg_table(table_name)
            .and_then(|table| table.find_column(column_name))
            .is_some_and(|column| {
                column.server_owned == Some("after-create")
                    && !column.update_permissions().is_empty()
            });
        if !is_updatable_after_create {
            issues.push(SchemaValidationIssue::new(
                format!("compiled:pg:{table_name}"),
                format!(
                    "AFTER_CREATE_COLUMNS_AN_UPDATE_SETS names {column_name:?}, which is not a column marked serverOwned \"after-create\" that some permission may update"
                ),
            ));
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        OrderedJsonObject, SchemaIrChColumn, SchemaIrListOrder, SchemaIrPgIndex, SchemaIrPgRelation,
    };
    use std::fs;
    use tempfile::tempdir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn base_pg_model() -> SchemaIrPgModel {
        SchemaIrPgModel {
            class_name: "Demo".to_string(),
            table_name: "Demo".to_string(),
            singular_name: "Demo".to_string(),
            plural_name: "Demos".to_string(),
            crud_api_path: Some("/demo".to_string()),
            primary_keys: vec!["_id".to_string()],
            columns: vec![SchemaIrPgColumn {
                name: "_id".to_string(),
                sql_type: "uuid".to_string(),
                column_type: Some("Object ID".to_string()),
                primary: true,
                ..SchemaIrPgColumn::default()
            }],
            ..SchemaIrPgModel::default()
        }
    }

    fn base_ch_model() -> SchemaIrChModel {
        SchemaIrChModel {
            class_name: "DemoLog".to_string(),
            table_name: "DemoLog".to_string(),
            singular_name: "Demo Log".to_string(),
            plural_name: "Demo Logs".to_string(),
            table_engine: "MergeTree".to_string(),
            crud_api_path: Some("/demo-log".to_string()),
            primary_keys: vec!["projectId".to_string()],
            sort_keys: vec!["projectId".to_string()],
            default_sort_column: "projectId".to_string(),
            is_exported: true,
            columns: vec![SchemaIrChColumn {
                key: "projectId".to_string(),
                column_type: "Object ID".to_string(),
                clickhouse_type: "String".to_string(),
                required: true,
                is_tenant_id: true,
                ..SchemaIrChColumn::default()
            }],
            ..SchemaIrChModel::default()
        }
    }

    fn base_document() -> Result<SchemaIrDocument, SchemaIrError> {
        let mut doc = SchemaIrDocument {
            schema_version: CANONICAL_SCHEMA_VERSION,
            sha256: String::new(),
            postgres_count: 1,
            clickhouse_count: 1,
            clickhouse_exported_count: 1,
            postgres_models: vec![base_pg_model()],
            clickhouse_models: vec![base_ch_model()],
            permission_titles: BTreeMap::from([(
                "ProjectOwner".to_string(),
                "Project Owner".to_string(),
            )]),
        };
        doc.canonicalize()?;
        Ok(doc)
    }

    #[test]
    fn a_documented_default_is_what_every_new_record_gets() -> TestResult {
        let priority = |told: &str| SchemaIrPgColumn {
            name: "priority".to_string(),
            sql_type: "integer".to_string(),
            column_type: Some("Number".to_string()),
            default_value: Some("1".to_string()),
            default_on_create: true,
            documented_default: Some(told.to_string()),
            ..SchemaIrPgColumn::default()
        };
        let faults_of = |column: SchemaIrPgColumn, list: Option<&str>| {
            let mut doc = base_document()?;
            let model = &mut doc.postgres_models[0];
            model.columns.push(column);
            model.list_order = list.map(|column| SchemaIrListOrder {
                column: column.to_string(),
                ..SchemaIrListOrder::default()
            });
            doc.canonicalize()?;
            Ok::<Vec<String>, SchemaIrError>(
                validate_document(&doc)
                    .err()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|issue| issue.to_string())
                    .collect(),
            )
        };

        assert_eq!(faults_of(priority("1"), None)?, Vec::<String>::new());
        for (column, list, expected) in [
            (priority("1"), Some("priority"), "place in its list"),
            (priority("one"), None, "is not JSON"),
            (priority("\"1\""), None, "its columnType does not hold"),
            (priority("2"), None, "but the defaultValue \"1\""),
            (
                SchemaIrPgColumn {
                    default_on_create: false,
                    ..priority("1")
                },
                None,
                "without defaultOnCreate",
            ),
        ] {
            let faults = faults_of(column, list)?;
            assert!(
                faults.len() == 1 && faults[0].contains(expected),
                "{expected}: {faults:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn clickhouse_column_type_validation_covers_unknown_aggregate_and_simple_aggregate_errors() {
        assert_eq!(expected_clickhouse_base_type("NotAType"), None);

        assert!(validate_clickhouse_column_type(
            "AggregateFunction",
            "AggregateFunction(sum, Float64)",
            true,
            false
        )
        .is_ok());
        assert!(
            validate_clickhouse_column_type("AggregateFunction", "String", true, false)
                .is_err_and(|e| e.contains("AggregateFunction(...)"))
        );

        assert!(
            validate_clickhouse_column_type("UnknownType", "String", true, false)
                .is_err_and(|e| e.contains("unknown ClickHouse columnType"))
        );

        assert!(validate_clickhouse_column_type(
            "Number",
            "SimpleAggregateFunction(max, Int32)",
            true,
            false
        )
        .is_ok());
        assert!(validate_clickhouse_column_type(
            "Number",
            "SimpleAggregateFunction(max, Float64)",
            true,
            false
        )
        .is_err_and(|e| e.contains("does not match base type")));
        assert!(validate_clickhouse_column_type(
            "Number",
            "SimpleAggregateFunction(malformed)",
            true,
            false
        )
        .is_err_and(|e| e.contains("does not match base type")));
    }

    #[test]
    fn validate_document_reports_every_document_postgres_and_clickhouse_invariant_violation(
    ) -> TestResult {
        // 1. Document-level violations + empty permissionTitles key/title + >25 issue truncation.
        let mut doc = base_document()?;
        doc.schema_version = 99;
        doc.postgres_count = 999;
        doc.clickhouse_count = 999;
        doc.clickhouse_exported_count = 999;
        doc.sha256 = "not-hex".to_string();
        doc.permission_titles
            .insert("   ".to_string(), "Valid".to_string());
        doc.permission_titles
            .insert("EmptyTitle".to_string(), "  ".to_string());

        // 2. Postgres model violations: empty names, duplicate & case-colliding className,
        // empty columns/pks, duplicate column, empty/duplicate relation, bad relation/index/fieldOrder.
        let pg_empty = SchemaIrPgModel {
            crud_api_path: Some("no-leading-slash".to_string()),
            ..SchemaIrPgModel::default()
        };

        let mut pg_dup = base_pg_model();
        pg_dup.columns.push(SchemaIrPgColumn {
            name: "".to_string(),
            sql_type: "".to_string(),
            relation_readers: Some("bad-readers".to_string()),
            server_owned: Some("bad-owner".to_string()),
            many_to_one_relation_column: Some("missingFk".to_string()),
            ..SchemaIrPgColumn::default()
        });
        pg_dup.columns.push(SchemaIrPgColumn {
            name: "_id".to_string(),
            sql_type: "uuid".to_string(),
            ..SchemaIrPgColumn::default()
        });
        pg_dup.relations.push(SchemaIrPgRelation {
            property_name: "".to_string(),
            relation_type: "invalid-rel".to_string(),
            target_table: "NoSuchTable".to_string(),
            join_column: Some("missingJoin".to_string()),
            many_to_one_relation_column: Some("missingM2o".to_string()),
            ..SchemaIrPgRelation::default()
        });
        pg_dup.relations.push(SchemaIrPgRelation {
            property_name: "owner".to_string(),
            relation_type: "many-to-one".to_string(),
            target_table: "Demo".to_string(),
            ..SchemaIrPgRelation::default()
        });
        pg_dup.relations.push(SchemaIrPgRelation {
            property_name: "owner".to_string(),
            relation_type: "many-to-one".to_string(),
            target_table: "Demo".to_string(),
            ..SchemaIrPgRelation::default()
        });
        pg_dup.relations.push(SchemaIrPgRelation {
            property_name: "_id".to_string(),
            relation_type: "many-to-one".to_string(),
            target_table: "Demo".to_string(),
            ..SchemaIrPgRelation::default()
        });
        pg_dup.primary_keys.push("missingPk".to_string());
        pg_dup.tenant_column = Some("missingTenant".to_string());
        pg_dup.access_control_column = Some("missingAcl".to_string());
        pg_dup.indexes.push(SchemaIrPgIndex::default());
        pg_dup.indexes.push(SchemaIrPgIndex {
            name: Some("idx_bad".to_string()),
            columns: vec!["missingIdxCol".to_string()],
            ..SchemaIrPgIndex::default()
        });
        pg_dup.field_order = vec![
            "_id".to_string(),
            "_id".to_string(),
            "notAField".to_string(),
        ];

        let mut pg_case_collide = base_pg_model();
        pg_case_collide.table_name = "DemoTwo".to_string();
        pg_case_collide.class_name = "demo".to_string();
        pg_case_collide.crud_api_path = Some("/demo-two".to_string());

        doc.postgres_models.push(pg_empty);
        doc.postgres_models.push(pg_dup);
        doc.postgres_models.push(pg_case_collide);

        // 3. ClickHouse model violations: empty names, duplicate & case-colliding className,
        // invalid engine, bad crud path, empty columns/keys/types/pks, nullable pk, missing sortKey/defaultSort.
        let ch_empty = SchemaIrChModel {
            table_engine: "Memory".to_string(),
            crud_api_path: Some("no-slash".to_string()),
            table_billing_access_control: Some(
                crate::document::SchemaIrTableBillingAccessControl {
                    create: Some("BogusPlan".to_string()),
                    read: None,
                    update: None,
                    delete: None,
                    readable_below_plan: false,
                    delete_stays_gated: false,
                },
            ),
            ..SchemaIrChModel::default()
        };

        let mut ch_dup = base_ch_model();
        ch_dup.columns.push(SchemaIrChColumn {
            key: "".to_string(),
            column_type: "".to_string(),
            clickhouse_type: "".to_string(),
            ..SchemaIrChColumn::default()
        });
        ch_dup.columns.push(SchemaIrChColumn {
            key: "projectId".to_string(),
            column_type: "UnknownCol".to_string(),
            clickhouse_type: "String".to_string(),
            required: false,
            ..SchemaIrChColumn::default()
        });
        ch_dup.primary_keys.push("missingChPk".to_string());
        ch_dup.sort_keys.push("missingSortKey".to_string());
        ch_dup.default_sort_column = "missingDefaultSort".to_string();

        let mut ch_case_collide = base_ch_model();
        ch_case_collide.table_name = "DemoLogTwo".to_string();
        ch_case_collide.class_name = "demolog".to_string();
        ch_case_collide.crud_api_path = Some("/demo-log-two".to_string());

        doc.clickhouse_models.push(ch_empty);
        doc.clickhouse_models.push(ch_dup);
        doc.clickhouse_models.push(ch_case_collide);

        let err = validate_document_or_err(&doc)
            .err()
            .ok_or("expected validation failure")?;
        let rendered = err.to_string();
        assert!(
            rendered.contains("... and "),
            "expected >25 issue truncation: {rendered}"
        );

        let issues = validate_document(&doc).err().ok_or("expected issue list")?;
        let messages: Vec<String> = issues.iter().map(ToString::to_string).collect();
        for expected in [
            "unsupported schemaVersion 99",
            "permissionTitles entry",
            "tableName must not be empty",
            "className must not be empty",
            "duplicate Postgres className",
            "collides case-insensitively with",
            "singularName and pluralName must not be empty",
            "Postgres model must declare at least one column",
            "column name must not be empty",
            "duplicate column",
            "relation propertyName must not be empty",
            "duplicate relation",
            "Postgres model must declare at least one primary key",
            "duplicate ClickHouse className",
            "ClickHouse model must declare at least one column",
            "ClickHouse column key must not be empty",
            "duplicate ClickHouse column",
            "must have non-empty columnType and clickhouseType",
            "ClickHouse model must declare at least one primaryKey",
        ] {
            assert!(
                messages.iter().any(|m| m.contains(expected)),
                "missing expected validation issue {expected:?} in {messages:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn document_io_json_symlink_and_unpacked_directory_edge_cases() -> TestResult {
        // OrderedJsonObject rejects non-object JSON with its visitor expectation message.
        let non_obj_err = serde_json::from_str::<OrderedJsonObject>("42")
            .err()
            .ok_or("expected deserialize error")?;
        assert!(non_obj_err.to_string().contains("a JSON object"));

        // Io and Json error paths in SchemaIrDocument::from_path.
        let dir = tempdir()?;
        let missing = dir.path().join("does-not-exist.json");
        assert!(matches!(
            SchemaIrDocument::from_path(&missing),
            Err(SchemaIrError::Io { .. })
        ));
        let bad_json = dir.path().join("bad.json");
        fs::write(&bad_json, "{not json")?;
        assert!(matches!(
            SchemaIrDocument::from_path(&bad_json),
            Err(SchemaIrError::Json { .. })
        ));

        // Symlink refusal on unix.
        #[cfg(unix)]
        {
            let link = dir.path().join("sym.json");
            std::os::unix::fs::symlink(&bad_json, &link)?;
            assert!(matches!(
                SchemaIrDocument::from_path(&link),
                Err(SchemaIrError::SymlinkRefused(_))
            ));
        }

        // Unpack with permission titles, then re-unpack with empty titles (removes stale file),
        // and pack with a non-.json file ignored & no permission-titles.json present.
        let mut doc = base_document()?;
        let unpacked = dir.path().join("unpacked");
        doc.unpack_to_directory(&unpacked)?;
        assert!(unpacked.join("permission-titles.json").is_file());

        doc.permission_titles.clear();
        doc.canonicalize()?;
        doc.unpack_to_directory(&unpacked)?;
        assert!(!unpacked.join("permission-titles.json").exists());

        fs::write(unpacked.join("postgres/README.txt"), "ignored")?;
        let repacked = SchemaIrDocument::pack_from_directory(&unpacked)?;
        assert!(repacked.permission_titles.is_empty());
        assert_eq!(repacked.postgres_models.len(), 1);
        Ok(())
    }
}

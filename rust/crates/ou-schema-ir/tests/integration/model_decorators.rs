//! Parity guard holding every TypeScript model decorator in `packages/Common/Models/DatabaseModels`
//! to `ou-schema-ir`, including `@TotalItemsBy` (#21742).
//!
//! When a new decorator is added to a TypeScript database model, this test fails until the schema
//! IR and Rust runtime account for it explicitly, so rules like `@TotalItemsBy` can never be
//! silently dropped.

use ou_schema_ir::{
    find_pg_table, pg_total_items_by, SchemaIrDocument, DEFAULT_SCHEMA_IR_REL_PATH,
    PG_TOTAL_ITEMS_BY,
};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

/// Every class-level and property-level decorator used in `packages/Common/Models/DatabaseModels/*.ts`
/// that has a known counterpart in Schema IR / Rust runtime (or is a TypeORM / UI-only metadata
/// marker explicitly accounted for).
const KNOWN_MODEL_DECORATORS: &[&str] = &[
    "AccessControlColumn",
    "AllowAccessIfSubscriptionIsUnpaid",
    "AllowUserQueryWithoutTenant",
    "CanAccessIfCanReadOn",
    "ColorField",
    "ColumnAccessControl",
    "ColumnBillingAccessControl",
    "CrudApiEndpoint",
    "CurrentUserCanAccessRecordBy",
    "EnableAuditLog",
    "EnableDocumentation",
    "EnableMCP",
    "EnableWorkflow",
    "ListOrderColumn",
    "MultiTenentQueryAllowed",
    "OperationalResource",
    "OwnedThrough",
    "OwnerOnlyColumn",
    "SlugifyColumn",
    "TableAccessControl",
    "TableBillingAccessControl",
    "TableColumn",
    "TableEditionAccessControl",
    "TableMetadata",
    "TenantColumn",
    "TimeOrderedIds",
    "TotalItemsBy",
    "UniqueColumnBy",
    "UniqueColumnsTogether",
    "UniqueNameWhenRequired",
];

#[derive(Debug, PartialEq, Eq)]
struct ParsedTotalItemsBy {
    column: String,
    max_count: u64,
    error_message: String,
}

fn unquote_ts_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if (quote == b'"' || quote == b'\'') && bytes[bytes.len() - 1] == quote {
        Some(trimmed[1..trimmed.len() - 1].to_owned())
    } else {
        None
    }
}

/// Extracts `@TotalItemsBy("column", count, "errorMessage")` from a TypeScript model source.
fn parse_total_items_by(source: &str) -> Option<ParsedTotalItemsBy> {
    let marker = "@TotalItemsBy(";
    let start = source.find(marker)? + marker.len();
    let rest = &source[start..];
    let end = rest.find(')')?;
    let args_text = &rest[..end];
    let parts: Vec<&str> = args_text
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() != 3 {
        return None;
    }
    let column = unquote_ts_string(parts[0])?;
    let max_count = parts[1].parse::<u64>().ok()?;
    let error_message = unquote_ts_string(parts[2])?;
    Some(ParsedTotalItemsBy {
        column,
        max_count,
        error_message,
    })
}

/// Extracts `tableName: "Name"` from `@TableMetadata({ ... })`.
fn parse_table_name(source: &str) -> Option<String> {
    let marker = "tableName:";
    let start = source.find(marker)? + marker.len();
    let rest = source[start..].trim_start();
    let quote = rest.as_bytes().first().copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let inner = &rest[1..];
    let end = inner.find(char::from(quote))?;
    Some(inner[..end].to_owned())
}

#[test]
fn every_typescript_model_decorator_is_known_and_total_items_by_matches_schema_ir() -> TestResult {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()?;
    let models_dir = repo_root.join("packages/Common/Models/DatabaseModels");
    let known: BTreeSet<&str> = KNOWN_MODEL_DECORATORS.iter().copied().collect();

    let mut unknown: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut ts_total_items_by: BTreeMap<String, ParsedTotalItemsBy> = BTreeMap::new();
    let mut scanned = 0usize;

    for entry in fs::read_dir(&models_dir)? {
        let path = entry?.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("ts") {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        if file_name == "Index.ts" {
            continue;
        }
        let source = fs::read_to_string(&path)?;
        if !source.contains("export default class ") {
            continue;
        }
        scanned += 1;

        for line in source.lines() {
            let trimmed = line.trim_start();
            let Some(after_at) = trimmed.strip_prefix('@') else {
                continue;
            };
            let name: String = after_at
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() || !after_at[name.len()..].starts_with('(') {
                continue;
            }
            if !known.contains(name.as_str()) {
                unknown.entry(name).or_default().push(file_name.clone());
            }
        }

        if source.contains("@TotalItemsBy(") {
            let table_name = parse_table_name(&source)
                .ok_or_else(|| format!("missing tableName in {file_name}"))?;
            let parsed = parse_total_items_by(&source)
                .ok_or_else(|| format!("could not parse @TotalItemsBy in {file_name}"))?;
            ts_total_items_by.insert(table_name, parsed);
        }
    }

    assert!(
        scanned >= 600,
        "expected to scan all DatabaseModels/*.ts files, only found {scanned}"
    );
    assert!(
        unknown.is_empty(),
        "TypeScript database model decorators not accounted for in ou-schema-ir: {unknown:#?}"
    );

    // Every @TotalItemsBy in TypeScript must match compiled ou-schema-ir and schema-ir.json.gz.
    assert!(
        !ts_total_items_by.is_empty(),
        "expected at least StatusPageHeaderLink and StatusPageFooterLink @TotalItemsBy rules"
    );
    assert_eq!(
        PG_TOTAL_ITEMS_BY.len(),
        ts_total_items_by.len(),
        "PG_TOTAL_ITEMS_BY entries ({PG_TOTAL_ITEMS_BY:?}) differ from TS models ({ts_total_items_by:?})"
    );

    let ir = SchemaIrDocument::from_gzip_path(&repo_root.join(DEFAULT_SCHEMA_IR_REL_PATH))?;
    for (table_name, expected) in &ts_total_items_by {
        let compiled = pg_total_items_by(table_name)
            .ok_or_else(|| format!("ou-schema-ir missing total_items_by for {table_name}"))?;
        assert_eq!(
            compiled.column, expected.column,
            "column mismatch for {table_name}"
        );
        assert_eq!(
            compiled.max_count, expected.max_count,
            "max_count mismatch for {table_name}"
        );
        assert_eq!(
            compiled.error_message, expected.error_message,
            "error_message mismatch for {table_name}"
        );
        let table = find_pg_table(table_name)
            .ok_or_else(|| format!("missing PgTableDescriptor for {table_name}"))?;
        assert_eq!(table.total_items_by(), Some(compiled));

        let ir_model = ir
            .postgres_models
            .iter()
            .find(|m| m.table_name == *table_name)
            .ok_or_else(|| format!("missing SchemaIrPgModel for {table_name}"))?;
        let ir_tib = ir_model
            .total_items_by
            .as_ref()
            .ok_or_else(|| format!("missing totalItemsBy in schema-ir.json.gz for {table_name}"))?;
        assert_eq!(ir_tib.column, expected.column);
        assert_eq!(ir_tib.max_count, expected.max_count);
        assert_eq!(ir_tib.error_message, expected.error_message);
    }

    Ok(())
}

//! Build-time Rust codegen consuming the unpacked per-model JSON files in `rust/schema-ir/`
//! (`manifest.json`, `permission-titles.json`, `postgres/*.json`, `clickhouse/*.json`) to emit
//! static zero-monomorphization descriptor tables for all Postgres and ClickHouse models.

use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
}

struct SchemaIr {
    schema_version: u32,
    sha256: String,
    postgres_models: Vec<PgModel>,
    clickhouse_models: Vec<ChModel>,
    permission_titles: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccessControl {
    create: Vec<String>,
    read: Vec<String>,
    update: Vec<String>,
    #[serde(default)]
    delete: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkflowFlags {
    create: bool,
    read: bool,
    update: bool,
    delete: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListOrder {
    column: String,
    descending: bool,
    singular: String,
    plural: String,
    parent: String,
    #[serde(default)]
    same_as: Option<String>,
    #[serde(default)]
    inserts_above: Option<String>,
    #[serde(default)]
    keeps_in_order: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgColumn {
    name: String,
    sql_type: String,
    column_type: Option<String>,
    nullable: bool,
    primary: bool,
    unique: bool,
    length: Option<String>,
    default_value: Option<String>,
    required: bool,
    computed: bool,
    encrypted: bool,
    hashed: bool,
    secret: bool,
    shown_once: bool,
    can_read_on_relation_query: bool,
    relation_readers: Option<String>,
    server_owned: Option<String>,
    many_to_one_relation_column: Option<String>,
    access_control: Option<AccessControl>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    hide_column_in_documentation: bool,
    #[serde(default)]
    default_on_create: bool,
    #[serde(default)]
    documented_default: Option<String>,
    #[serde(default)]
    volatile: bool,
    #[serde(default)]
    allowed_values: Vec<String>,
    #[serde(default)]
    changes_only_with: Option<String>,
    #[serde(default)]
    example: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgRelation {
    property_name: String,
    relation_type: String,
    target_table: String,
    join_column: Option<String>,
    join_table: Option<String>,
    nullable: bool,
    on_delete: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    many_to_one_relation_column: Option<String>,
    #[serde(default)]
    server_owned: Option<String>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    access_control: Option<AccessControl>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgIndex {
    name: Option<String>,
    columns: Vec<String>,
    unique: bool,
    where_clause: Option<String>,
    synchronize: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgModel {
    class_name: String,
    table_name: String,
    singular_name: String,
    plural_name: String,
    crud_api_path: Option<String>,
    tenant_column: Option<String>,
    access_control_column: Option<String>,
    #[serde(default)]
    can_access_if_can_read_on: Option<String>,
    #[serde(default)]
    current_user_can_access_column_by: Option<String>,
    is_multi_tenant_query_allowed: bool,
    allow_user_query_without_tenant: bool,
    allow_access_if_subscription_is_unpaid: bool,
    has_time_ordered_ids: bool,
    is_operational_resource: bool,
    requires_enterprise: bool,
    enable_documentation: bool,
    enable_mcp: bool,
    enable_audit_log: bool,
    enable_workflow: WorkflowFlags,
    slugify_column: Option<String>,
    save_slug_to_column: Option<String>,
    display_name_column: Option<String>,
    table_access_control: AccessControl,
    columns: Vec<PgColumn>,
    relations: Vec<PgRelation>,
    indexes: Vec<PgIndex>,
    #[serde(default)]
    table_description: Option<String>,
    #[serde(default)]
    former_singular_name: Option<String>,
    #[serde(default)]
    list_order: Option<ListOrder>,
    #[serde(default)]
    records_in_sentence: Option<String>,
    #[serde(default)]
    field_order: Vec<String>,
    #[serde(default)]
    total_items_by: Option<TotalItemsBy>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TotalItemsBy {
    column: String,
    max_count: u64,
    error_message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChColumn {
    key: String,
    column_type: String,
    clickhouse_type: String,
    required: bool,
    is_tenant_id: bool,
    is_low_cardinality: bool,
    codec: Option<String>,
    default_expression: Option<String>,
    #[serde(default)]
    documented_default: Option<String>,
    #[serde(default)]
    access_control: Option<AccessControl>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TableBillingAccessControl {
    create: Option<String>,
    read: Option<String>,
    update: Option<String>,
    delete: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChModel {
    class_name: String,
    table_name: String,
    singular_name: String,
    plural_name: String,
    table_engine: String,
    crud_api_path: Option<String>,
    partition_key: String,
    primary_keys: Vec<String>,
    sort_keys: Vec<String>,
    sharding_key: Option<String>,
    default_sort_column: String,
    ttl_expression: Option<String>,
    enable_documentation: bool,
    enable_mcp: bool,
    is_operational_resource: bool,
    is_exported: bool,
    #[serde(default)]
    allow_access_if_subscription_is_unpaid: bool,
    /// The model's `accessControl`, null where it gives none.
    #[serde(default)]
    table_access_control: Option<AccessControl>,
    /// The model's `tableBillingAccessControl`, null where it gives none.
    #[serde(default)]
    table_billing_access_control: Option<TableBillingAccessControl>,
    columns: Vec<ChColumn>,
    projections: Vec<String>,
    materialized_views: Vec<String>,
}

struct StrListInterner {
    map: BTreeMap<Vec<String>, u32>,
    entries: Vec<Vec<String>>,
}

impl StrListInterner {
    fn new() -> Self {
        let mut s = Self {
            map: BTreeMap::new(),
            entries: Vec::new(),
        };
        s.intern(&[]);
        s
    }

    fn intern(&mut self, items: &[String]) -> u32 {
        if let Some(&idx) = self.map.get(items) {
            return idx;
        }
        let idx = self.entries.len() as u32;
        let owned = items.to_vec();
        self.map.insert(owned.clone(), idx);
        self.entries.push(owned);
        idx
    }
}

struct TitledListInterner {
    map: BTreeMap<Vec<(String, String)>, u32>,
    entries: Vec<Vec<(String, String)>>,
}

impl TitledListInterner {
    fn new() -> Self {
        let mut s = Self {
            map: BTreeMap::new(),
            entries: Vec::new(),
        };
        s.intern(&[]);
        s
    }

    fn intern(&mut self, items: &[(String, String)]) -> u32 {
        if let Some(&idx) = self.map.get(items) {
            return idx;
        }
        let idx = self.entries.len() as u32;
        let owned = items.to_vec();
        self.map.insert(owned.clone(), idx);
        self.entries.push(owned);
        idx
    }
}

fn to_titled_pairs(perms: &[String], titles: &BTreeMap<String, String>) -> Vec<(String, String)> {
    perms
        .iter()
        .map(|perm| {
            let title = titles.get(perm).cloned().unwrap_or_else(|| perm.clone());
            (perm.clone(), title)
        })
        .collect()
}

fn to_screaming_snake(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 8);
    for (i, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
            continue;
        }
        if i > 0 && ch.is_ascii_uppercase() && !out.ends_with('_') {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            if prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_lower)
            {
                out.push('_');
            }
        }
        out.push(ch.to_ascii_uppercase());
    }
    out
}

fn opt_str_lit(val: &Option<String>) -> String {
    match val {
        Some(s) => format!("Some({s:?})"),
        None => "None".to_string(),
    }
}

fn canonical_name_key(s: &str) -> (String, String) {
    (s.to_ascii_lowercase(), s.to_string())
}

fn read_model_dir<T: for<'de> Deserialize<'de>>(
    dir: &Path,
) -> Result<Vec<(T, Value)>, Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            paths.push(path);
        }
    }
    paths.sort();

    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(&path)?;
        let value: Value = serde_json::from_str(&text)?;
        let model: T = serde_json::from_str(&text)?;
        out.push((model, value));
    }
    Ok(out)
}

fn load_schema_ir_dir(ir_dir: &Path) -> Result<SchemaIr, Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed={}", ir_dir.display());
    let manifest_path = ir_dir.join("manifest.json");
    let schema_version = if manifest_path.is_file() {
        println!("cargo:rerun-if-changed={}", manifest_path.display());
        let manifest: Manifest = serde_json::from_str(&fs::read_to_string(&manifest_path)?)?;
        manifest.schema_version
    } else {
        1
    };

    let titles_path = ir_dir.join("permission-titles.json");
    let permission_titles: BTreeMap<String, String> = if titles_path.is_file() {
        println!("cargo:rerun-if-changed={}", titles_path.display());
        serde_json::from_str(&fs::read_to_string(&titles_path)?)?
    } else {
        BTreeMap::new()
    };

    let mut pg_entries: Vec<(PgModel, Value)> = read_model_dir(&ir_dir.join("postgres"))?;
    let mut ch_entries: Vec<(ChModel, Value)> = read_model_dir(&ir_dir.join("clickhouse"))?;

    pg_entries.sort_by(|a, b| {
        canonical_name_key(&a.0.table_name).cmp(&canonical_name_key(&b.0.table_name))
    });
    ch_entries.sort_by(|a, b| {
        canonical_name_key(&a.0.table_name).cmp(&canonical_name_key(&b.0.table_name))
    });

    let mut hash_map = Map::new();
    hash_map.insert(
        "postgresModels".to_string(),
        Value::Array(pg_entries.iter().map(|(_, v)| v.clone()).collect()),
    );
    hash_map.insert(
        "clickhouseModels".to_string(),
        Value::Array(ch_entries.iter().map(|(_, v)| v.clone()).collect()),
    );
    if !permission_titles.is_empty() {
        hash_map.insert(
            "permissionTitles".to_string(),
            serde_json::to_value(&permission_titles)?,
        );
    }
    let compact = serde_json::to_string(&Value::Object(hash_map))?;
    let sha256 = hex::encode(Sha256::digest(compact.as_bytes()));

    Ok(SchemaIr {
        schema_version,
        sha256,
        postgres_models: pg_entries.into_iter().map(|(m, _)| m).collect(),
        clickhouse_models: ch_entries.into_iter().map(|(m, _)| m).collect(),
        permission_titles,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let ir_dir = manifest_dir.join("../../schema-ir");
    let mut ir = load_schema_ir_dir(&ir_dir)?;
    ir.postgres_models
        .sort_by(|a, b| a.table_name.cmp(&b.table_name));
    for model in &mut ir.postgres_models {
        model.columns.sort_by(|a, b| a.name.cmp(&b.name));
    }
    ir.clickhouse_models
        .sort_by(|a, b| a.table_name.cmp(&b.table_name));
    // The declared order of each ClickHouse table's columns, kept before they are sorted.
    let ch_declared_orders: BTreeMap<String, Vec<String>> = ir
        .clickhouse_models
        .iter()
        .map(|model| {
            let keys = model.columns.iter().map(|col| col.key.clone()).collect();
            (model.table_name.clone(), keys)
        })
        .collect();
    for model in &mut ir.clickhouse_models {
        model.columns.sort_by(|a, b| a.key.cmp(&b.key));
    }

    let mut str_lists = StrListInterner::new();
    let mut titled_lists = TitledListInterner::new();
    let mut pg_columns_out = String::with_capacity(2_000_000);
    let mut pg_relations_out = String::with_capacity(500_000);
    let mut pg_indexes_out = String::with_capacity(300_000);
    let mut pg_tables_out = String::with_capacity(400_000);
    let mut table_perms_consts_out = String::with_capacity(300_000);

    let mut col_offset: usize = 0;
    let mut rel_offset: usize = 0;
    let mut idx_offset: usize = 0;

    for model in &ir.postgres_models {
        let col_start = col_offset;
        for col in &model.columns {
            let (has_declared_ac, create_id, read_id, update_id) = match &col.access_control {
                Some(ac) => (
                    true,
                    str_lists.intern(&ac.create),
                    str_lists.intern(&ac.read),
                    str_lists.intern(&ac.update),
                ),
                None => (false, 0, 0, 0),
            };
            let allowed_values_id = str_lists.intern(&col.allowed_values);
            writeln!(
                pg_columns_out,
                "    PgColumnDescriptor {{ name: {:?}, sql_type: {:?}, column_type: {}, nullable: {}, primary: {}, unique: {}, length: {}, default_value: {}, required: {}, computed: {}, encrypted: {}, hashed: {}, secret: {}, shown_once: {}, can_read_on_relation_query: {}, relation_readers: {}, server_owned: {}, many_to_one_relation_column: {}, description: {}, title: {}, hide_column_in_documentation: {}, default_on_create: {}, documented_default: {}, volatile: {}, changes_only_with: {}, example: {}, has_declared_access_control: {}, allowed_values_id: {}, create_perms_id: {}, read_perms_id: {}, update_perms_id: {} }},",
                col.name,
                col.sql_type,
                opt_str_lit(&col.column_type),
                col.nullable,
                col.primary,
                col.unique,
                opt_str_lit(&col.length),
                opt_str_lit(&col.default_value),
                col.required,
                col.computed,
                col.encrypted,
                col.hashed,
                col.secret,
                col.shown_once,
                col.can_read_on_relation_query,
                opt_str_lit(&col.relation_readers),
                opt_str_lit(&col.server_owned),
                opt_str_lit(&col.many_to_one_relation_column),
                opt_str_lit(&col.description),
                opt_str_lit(&col.title),
                col.hide_column_in_documentation,
                col.default_on_create,
                opt_str_lit(&col.documented_default),
                col.volatile,
                opt_str_lit(&col.changes_only_with),
                opt_str_lit(&col.example),
                has_declared_ac,
                allowed_values_id,
                create_id,
                read_id,
                update_id,
            )?;
            col_offset += 1;
        }
        let col_len = col_offset - col_start;

        let rel_start = rel_offset;
        for rel in &model.relations {
            let (has_declared_ac, create_id, read_id, update_id) = match &rel.access_control {
                Some(ac) => (
                    true,
                    str_lists.intern(&ac.create),
                    str_lists.intern(&ac.read),
                    str_lists.intern(&ac.update),
                ),
                None => (false, 0, 0, 0),
            };
            writeln!(
                pg_relations_out,
                "    PgRelationDescriptor {{ property_name: {:?}, relation_type: {:?}, target_table: {:?}, join_column: {}, join_table: {}, nullable: {}, on_delete: {}, description: {}, title: {}, required: {}, many_to_one_relation_column: {}, server_owned: {}, read_only: {}, has_declared_access_control: {}, create_perms: STRING_LISTS[{}], read_perms: STRING_LISTS[{}], update_perms: STRING_LISTS[{}] }},",
                rel.property_name,
                rel.relation_type,
                rel.target_table,
                opt_str_lit(&rel.join_column),
                opt_str_lit(&rel.join_table),
                rel.nullable,
                opt_str_lit(&rel.on_delete),
                opt_str_lit(&rel.description),
                opt_str_lit(&rel.title),
                rel.required,
                opt_str_lit(&rel.many_to_one_relation_column),
                opt_str_lit(&rel.server_owned),
                rel.read_only,
                has_declared_ac,
                create_id,
                read_id,
                update_id,
            )?;
            rel_offset += 1;
        }
        let rel_len = rel_offset - rel_start;

        let idx_start = idx_offset;
        for idx in &model.indexes {
            let cols_id = str_lists.intern(&idx.columns);
            writeln!(
                pg_indexes_out,
                "    PgIndexDescriptor {{ name: {}, columns_id: {}, unique: {}, where_clause: {}, synchronize: {} }},",
                opt_str_lit(&idx.name),
                cols_id,
                idx.unique,
                opt_str_lit(&idx.where_clause),
                idx.synchronize,
            )?;
            idx_offset += 1;
        }
        let idx_len = idx_offset - idx_start;

        let ac_create = str_lists.intern(&model.table_access_control.create);
        let ac_read = str_lists.intern(&model.table_access_control.read);
        let ac_update = str_lists.intern(&model.table_access_control.update);
        let ac_delete = str_lists.intern(&model.table_access_control.delete);

        let titled_create = titled_lists.intern(&to_titled_pairs(
            &model.table_access_control.create,
            &ir.permission_titles,
        ));
        let titled_read = titled_lists.intern(&to_titled_pairs(
            &model.table_access_control.read,
            &ir.permission_titles,
        ));
        let titled_update = titled_lists.intern(&to_titled_pairs(
            &model.table_access_control.update,
            &ir.permission_titles,
        ));
        let titled_delete = titled_lists.intern(&to_titled_pairs(
            &model.table_access_control.delete,
            &ir.permission_titles,
        ));

        let records_in_sentence = model
            .records_in_sentence
            .as_deref()
            .unwrap_or(&model.plural_name);

        // The declared order of the fields: the recorded one, kept to the model's own names,
        // then any it leaves out (name order, columns then relations).
        let names: Vec<String> = model
            .columns
            .iter()
            .map(|col| col.name.clone())
            .chain(model.relations.iter().map(|rel| rel.property_name.clone()))
            .collect();
        let mut field_order: Vec<String> = Vec::with_capacity(names.len());
        for name in model.field_order.iter().chain(names.iter()) {
            if names.contains(name) && !field_order.contains(name) {
                field_order.push(name.clone());
            }
        }
        let field_order_id = str_lists.intern(&field_order);

        let const_name = to_screaming_snake(&model.table_name);
        writeln!(
            table_perms_consts_out,
            "    /// `{}` table permissions generated from the canonical Schema IR.\n    pub const {}: TablePermissionsDescriptor = TablePermissionsDescriptor {{ table_name: {:?}, singular_name: {:?}, records_in_sentence: {:?}, is_operational_resource: {}, has_labels: {}, create: TITLED_PERMISSION_LISTS[{}], read: TITLED_PERMISSION_LISTS[{}], update: TITLED_PERMISSION_LISTS[{}], delete: TITLED_PERMISSION_LISTS[{}] }};",
            model.table_name,
            const_name,
            model.table_name,
            model.singular_name,
            records_in_sentence,
            model.is_operational_resource,
            model.access_control_column.is_some(),
            titled_create,
            titled_read,
            titled_update,
            titled_delete,
        )?;

        let list_order_lit = match &model.list_order {
            Some(lo) => {
                let keeps_id = str_lists.intern(&lo.keeps_in_order);
                format!(
                    "Some(PgListOrderDescriptor {{ column: {:?}, descending: {}, singular: {:?}, plural: {:?}, parent: {:?}, same_as: {}, inserts_above: {}, keeps_in_order_id: {} }})",
                    lo.column,
                    lo.descending,
                    lo.singular,
                    lo.plural,
                    lo.parent,
                    opt_str_lit(&lo.same_as),
                    opt_str_lit(&lo.inserts_above),
                    keeps_id,
                )
            }
            None => "None".to_string(),
        };

        writeln!(
            pg_tables_out,
            "    PgTableDescriptor {{ class_name: {:?}, table_name: {:?}, singular_name: {:?}, plural_name: {:?}, crud_api_path: {}, tenant_column: {}, access_control_column: {}, can_access_if_can_read_on: {}, current_user_can_access_column_by: {}, is_multi_tenant_query_allowed: {}, allow_user_query_without_tenant: {}, allow_access_if_subscription_is_unpaid: {}, has_time_ordered_ids: {}, is_operational_resource: {}, requires_enterprise: {}, enable_documentation: {}, enable_mcp: {}, enable_audit_log: {}, workflow_create: {}, workflow_read: {}, workflow_update: {}, workflow_delete: {}, slugify_column: {}, save_slug_to_column: {}, display_name_column: {}, table_description: {}, former_singular_name: {}, list_order: {}, records_in_sentence: {:?}, field_order_id: {}, create_perms_id: {}, read_perms_id: {}, update_perms_id: {}, delete_perms_id: {}, create_titled_perms_id: {}, read_titled_perms_id: {}, update_titled_perms_id: {}, delete_titled_perms_id: {}, columns_start: {}, columns_len: {}, relations_start: {}, relations_len: {}, indexes_start: {}, indexes_len: {} }},",
            model.class_name,
            model.table_name,
            model.singular_name,
            model.plural_name,
            opt_str_lit(&model.crud_api_path),
            opt_str_lit(&model.tenant_column),
            opt_str_lit(&model.access_control_column),
            opt_str_lit(&model.can_access_if_can_read_on),
            opt_str_lit(&model.current_user_can_access_column_by),
            model.is_multi_tenant_query_allowed,
            model.allow_user_query_without_tenant,
            model.allow_access_if_subscription_is_unpaid,
            model.has_time_ordered_ids,
            model.is_operational_resource,
            model.requires_enterprise,
            model.enable_documentation,
            model.enable_mcp,
            model.enable_audit_log,
            model.enable_workflow.create,
            model.enable_workflow.read,
            model.enable_workflow.update,
            model.enable_workflow.delete,
            opt_str_lit(&model.slugify_column),
            opt_str_lit(&model.save_slug_to_column),
            opt_str_lit(&model.display_name_column),
            opt_str_lit(&model.table_description),
            opt_str_lit(&model.former_singular_name),
            list_order_lit,
            records_in_sentence,
            field_order_id,
            ac_create,
            ac_read,
            ac_update,
            ac_delete,
            titled_create,
            titled_read,
            titled_update,
            titled_delete,
            col_start,
            col_len,
            rel_start,
            rel_len,
            idx_start,
            idx_len,
        )?;
    }

    let mut ch_columns_out = String::with_capacity(120_000);
    let mut ch_tables_out = String::with_capacity(30_000);
    let mut ch_col_offset: usize = 0;

    for model in &ir.clickhouse_models {
        let start = ch_col_offset;
        for col in &model.columns {
            let (has_declared_ac, create_id, read_id, update_id) = match &col.access_control {
                Some(ac) => (
                    true,
                    str_lists.intern(&ac.create),
                    str_lists.intern(&ac.read),
                    str_lists.intern(&ac.update),
                ),
                None => (false, 0, 0, 0),
            };
            writeln!(
                ch_columns_out,
                "    ChColumnDescriptor {{ key: {:?}, column_type: {:?}, clickhouse_type: {:?}, required: {}, is_tenant_id: {}, is_low_cardinality: {}, codec: {}, default_expression: {}, documented_default: {}, has_declared_access_control: {}, title: {}, description: {}, create_perms_id: {}, read_perms_id: {}, update_perms_id: {} }},",
                col.key,
                col.column_type,
                col.clickhouse_type,
                col.required,
                col.is_tenant_id,
                col.is_low_cardinality,
                opt_str_lit(&col.codec),
                opt_str_lit(&col.default_expression),
                opt_str_lit(&col.documented_default),
                has_declared_ac,
                opt_str_lit(&col.title),
                opt_str_lit(&col.description),
                create_id,
                read_id,
                update_id,
            )?;
            ch_col_offset += 1;
        }
        let len = ch_col_offset - start;
        let pk_id = str_lists.intern(&model.primary_keys);
        let sk_id = str_lists.intern(&model.sort_keys);
        let proj_id = str_lists.intern(&model.projections);
        let mv_id = str_lists.intern(&model.materialized_views);
        let column_order_id = str_lists.intern(
            ch_declared_orders
                .get(&model.table_name)
                .map(Vec::as_slice)
                .unwrap_or_default(),
        );
        // A model that gives no `accessControl` lets nobody in: AnalyticsBaseModel reads a
        // missing list as empty.
        let no_access: Vec<String> = Vec::new();
        let (create, read, update, delete) = match &model.table_access_control {
            Some(acl) => (&acl.create, &acl.read, &acl.update, &acl.delete),
            None => (&no_access, &no_access, &no_access, &no_access),
        };
        let ac_create = str_lists.intern(create);
        let ac_read = str_lists.intern(read);
        let ac_update = str_lists.intern(update);
        let ac_delete = str_lists.intern(delete);

        let billing_lit = match &model.table_billing_access_control {
            Some(bac) => format!(
                "Some(ChTableBillingAccessControl {{ create: {}, read: {}, update: {}, delete: {} }})",
                opt_str_lit(&bac.create),
                opt_str_lit(&bac.read),
                opt_str_lit(&bac.update),
                opt_str_lit(&bac.delete),
            ),
            None => "None".to_string(),
        };

        writeln!(
            ch_tables_out,
            "    ChTableDescriptor {{ class_name: {:?}, table_name: {:?}, singular_name: {:?}, plural_name: {:?}, table_engine: {:?}, crud_api_path: {}, partition_key: {:?}, primary_keys_id: {}, sort_keys_id: {}, sharding_key: {}, default_sort_column: {:?}, ttl_expression: {}, enable_documentation: {}, enable_mcp: {}, is_operational_resource: {}, is_exported: {}, allow_access_if_subscription_is_unpaid: {}, table_billing_access_control: {}, columns_start: {}, columns_len: {}, column_order_id: {}, projections_id: {}, materialized_views_id: {}, create_perms_id: {}, read_perms_id: {}, update_perms_id: {}, delete_perms_id: {} }},",
            model.class_name,
            model.table_name,
            model.singular_name,
            model.plural_name,
            model.table_engine,
            opt_str_lit(&model.crud_api_path),
            model.partition_key,
            pk_id,
            sk_id,
            opt_str_lit(&model.sharding_key),
            model.default_sort_column,
            opt_str_lit(&model.ttl_expression),
            model.enable_documentation,
            model.enable_mcp,
            model.is_operational_resource,
            model.is_exported,
            model.allow_access_if_subscription_is_unpaid,
            billing_lit,
            start,
            len,
            column_order_id,
            proj_id,
            mv_id,
            ac_create,
            ac_read,
            ac_update,
            ac_delete,
        )?;
    }

    let mut out = String::with_capacity(3_000_000);
    writeln!(
        out,
        "pub const SCHEMA_IR_VERSION: u32 = {};",
        ir.schema_version
    )?;
    writeln!(out, "pub const SCHEMA_IR_SHA256: &str = {:?};", ir.sha256)?;

    writeln!(out, "pub const STRING_LISTS: &[&[&str]] = &[")?;
    for list in &str_lists.entries {
        write!(out, "    &[")?;
        for item in list {
            write!(out, "{item:?}, ")?;
        }
        writeln!(out, "],")?;
    }
    writeln!(out, "];")?;

    writeln!(
        out,
        "pub const TITLED_PERMISSION_LISTS: &[&[TitledPermission]] = &["
    )?;
    for list in &titled_lists.entries {
        write!(out, "    &[")?;
        for (perm, title) in list {
            write!(out, "({perm:?}, {title:?}), ")?;
        }
        writeln!(out, "],")?;
    }
    writeln!(out, "];")?;

    writeln!(out, "pub static PERMISSION_TITLES: &[(&str, &str)] = &[")?;
    for (perm, title) in &ir.permission_titles {
        writeln!(out, "    ({perm:?}, {title:?}),")?;
    }
    writeln!(out, "];")?;

    writeln!(
        out,
        "/// Compile-time table permission constants generated for every PostgreSQL table."
    )?;
    writeln!(out, "pub mod table_permissions {{")?;
    writeln!(
        out,
        "    use super::{{TablePermissionsDescriptor, TITLED_PERMISSION_LISTS}};"
    )?;
    out.push_str(&table_perms_consts_out);
    writeln!(out, "}}")?;

    writeln!(out, "pub static PG_COLUMNS: &[PgColumnDescriptor] = &[")?;
    out.push_str(&pg_columns_out);
    writeln!(out, "];")?;

    writeln!(out, "pub static PG_RELATIONS: &[PgRelationDescriptor] = &[")?;
    out.push_str(&pg_relations_out);
    writeln!(out, "];")?;

    writeln!(out, "pub static PG_INDEXES: &[PgIndexDescriptor] = &[")?;
    out.push_str(&pg_indexes_out);
    writeln!(out, "];")?;

    writeln!(out, "pub static PG_TABLES: &[PgTableDescriptor] = &[")?;
    out.push_str(&pg_tables_out);
    writeln!(out, "];")?;

    writeln!(
        out,
        "pub static PG_TOTAL_ITEMS_BY: &[(&str, PgTotalItemsByDescriptor)] = &["
    )?;
    for model in &ir.postgres_models {
        if let Some(ref tib) = model.total_items_by {
            writeln!(
                out,
                "    ({:?}, PgTotalItemsByDescriptor {{ column: {:?}, max_count: {}, error_message: {:?} }}),",
                model.table_name, tib.column, tib.max_count, tib.error_message,
            )?;
        }
    }
    writeln!(out, "];")?;

    writeln!(out, "pub static CH_COLUMNS: &[ChColumnDescriptor] = &[")?;
    out.push_str(&ch_columns_out);
    writeln!(out, "];")?;

    writeln!(out, "pub static CH_TABLES: &[ChTableDescriptor] = &[")?;
    out.push_str(&ch_tables_out);
    writeln!(out, "];")?;

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    fs::write(out_dir.join("generated_schema.rs"), out)?;
    Ok(())
}

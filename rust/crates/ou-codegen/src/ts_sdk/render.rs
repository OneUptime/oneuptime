//! TypeScript source rendering and identifier formatting for `@oneuptime/sdk`.

use crate::files::GeneratedFiles;
use std::collections::{BTreeMap, BTreeSet};

use super::*;

// ============================================================================
// Names and escaping
// ============================================================================

/// Whether `name` can be written bare as a TypeScript property name. Reserved words can (`type`,
/// `default`): a property name is an IdentifierName.
pub fn is_identifier_name(name: &str) -> bool {
    let mut chars = name.chars();
    let starts_well = chars
        .next()
        .is_some_and(|c| c == '_' || c == '$' || c.is_ascii_alphabetic());
    starts_well && chars.all(|c| c == '_' || c == '$' || c.is_ascii_alphanumeric())
}

/// `name` as an object or interface key: bare when it is an identifier name, quoted otherwise.
pub fn property_key(name: &str) -> String {
    if is_identifier_name(name) {
        name.to_string()
    } else {
        string_literal(name)
    }
}

/// `value` as a double-quoted TypeScript string literal.
pub fn string_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `text` made safe inside a `/** ... */` comment.
pub fn comment_text(text: &str) -> String {
    text.replace("*/", "*\\/")
}

/// The TypeScript type name for a model's class name: what cannot appear in an identifier is
/// dropped (joining the words around it in PascalCase), a leading digit gets a `_`, and a name
/// the generated code relies on gets `Model` after it.
pub fn type_identifier(class_name: &str) -> String {
    let mut out = String::with_capacity(class_name.len());
    let mut capitalize_next = false;
    for c in class_name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
            out.push(if capitalize_next {
                c.to_ascii_uppercase()
            } else {
                c
            });
            capitalize_next = false;
        } else {
            capitalize_next = true;
        }
    }
    if out.is_empty() {
        out.push_str("Model");
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if RESERVED_TYPE_NAMES.contains(&out.as_str()) {
        out.push_str("Model");
    }
    out
}

pub(super) fn optional_literal(value: Option<&str>) -> String {
    value.map_or_else(|| "null".to_string(), string_literal)
}

pub(super) fn list_literal(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|v| string_literal(v)).collect();
    format!("[{}]", items.join(", "))
}

/// The names a model is exported under.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelNames {
    class_name: String,
    type_name: String,
    folder: &'static str,
}

impl ModelNames {
    fn new(class_name: &str, folder: &'static str) -> Self {
        let mut names = Self {
            class_name: class_name.to_string(),
            type_name: type_identifier(class_name),
            folder,
        };
        // `src/index.ts` exports the runtime's names and every model's from the same place.
        while names
            .exports()
            .iter()
            .any(|name| RUNTIME_EXPORTS.contains(&name.as_str()))
        {
            names.type_name.push_str("Model");
        }
        names
    }

    fn descriptor(&self) -> String {
        format!("{}Descriptor", self.type_name)
    }

    fn column(&self) -> String {
        format!("{}Column", self.type_name)
    }

    fn relation(&self) -> String {
        format!("{}Relation", self.type_name)
    }

    fn exports(&self) -> [String; 4] {
        [
            self.type_name.clone(),
            self.descriptor(),
            self.column(),
            self.relation(),
        ]
    }

    fn module(&self) -> String {
        format!("{}/{}", self.folder, self.type_name)
    }

    fn file_path(&self) -> String {
        format!("{GENERATED_DIRECTORY}/{}.ts", self.module())
    }
}

/// Fails when two models would export the same name, or be written to files whose names differ
/// only in case (one would overwrite the other on macOS and Windows).
fn check_names(all: &[ModelNames]) -> Result<(), TsSdkError> {
    let mut exported: BTreeMap<String, &str> = BTreeMap::new();
    let mut files: BTreeMap<String, &str> = BTreeMap::new();
    for names in all {
        for name in names.exports() {
            if let Some(first) = exported.insert(name.clone(), &names.class_name) {
                return Err(TsSdkError::NameCollision {
                    name,
                    first: first.to_string(),
                    second: names.class_name.clone(),
                });
            }
        }
        let file = names.file_path().to_ascii_lowercase();
        if let Some(first) = files.insert(file.clone(), &names.class_name) {
            return Err(TsSdkError::FileNameCollision {
                file,
                first: first.to_string(),
                second: names.class_name.clone(),
            });
        }
    }
    Ok(())
}

// ============================================================================
// Rendering
// ============================================================================

fn render_union(out: &mut String, name: &str, doc: &str, members: &[&str]) {
    let _ = writeln!(out, "/** {} */", comment_text(doc));
    if members.is_empty() {
        let _ = writeln!(out, "export type {name} = never;\n");
        return;
    }
    let _ = writeln!(out, "export type {name} =");
    for (index, member) in members.iter().enumerate() {
        let end = if index + 1 == members.len() { ";" } else { "" };
        let _ = writeln!(out, "  | {}{end}", string_literal(member));
    }
    out.push('\n');
}

fn render_imports(
    out: &mut String,
    runtime: &[&str],
    json: &BTreeSet<&str>,
    models: &BTreeMap<String, String>,
) {
    let _ = writeln!(
        out,
        "import type {{ {} }} from \"../../runtime/Descriptor\";",
        runtime.join(", ")
    );
    if !json.is_empty() {
        let names: Vec<&str> = json.iter().copied().collect();
        let _ = writeln!(
            out,
            "import type {{ {} }} from \"../../runtime/Json\";",
            names.join(", ")
        );
    }
    for (model, import_path) in models {
        let _ = writeln!(out, "import type {{ {model} }} from \"{import_path}\";");
    }
}

/// The TypeScript type of a relation property, and the `(type_name, relative_import_path)` it
/// imports (if another model).
fn relation_type(
    relation: &RelationSpec,
    own: &ModelNames,
    by_table: &BTreeMap<&str, &ModelNames>,
) -> (String, Option<(String, String)>, bool) {
    let (target, import, uses_json) = match by_table.get(relation.target_table.as_str()) {
        Some(names) if names.type_name == own.type_name && names.folder == own.folder => {
            (names.type_name.clone(), None, false)
        }
        Some(names) => {
            let import_path = if names.folder == own.folder {
                format!("./{}", names.type_name)
            } else {
                format!("../{}/{}", names.folder, names.type_name)
            };
            (
                names.type_name.clone(),
                Some((names.type_name.clone(), import_path)),
                false,
            )
        }
        None => ("JSONObject".to_string(), None, true),
    };
    let ts = if relation.relation_type == "many-to-many" {
        format!("Array<{target}>")
    } else if relation.nullable {
        format!("{target} | null")
    } else {
        target
    };
    (ts, import, uses_json)
}

/// A descriptor's `access` field, naming the constants `render_table_access` writes.
const TABLE_ACCESS_FIELD: &str =
    "  access: { create: TABLE_CREATE, read: TABLE_READ, update: TABLE_UPDATE, delete: TABLE_DELETE },\n";

/// Who may create, read, update and delete a model's records, as the constants its descriptor
/// (and a Postgres model's columns) name.
fn render_table_access(out: &mut String, access: &TableAccessSpec) {
    for (constant, list) in [
        ("TABLE_CREATE", &access.create),
        ("TABLE_READ", &access.read),
        ("TABLE_UPDATE", &access.update),
        ("TABLE_DELETE", &access.delete),
    ] {
        let _ = writeln!(
            out,
            "const {constant}: PermissionList = {};",
            list_literal(list)
        );
    }
}

fn render_database_model(
    model: &DatabaseModelSpec,
    names: &ModelNames,
    by_table: &BTreeMap<&str, &ModelNames>,
    include_all_columns: bool,
) -> Result<String, TsSdkError> {
    let column_names: BTreeSet<&str> = model.columns.iter().map(|c| c.name.as_str()).collect();
    if let Some(relation) = model
        .relations
        .iter()
        .find(|r| column_names.contains(r.property_name.as_str()))
    {
        return Err(TsSdkError::PropertyCollision {
            model: model.class_name.clone(),
            property: relation.property_name.clone(),
        });
    }

    // For public models, keep only the columns the API takes or hands out, and the relations not
    // stored in a column nobody may set, read or change. For master-admin/internal models (empty
    // table ACLs, exported separately via `@oneuptime/sdk/internal`), include all columns and
    // relations because master admins access every field.
    let columns: Vec<&DatabaseColumnSpec> = if include_all_columns {
        model.columns.iter().collect()
    } else {
        model.columns.iter().filter(|c| c.is_used()).collect()
    };
    let relations: Vec<&RelationSpec> = if include_all_columns {
        model.relations.iter().collect()
    } else {
        let closed: BTreeSet<&str> = model
            .columns
            .iter()
            .filter(|c| !c.has_access())
            .map(|c| c.name.as_str())
            .collect();
        model
            .relations
            .iter()
            .filter(|r| {
                if r.has_declared_access_control || r.has_access() {
                    r.has_access()
                } else if r.property_name == LAST_MODIFIED_BY_USER_RELATION {
                    false
                } else {
                    r.join_column
                        .as_deref()
                        .is_none_or(|column| !closed.contains(column))
                }
            })
            .collect()
    };

    let mut json_imports: BTreeSet<&str> = BTreeSet::new();
    let mut model_imports: BTreeMap<String, String> = BTreeMap::new();
    let mut fields = String::new();
    for column in &columns {
        let ts = pg_ts_type(column.column_type.as_deref(), &column.sql_type);
        json_imports.extend(ts.json_import());
        let null = if column.nullable { " | null" } else { "" };
        let _ = writeln!(
            fields,
            "  {}?: {}{null};",
            property_key(&column.name),
            ts.as_typescript()
        );
    }
    for relation in &relations {
        let (ts, import, uses_json) = relation_type(relation, names, by_table);
        if let Some((model_name, import_path)) = import {
            model_imports.insert(model_name, import_path);
        }
        if uses_json {
            json_imports.insert("JSONObject");
        }
        let _ = writeln!(
            fields,
            "  {}?: {ts};",
            property_key(&relation.property_name)
        );
    }

    let mut out = String::new();
    let _ = writeln!(out, "{GENERATED_HEADER}\n");
    render_imports(
        &mut out,
        &["DatabaseModelDescriptor", "PermissionList"],
        &json_imports,
        &model_imports,
    );
    let path = model.crud_api_path.as_deref().map_or_else(
        || "no API of its own".to_string(),
        |p| format!("the API at `/api{p}`"),
    );
    let access_note = if include_all_columns {
        "Internal/admin model (exported only via `@oneuptime/sdk/internal`, not the public SDK root): all columns and relations are included for OneUptime's own admin and account UIs."
    } else {
        "A column no permission may set, read\n * or change is not here, nor a relation stored in one: only OneUptime uses them."
    };
    let _ = write!(
        out,
        "\n/**\n * {}: a record of the Postgres table `{}`, with {}.\n *\n * Every field is optional: a read returns the fields it selected, and a write sends the\n * fields it sets. A field that can hold null says so. {access_note}\n */\nexport interface {} {{\n{fields}}}\n\n",
        comment_text(&model.singular_name),
        comment_text(&model.table_name),
        comment_text(&path),
        names.type_name,
    );

    let column_names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    let relation_names: Vec<&str> = relations.iter().map(|r| r.property_name.as_str()).collect();
    render_union(
        &mut out,
        &names.column(),
        &format!("The names of {}'s columns.", names.type_name),
        &column_names,
    );
    render_union(
        &mut out,
        &names.relation(),
        &format!("The names of {}'s relations.", names.type_name),
        &relation_names,
    );

    render_table_access(&mut out, &model.access);

    let flags = &model.flags;
    let _ = write!(
        out,
        "\n/** How the `{}` table is stored, read and written. */\nexport const {}: DatabaseModelDescriptor<\n  {},\n  {},\n  {}\n> = {{\n",
        comment_text(&model.table_name),
        names.descriptor(),
        names.type_name,
        names.column(),
        names.relation(),
    );
    let _ = writeln!(out, "  kind: \"Database\",");
    // A column or relation left out is named by none of the descriptor's fields either.
    let is_described = |name: &&str| column_names.contains(name) || relation_names.contains(name);
    for (key, value) in [
        ("className", Some(model.class_name.as_str())),
        ("tableName", Some(model.table_name.as_str())),
        ("singularName", Some(model.singular_name.as_str())),
        ("pluralName", Some(model.plural_name.as_str())),
        ("crudApiPath", model.crud_api_path.as_deref()),
        (
            "tenantColumn",
            model.tenant_column.as_deref().filter(&is_described),
        ),
        (
            "accessControlColumn",
            model.access_control_column.as_deref().filter(&is_described),
        ),
        (
            "slugifyColumn",
            model.slugify_column.as_deref().filter(&is_described),
        ),
        (
            "saveSlugToColumn",
            model.save_slug_to_column.as_deref().filter(&is_described),
        ),
    ] {
        let _ = writeln!(out, "  {key}: {},", optional_literal(value));
    }
    for (key, value) in [
        (
            "isMultiTenantQueryAllowed",
            flags.is_multi_tenant_query_allowed,
        ),
        (
            "allowUserQueryWithoutTenant",
            flags.allow_user_query_without_tenant,
        ),
        (
            "allowAccessIfSubscriptionIsUnpaid",
            flags.allow_access_if_subscription_is_unpaid,
        ),
        ("hasTimeOrderedIds", flags.has_time_ordered_ids),
        ("isOperationalResource", flags.is_operational_resource),
        ("requiresEnterprise", flags.requires_enterprise),
        ("enableDocumentation", flags.enable_documentation),
        ("enableMcp", flags.enable_mcp),
        ("enableAuditLog", flags.enable_audit_log),
    ] {
        let _ = writeln!(out, "  {key}: {value},");
    }
    let _ = writeln!(
        out,
        "  enableWorkflow: {{ create: {}, read: {}, update: {}, delete: {} }},",
        flags.workflow_create, flags.workflow_read, flags.workflow_update, flags.workflow_delete
    );
    out.push_str(TABLE_ACCESS_FIELD);

    out.push_str("  columns: {\n");
    for column in &columns {
        let _ = writeln!(
            out,
            "    {}: {},",
            property_key(&column.name),
            database_column_literal(column, &model.access)
        );
    }
    out.push_str("  },\n  relations: {\n");
    for relation in &relations {
        let _ = writeln!(
            out,
            "    {}: {},",
            property_key(&relation.property_name),
            relation_literal(relation, &model.access)
        );
    }
    out.push_str("  },\n};\n");
    Ok(out)
}

fn access_literal(
    create: &[String],
    read: &[String],
    update: &[String],
    table: &TableAccessSpec,
) -> Option<String> {
    let mut access = Vec::new();
    for (key, list, table_list, constant) in [
        ("create", create, &table.create, "TABLE_CREATE"),
        ("read", read, &table.read, "TABLE_READ"),
        ("update", update, &table.update, "TABLE_UPDATE"),
    ] {
        if list.is_empty() {
            continue;
        }
        if list == table_list.as_slice() {
            access.push(format!("{key}: {constant}"));
        } else {
            access.push(format!("{key}: {}", list_literal(list)));
        }
    }
    if access.is_empty() {
        None
    } else {
        Some(format!("access: {{ {} }}", access.join(", ")))
    }
}

fn database_column_literal(column: &DatabaseColumnSpec, table: &TableAccessSpec) -> String {
    let column_type = column.column_type.as_deref().unwrap_or(&column.sql_type);
    let ts = pg_ts_type(column.column_type.as_deref(), &column.sql_type);
    let mut parts = vec![
        format!("type: {}", string_literal(column_type)),
        format!("sqlType: {}", string_literal(&column.sql_type)),
        format!("tsType: {}", string_literal(ts.as_typescript())),
    ];
    for (key, set) in [
        ("nullable", column.nullable),
        ("required", column.required),
        ("primary", column.primary),
        ("unique", column.unique),
        ("computed", column.computed),
        ("encrypted", column.encrypted),
        ("hashed", column.hashed),
        ("secret", column.secret),
        ("shownOnce", column.shown_once),
    ] {
        if set {
            parts.push(format!("{key}: true"));
        }
    }
    if let Some(readers) = column.read_on_relation {
        parts.push(format!(
            "readOnRelation: {}",
            string_literal(readers.as_str())
        ));
    }
    // ou-schema-ir holds a length as a decimal number; anything else is not a length.
    if let Some(length) = column.length.as_deref().and_then(|l| l.parse::<u32>().ok()) {
        parts.push(format!("length: {length}"));
    }
    if let Some(mode) = column.server_owned.as_deref() {
        parts.push(format!("serverOwned: {}", string_literal(mode)));
    }
    if let Some(relation_column) = column.relation_column.as_deref() {
        parts.push(format!(
            "relationColumn: {}",
            string_literal(relation_column)
        ));
    }
    if let Some(access) = access_literal(&column.create, &column.read, &column.update, table) {
        parts.push(access);
    }
    format!("{{ {} }}", parts.join(", "))
}

fn relation_literal(relation: &RelationSpec, table: &TableAccessSpec) -> String {
    let mut parts = vec![
        format!("type: {}", string_literal(&relation.relation_type)),
        format!("target: {}", string_literal(&relation.target_table)),
    ];
    if let Some(join_column) = relation.join_column.as_deref() {
        parts.push(format!("joinColumn: {}", string_literal(join_column)));
    }
    if let Some(join_table) = relation.join_table.as_deref() {
        parts.push(format!("joinTable: {}", string_literal(join_table)));
    }
    if relation.nullable {
        parts.push("nullable: true".to_string());
    }
    if let Some(on_delete) = relation.on_delete.as_deref() {
        parts.push(format!("onDelete: {}", string_literal(on_delete)));
    }
    if let Some(access) = access_literal(&relation.create, &relation.read, &relation.update, table)
    {
        parts.push(access);
    }
    format!("{{ {} }}", parts.join(", "))
}

fn render_analytics_model(model: &AnalyticsModelSpec, names: &ModelNames) -> String {
    let columns: Vec<&AnalyticsColumnSpec> =
        model.columns.iter().filter(|c| c.has_access()).collect();
    let mut json_imports: BTreeSet<&str> = BTreeSet::new();
    let mut fields = String::new();
    for column in &columns {
        let ts = ch_ts_type(&column.column_type);
        json_imports.extend(ts.json_import());
        let null = if ch_is_nullable(&column.clickhouse_type) {
            " | null"
        } else {
            ""
        };
        let _ = writeln!(
            fields,
            "  {}?: {}{null};",
            property_key(&column.key),
            ts.as_typescript()
        );
    }

    let mut out = String::new();
    let _ = writeln!(out, "{GENERATED_HEADER}\n");
    render_imports(
        &mut out,
        &["AnalyticsModelDescriptor", "PermissionList"],
        &json_imports,
        &BTreeMap::new(),
    );
    let path = model.crud_api_path.as_deref().map_or_else(
        || "no API of its own".to_string(),
        |p| format!("the API at `/api{p}`"),
    );
    let _ = write!(
        out,
        "\n/**\n * {}: a record of the ClickHouse table `{}`, with {}.\n *\n * Every field is optional: a read returns the fields it selected. A field that can hold\n * null says so. A column no permission may set, read or change is not here: only OneUptime\n * uses it.\n */\nexport interface {} {{\n{fields}}}\n\n",
        comment_text(&model.singular_name),
        comment_text(&model.table_name),
        comment_text(&path),
        names.type_name,
    );
    let column_names: Vec<&str> = columns.iter().map(|c| c.key.as_str()).collect();
    render_union(
        &mut out,
        &names.column(),
        &format!("The names of {}'s columns.", names.type_name),
        &column_names,
    );

    let tenant_column = columns
        .iter()
        .find(|c| c.is_tenant_id)
        .map(|c| c.key.as_str());
    render_table_access(&mut out, &model.access);
    let _ = write!(
        out,
        "\n/** How the `{}` table is read. */\nexport const {}: AnalyticsModelDescriptor<\n  {},\n  {}\n> = {{\n",
        comment_text(&model.table_name),
        names.descriptor(),
        names.type_name,
        names.column(),
    );
    let _ = writeln!(out, "  kind: \"AnalyticsDatabase\",");
    for (key, value) in [
        ("className", Some(model.class_name.as_str())),
        ("tableName", Some(model.table_name.as_str())),
        ("singularName", Some(model.singular_name.as_str())),
        ("pluralName", Some(model.plural_name.as_str())),
        ("crudApiPath", model.crud_api_path.as_deref()),
        ("tenantColumn", tenant_column),
        (
            "defaultSortColumn",
            Some(model.default_sort_column.as_str()),
        ),
    ] {
        let _ = writeln!(out, "  {key}: {},", optional_literal(value));
    }
    let _ = writeln!(out, "  primaryKeys: {},", list_literal(&model.primary_keys));
    let _ = writeln!(out, "  sortKeys: {},", list_literal(&model.sort_keys));
    for (key, value) in [
        ("enableDocumentation", model.enable_documentation),
        ("enableMcp", model.enable_mcp),
        ("isOperationalResource", model.is_operational_resource),
    ] {
        let _ = writeln!(out, "  {key}: {value},");
    }
    out.push_str(TABLE_ACCESS_FIELD);
    out.push_str("  columns: {\n");
    for column in &columns {
        let _ = writeln!(
            out,
            "    {}: {},",
            property_key(&column.key),
            analytics_column_literal(column, &model.access)
        );
    }
    out.push_str("  },\n};\n");
    out
}

fn analytics_column_literal(column: &AnalyticsColumnSpec, table: &TableAccessSpec) -> String {
    let mut parts = vec![
        format!("type: {}", string_literal(&column.column_type)),
        format!(
            "tsType: {}",
            string_literal(ch_ts_type(&column.column_type).as_typescript())
        ),
    ];
    for (key, set) in [
        ("nullable", ch_is_nullable(&column.clickhouse_type)),
        ("required", column.required),
        ("tenantId", column.is_tenant_id),
    ] {
        if set {
            parts.push(format!("{key}: true"));
        }
    }
    if let Some(default_expression) = column.default_expression.as_deref() {
        parts.push(format!(
            "defaultExpression: {}",
            string_literal(default_expression)
        ));
    }
    if let Some(access) = access_literal(&column.create, &column.read, &column.update, table) {
        parts.push(access);
    }
    format!("{{ {} }}", parts.join(", "))
}

/// The comment lines naming the models of one kind the SDK leaves out (`label`: "Postgres"),
/// wrapped to 100 columns.
fn render_left_out(out: &mut String, label: &str, class_names: &[&str]) {
    if class_names.is_empty() {
        let _ = writeln!(out, " * {label}: none.");
        return;
    }
    let mut line = format!(" * {label} ({}):", class_names.len());
    for (index, name) in class_names.iter().enumerate() {
        let end = if index + 1 == class_names.len() {
            "."
        } else {
            ","
        };
        let word = format!(" {}{end}", comment_text(name));
        if line.len() + word.len() > 100 {
            let _ = writeln!(out, "{line}");
            line = " *  ".to_string();
        }
        line.push_str(&word);
    }
    let _ = writeln!(out, "{line}");
}

fn render_index(
    database: &[ModelNames],
    analytics: &[ModelNames],
    left_out_database: &[&str],
    left_out_analytics: &[&str],
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{GENERATED_HEADER}\n");
    out.push_str("/*\n * The models some permission may use through the API. Left out are those no permission may\n * create, read, update or delete - their table access lists are all empty, so the API lets only\n * OneUptime itself and a server admin reach them. A relation to one of them is typed `JSONObject`.\n * Left out of a model are the columns no permission may set, read or change - unless a create\n * answers one once, or a relation read may return it - and the relations stored in them.\n *\n");
    render_left_out(&mut out, "Postgres", left_out_database);
    out.push_str(" *\n");
    render_left_out(&mut out, "ClickHouse", left_out_analytics);
    out.push_str(" */\n\n");
    out.push_str("import type {\n  AnyAnalyticsModelDescriptor,\n  AnyDatabaseModelDescriptor,\n} from \"../runtime/Descriptor\";\n");
    for names in database.iter().chain(analytics) {
        let _ = writeln!(
            out,
            "import {{ {} }} from \"./{}\";",
            names.descriptor(),
            names.module()
        );
    }
    out.push('\n');
    for names in database.iter().chain(analytics) {
        let _ = writeln!(out, "export * from \"./{}\";", names.module());
    }
    out.push_str("\n/** Every Postgres model's descriptor, in table-name order. */\nexport const DATABASE_MODEL_DESCRIPTORS: ReadonlyArray<AnyDatabaseModelDescriptor> = [\n");
    for names in database {
        let _ = writeln!(out, "  {},", names.descriptor());
    }
    out.push_str("];\n\n/** Every ClickHouse model's descriptor, in table-name order. */\nexport const ANALYTICS_MODEL_DESCRIPTORS: ReadonlyArray<AnyAnalyticsModelDescriptor> = [\n");
    for names in analytics {
        let _ = writeln!(out, "  {},", names.descriptor());
    }
    out.push_str("];\n");
    out
}

fn render_internal_index(internal: &[ModelNames]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{GENERATED_HEADER}\n");
    out.push_str("/*\n * Internal/admin Postgres models imported by OneUptime's own frontends (AdminDashboard,\n * Dashboard, Accounts). These models have empty table access lists and are intentionally\n * excluded from the public `@oneuptime/sdk` root (`src/generated/Index.ts`); import them\n * only through `@oneuptime/sdk/internal`. Security Events vaults and all other internal\n * tables remain completely excluded.\n */\n\n");
    out.push_str("import type { AnyDatabaseModelDescriptor } from \"../../runtime/Descriptor\";\n");
    for names in internal {
        let _ = writeln!(
            out,
            "import {{ {} }} from \"./{}\";",
            names.descriptor(),
            names.type_name
        );
    }
    out.push('\n');
    for names in internal {
        let _ = writeln!(out, "export * from \"./{}\";", names.type_name);
    }
    out.push_str("\n/** Every UI-used internal/admin Postgres model's descriptor, in table-name order. */\nexport const INTERNAL_DATABASE_MODEL_DESCRIPTORS: ReadonlyArray<AnyDatabaseModelDescriptor> = [\n");
    for names in internal {
        let _ = writeln!(out, "  {},", names.descriptor());
    }
    out.push_str("];\n");
    out
}

/// Generates the SDK's `src/generated` tree (paths relative to the SDK package) from model
/// specifications: every model some permission may use through the API (exported from
/// `src/generated/Index.ts`), plus `src/generated/InternalModels/` for any empty-ACL Postgres
/// models named in `internal_allowlist` (exported separately via `@oneuptime/sdk/internal`).
/// `src/generated` is owned: a file in it the models no longer produce is stale.
pub fn generate_ts_sdk_with_internal(
    database: &[DatabaseModelSpec],
    analytics: &[AnalyticsModelSpec],
    internal_allowlist: &[&str],
) -> Result<GeneratedFiles, TsSdkError> {
    let (database, left_out_database): (Vec<&DatabaseModelSpec>, Vec<&DatabaseModelSpec>) =
        database.iter().partition(|m| !m.access.is_empty());
    let (analytics, left_out_analytics): (Vec<&AnalyticsModelSpec>, Vec<&AnalyticsModelSpec>) =
        analytics.iter().partition(|m| !m.access.is_empty());
    let allowlist: BTreeSet<&str> = internal_allowlist.iter().copied().collect();
    let internal_database: Vec<&DatabaseModelSpec> = left_out_database
        .iter()
        .copied()
        .filter(|m| allowlist.contains(m.class_name.as_str()))
        .collect();

    let database_names: Vec<ModelNames> = database
        .iter()
        .map(|m| ModelNames::new(&m.class_name, DATABASE_MODELS_DIRECTORY))
        .collect();
    let analytics_names: Vec<ModelNames> = analytics
        .iter()
        .map(|m| ModelNames::new(&m.class_name, ANALYTICS_MODELS_DIRECTORY))
        .collect();
    let internal_names: Vec<ModelNames> = internal_database
        .iter()
        .map(|m| ModelNames::new(&m.class_name, INTERNAL_MODELS_DIRECTORY))
        .collect();

    let all: Vec<ModelNames> = database_names
        .iter()
        .chain(&analytics_names)
        .chain(&internal_names)
        .cloned()
        .collect();
    check_names(&all)?;

    // Public models see only public targets: a relation from a public model to an internal or
    // excluded model stays `JSONObject` so public SDK files never import `InternalModels/`.
    let public_by_table: BTreeMap<&str, &ModelNames> = database
        .iter()
        .zip(&database_names)
        .map(|(model, names)| (model.table_name.as_str(), names))
        .collect();

    // Internal models may relate to public models (`../DatabaseModels/...`) and sibling internal
    // models (`./...`).
    let mut internal_by_table: BTreeMap<&str, &ModelNames> = public_by_table.clone();
    for (model, names) in internal_database.iter().zip(&internal_names) {
        internal_by_table.insert(model.table_name.as_str(), names);
    }

    let mut files = GeneratedFiles::new();
    files.own_directory(GENERATED_DIRECTORY);
    for (model, names) in database.iter().zip(&database_names) {
        files.insert(
            names.file_path(),
            render_database_model(model, names, &public_by_table, false)?,
        );
    }
    for (model, names) in analytics.iter().zip(&analytics_names) {
        files.insert(names.file_path(), render_analytics_model(model, names));
    }
    if !internal_database.is_empty() {
        for (model, names) in internal_database.iter().zip(&internal_names) {
            files.insert(
                names.file_path(),
                render_database_model(model, names, &internal_by_table, true)?,
            );
        }
        files.insert(
            format!("{GENERATED_DIRECTORY}/{INTERNAL_MODELS_DIRECTORY}/Index.ts"),
            render_internal_index(&internal_names),
        );
    }
    let left_out_database: Vec<&str> = left_out_database
        .iter()
        .map(|m| m.class_name.as_str())
        .collect();
    let left_out_analytics: Vec<&str> = left_out_analytics
        .iter()
        .map(|m| m.class_name.as_str())
        .collect();
    files.insert(
        format!("{GENERATED_DIRECTORY}/Index.ts"),
        render_index(
            &database_names,
            &analytics_names,
            &left_out_database,
            &left_out_analytics,
        ),
    );
    Ok(files)
}

/// Generates the SDK's `src/generated` tree (paths relative to the SDK package) from model
/// specifications using the canonical [`UI_INTERNAL_DATABASE_MODELS`] allowlist.
pub fn generate_ts_sdk(
    database: &[DatabaseModelSpec],
    analytics: &[AnalyticsModelSpec],
) -> Result<GeneratedFiles, TsSdkError> {
    generate_ts_sdk_with_internal(database, analytics, UI_INTERNAL_DATABASE_MODELS)
}

/// Generates the SDK's `src/generated` tree from every model in ou-schema-ir.
pub fn generate_ts_sdk_from_schema_ir() -> Result<GeneratedFiles, TsSdkError> {
    let (database, analytics) = schema_ir_models();
    generate_ts_sdk(&database, &analytics)
}

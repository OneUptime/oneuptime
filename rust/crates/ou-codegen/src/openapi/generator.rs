//! OpenAPI 3.1 / 3.0.0 schema and path generation for PostgreSQL and ClickHouse models.

use bytes::Bytes;
use ou_schema_ir::{
    api_resource_category, is_after_create_column_kept_from_updates,
    is_pg_column_required_in_create_schema, is_pg_relation_required_in_create_schema,
    is_valid_openapi_spec_group, table_matches_openapi_groups, ChTableDescriptor,
    PgTableDescriptor, CH_TABLES, PG_TABLES,
};
use std::collections::BTreeMap;

use super::columns::{
    ch_column_schema, pg_column_schema, pg_list_schema, shared_column_schemas, Way,
};
use super::*;

fn build_shared_components(
    version: OpenApiVersion,
) -> (
    BTreeMap<String, serde_json::Value>,
    BTreeMap<String, serde_json::Value>,
) {
    let mut schemas = BTreeMap::new();
    schemas.insert(
        "ReadableColumnsOnly".to_string(),
        serde_json::json!({
            "type": "boolean",
            "description": "Leave the selected fields your permissions do not let you read out of the answer, rather than refuse the request for the first of them."
        }),
    );
    schemas.insert(
        "ListLimit".to_string(),
        serde_json::json!({
            "type": "integer",
            "description": "Maximum number of items to return. Defaults to 10.",
            "default": 10,
            "minimum": 1,
            "maximum": 1000
        }),
    );
    schemas.insert(
        "ListSkip".to_string(),
        serde_json::json!({
            "type": "integer",
            "description": "Number of items to skip for pagination. Defaults to 0.",
            "default": 0,
            "minimum": 0
        }),
    );
    schemas.insert(
        "ListCountUpTo".to_string(),
        serde_json::json!({
            "type": "integer",
            "description": "Count the matching items no further than this, or than the end of the page if that is further. When more match, count is where it stopped and isCountCapped is true. Leave it out to count every matching item.",
            "minimum": 1
        }),
    );
    schemas.insert(
        "ListIsCountCapped".to_string(),
        serde_json::json!({
            "type": "boolean",
            "description": "True when the request set countUpTo and more items match than were counted: count is where the count stopped. Absent when count is exact."
        }),
    );
    let nullable_string = serde_json::Value::Object(schema_type(version, "string", true));
    schemas.insert(
        "CountByGroupAnswer".to_string(),
        serde_json::json!({
            "type": "object",
            "description": "How many of the records the query matches have each value of the fields named in groupBy: the largest groups first, at most 1,000 of them.",
            "properties": {
                "groups": {
                    "type": "array",
                    "maxItems": COUNT_BY_GROUP_MAX_GROUPS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "values": {
                                "type": "object",
                                "description": "The group's value of each field named in groupBy, by the field's name: an ID as text, a date as ISO text, null for none.",
                                "additionalProperties": {
                                    "oneOf": [
                                        nullable_string,
                                        { "type": "number" },
                                        { "type": "boolean" }
                                    ]
                                }
                            },
                            "count": {
                                "type": "integer",
                                "minimum": 0,
                                "description": "How many of the matched records have those values."
                            }
                        }
                    }
                },
                "hasMore": {
                    "type": "boolean",
                    "description": "True when there were more groups: the smallest are left out."
                }
            }
        }),
    );
    schemas.insert(
        "SortOrder".to_string(),
        serde_json::json!({
            "type": "string",
            "enum": ["ASC", "DESC"],
            "description": "Sort direction: ascending (ASC) or descending (DESC)."
        }),
    );

    schemas.insert(
        "QueryFilterPresence".to_string(),
        build_query_filter_schema(
            None,
            QueryOperatorFamily::Presence,
            "Null/not-null presence filter.",
        ),
    );
    schemas.insert(
        "QueryFilterCommon".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "string" })),
            QueryOperatorFamily::Common,
            "Exact value or comparison operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterBoolean".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "boolean" })),
            QueryOperatorFamily::Common,
            "Boolean value or comparison operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterId".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "string", "format": "uuid" })),
            QueryOperatorFamily::Id,
            "Identifier value or ID query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterText".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "string" })),
            QueryOperatorFamily::Text,
            "Text value or text/search query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterNumber".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "number" })),
            QueryOperatorFamily::Range,
            "Numeric value or range query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterDate".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "string", "format": "date-time" })),
            QueryOperatorFamily::Range,
            "ISO 8601 date-time value or date range query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterJson".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "object" })),
            QueryOperatorFamily::Json,
            "JSON object value or JSON query operator filter.",
        ),
    );
    schemas.insert(
        "QueryFilterEntityArray".to_string(),
        build_query_filter_schema(
            Some(serde_json::json!({ "type": "array", "items": { "type": "string", "format": "uuid" } })),
            QueryOperatorFamily::EntityArray,
            "Related entity ID list or inclusion query operator filter.",
        ),
    );

    schemas.extend(shared_column_schemas(version));

    let mut responses = BTreeMap::new();
    for (name, desc) in [
        (
            "BadRequest",
            "Bad request. This response indicates that the request was malformed or contained invalid data.",
        ),
        (
            "Unauthorized",
            "Unauthorized. This response indicates that the request requires user authentication.",
        ),
        (
            "PaymentRequired",
            "Payment Required. This response indicates that the request requires payment or a valid subscription.",
        ),
        (
            "Forbidden",
            "Forbidden. This response indicates that the server understood the request, but refuses to authorize it.",
        ),
        (
            "NotFound",
            "Not Found. The requested resource was not found, belongs to another project, or is not readable by the caller.",
        ),
        (
            "ProjectNotFound",
            "Project not found. This response indicates that the requested project does not exist or is not accessible.",
        ),
        (
            "RequestTimeout",
            "Request Timeout. This response indicates that the server timed out waiting for the request.",
        ),
        (
            "ServerUnreachable",
            "Unable to reach server. This response indicates that the server is currently unreachable or down.",
        ),
        (
            "NotAuthorized",
            "Not Authorized. This response indicates that the caller does not have permission for this operation.",
        ),
        (
            "InternalServerError",
            "Internal Server Error. An unexpected error occurred on the server.",
        ),
    ] {
        responses.insert(
            name.to_string(),
            serde_json::json!({
                "description": desc,
                "content": {
                    "application/json": {
                        "schema": {
                            "type": "object",
                            "properties": { "error": { "type": "string" } }
                        }
                    }
                }
            }),
        );
    }
    (schemas, responses)
}

fn standard_error_responses(include_not_found: bool) -> serde_json::Map<String, serde_json::Value> {
    let mut r = serde_json::Map::new();
    r.insert(
        "400".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/BadRequest" }),
    );
    r.insert(
        "401".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/Unauthorized" }),
    );
    r.insert(
        "402".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/PaymentRequired" }),
    );
    r.insert(
        "403".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/Forbidden" }),
    );
    if include_not_found {
        r.insert(
            "404".to_string(),
            serde_json::json!({ "$ref": "#/components/responses/NotFound" }),
        );
    }
    r.insert(
        "405".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/ProjectNotFound" }),
    );
    r.insert(
        "408".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/RequestTimeout" }),
    );
    r.insert(
        "415".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/ServerUnreachable" }),
    );
    r.insert(
        "422".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/NotAuthorized" }),
    );
    r.insert(
        "500".to_string(),
        serde_json::json!({ "$ref": "#/components/responses/InternalServerError" }),
    );
    r
}

/// Builds a complete deterministic OpenAPI 3.1 or 3.0.0 specification from `ou-schema-ir`.
pub fn generate_openapi_spec(
    options: &OpenApiBuildOptions,
) -> Result<GeneratedOpenApiSpec, OpenApiError> {
    if let Some(ref groups) = options.groups {
        for g in groups {
            if !is_valid_openapi_spec_group(g) {
                return Err(OpenApiError::UnknownGroup(g.clone()));
            }
        }
    }

    let (mut schemas, responses) = build_shared_components(options.version);
    let mut paths: BTreeMap<String, serde_json::Map<String, serde_json::Value>> = BTreeMap::new();
    let mut tags: Vec<serde_json::Value> = Vec::new();
    let mut pg_model_count = 0usize;
    let mut ch_model_count = 0usize;

    // 1. PostgreSQL models (already sorted in ou-schema-ir!)
    for table in PG_TABLES {
        let Some(raw_base) = table.crud_api_path.filter(|_| table.enable_documentation) else {
            continue;
        };
        if let Some(ref filter) = options.groups {
            if !table_matches_openapi_groups(table.table_name, filter.iter().map(String::as_str)) {
                continue;
            }
        }
        let cat = api_resource_category(table.table_name);

        pg_model_count += 1;
        emit_pg_model(
            table,
            raw_base,
            cat,
            options.version,
            &mut schemas,
            &mut paths,
            &mut tags,
        );
    }

    // 2. ClickHouse telemetry analytics models (tagged x-oneuptime-telemetry: true)
    for ch_table in CH_TABLES {
        let Some(raw_base) = ch_table.crud_api_path else {
            continue;
        };
        if let Some(ref filter) = options.groups {
            if !table_matches_openapi_groups(ch_table.table_name, filter.iter().map(String::as_str))
            {
                continue;
            }
        }
        let cat = api_resource_category(ch_table.table_name);
        ch_model_count += 1;
        emit_ch_model(
            ch_table,
            raw_base,
            cat,
            options.version,
            &mut schemas,
            &mut paths,
            &mut tags,
        );
    }

    tags.sort_by(|a, b| {
        let a_key = (
            a.get("name").and_then(|v| v.as_str()).unwrap_or(""),
            a.get("x-oneuptime-table")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        );
        let b_key = (
            b.get("name").and_then(|v| v.as_str()).unwrap_or(""),
            b.get("x-oneuptime-table")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        );
        a_key.cmp(&b_key)
    });

    let paths_map: serde_json::Map<String, serde_json::Value> = paths
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::Object(v)))
        .collect();
    let schemas_map: serde_json::Map<String, serde_json::Value> = schemas.into_iter().collect();
    let responses_map: serde_json::Map<String, serde_json::Value> = responses.into_iter().collect();

    let mut root = serde_json::Map::new();
    root.insert(
        "openapi".to_string(),
        serde_json::Value::String(options.version.as_str().to_string()),
    );
    if options.version == OpenApiVersion::V3_1 {
        root.insert(
            "jsonSchemaDialect".to_string(),
            serde_json::json!("https://spec.openapis.org/oas/3.1/dialect/base"),
        );
    }
    let (info_title, info_description) = match &options.groups {
        Some(groups) if !groups.is_empty() => {
            let joined = groups.iter().cloned().collect::<Vec<_>>().join(", ");
            (
                format!("OneUptime OpenAPI Specification ({joined})"),
                format!("Scoped OpenAPI specification for OneUptime covering the {joined} resource group(s). Pass ?group=<name> to filter or omit it for the complete specification."),
            )
        }
        _ => (
            "OneUptime OpenAPI Specification".to_string(),
            "OpenAPI specification for OneUptime. This document describes the API endpoints, request and response formats, and other details necessary for developers to interact with the OneUptime API.".to_string(),
        ),
    };
    root.insert(
        "info".to_string(),
        serde_json::json!({
            "title": info_title,
            "version": options.api_version,
            "description": info_description
        }),
    );
    root.insert(
        "servers".to_string(),
        serde_json::json!([{ "url": options.server_url, "description": "API Server" }]),
    );
    root.insert(
        "security".to_string(),
        serde_json::json!([{ "ApiKey": [] }]),
    );
    root.insert("tags".to_string(), serde_json::Value::Array(tags));
    root.insert("paths".to_string(), serde_json::Value::Object(paths_map));
    root.insert(
        "components".to_string(),
        serde_json::json!({
            "securitySchemes": {
                "ApiKey": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "APIKey",
                    "description": "API key for authentication. Required for all API requests."
                }
            },
            "schemas": schemas_map,
            "responses": responses_map
        }),
    );

    let document = serde_json::Value::Object(root);
    let json_vec = serde_json::to_vec(&document).map_err(encoding_error)?;
    let gzip_vec = deterministic_gzip(&json_vec)?;
    let json_sha256 = sha256_hex(&json_vec);
    let gzip_sha256 = sha256_hex(&gzip_vec);

    let generated = GeneratedOpenApiSpec {
        document,
        json_bytes: Bytes::from(json_vec),
        gzip_bytes: Bytes::from(gzip_vec),
        json_sha256,
        gzip_sha256,
        pg_model_count,
        ch_model_count,
    };
    generated.check_budget()?;
    Ok(generated)
}

/// What somebody may do to a model's records through the API.
struct ModelFlags {
    can_create: bool,
    can_read: bool,
    can_update: bool,
    can_delete: bool,
}

/// What the operations of a model say about its columns.
#[derive(Default)]
struct ModelSchemaMeta {
    shown_once_cols: Vec<&'static str>,
    /// The lists of related records an update changes, by field.
    editable_lists: Vec<&'static str>,
    group_by_cols: Vec<&'static str>,
    /// A telemetry table: a list of it may group, and takes no `countUpTo` and no
    /// `readableColumnsOnly`.
    is_telemetry: bool,
}

fn emit_pg_model(
    table: &PgTableDescriptor,
    raw_base: &str,
    cat: &'static str,
    version: OpenApiVersion,
    schemas: &mut BTreeMap<String, serde_json::Value>,
    paths: &mut BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    tags: &mut Vec<serde_json::Value>,
) {
    let flags = ModelFlags {
        can_create: !should_exclude_api_for_permissions(table.create_permissions()),
        can_read: !should_exclude_api_for_permissions(table.read_permissions()),
        can_update: !should_exclude_api_for_permissions(table.update_permissions()),
        can_delete: !should_exclude_api_for_permissions(table.delete_permissions()),
    };
    let base = normalize_crud_path(raw_base);
    let schema_name = table.table_name;
    let tag_name = api_singular_name(table.table_name, table.singular_name);
    tags.push(build_pg_model_tag(table, cat, tag_name));
    let meta = insert_pg_model_schemas(table, version, &flags, schemas);
    insert_read_paths(&base, schema_name, tag_name, &flags, &meta, paths);
    insert_write_paths(&base, schema_name, tag_name, &flags, &meta, paths);
}

fn build_pg_model_tag(
    table: &PgTableDescriptor,
    cat: &'static str,
    tag_name: &'static str,
) -> serde_json::Value {
    let mut tag_obj = serde_json::Map::new();
    tag_obj.insert("name".to_string(), serde_json::json!(tag_name));
    let tag_desc = table
        .table_description
        .filter(|d| !d.is_empty())
        .map_or_else(|| format!("API endpoints for {tag_name}"), str::to_string);
    tag_obj.insert("description".to_string(), serde_json::json!(tag_desc));
    tag_obj.insert(
        "x-oneuptime-table".to_string(),
        serde_json::json!(table.table_name),
    );
    tag_obj.insert("x-oneuptime-group".to_string(), serde_json::json!(cat));
    if let Some(former) = table.former_singular_name {
        tag_obj.insert("x-former-names".to_string(), serde_json::json!([former]));
    }
    if let Some(lo) = table.list_order {
        let mut lo_obj = serde_json::Map::new();
        lo_obj.insert("column".to_string(), serde_json::json!(lo.column));
        lo_obj.insert("descending".to_string(), serde_json::json!(lo.descending));
        lo_obj.insert("singular".to_string(), serde_json::json!(lo.singular));
        lo_obj.insert("plural".to_string(), serde_json::json!(lo.plural));
        lo_obj.insert("parent".to_string(), serde_json::json!(lo.parent));
        if let Some(same_as) = lo.same_as {
            lo_obj.insert("sameAs".to_string(), serde_json::json!(same_as));
        }
        if let Some(inserts_above) = lo.inserts_above {
            lo_obj.insert("insertsAbove".to_string(), serde_json::json!(inserts_above));
        }
        let keeps = lo.keeps_in_order();
        if !keeps.is_empty() {
            lo_obj.insert("keepsInOrder".to_string(), serde_json::json!(keeps));
        }
        tag_obj.insert(
            "x-oneuptime-list-order".to_string(),
            serde_json::Value::Object(lo_obj),
        );
    }
    serde_json::Value::Object(tag_obj)
}

fn insert_pg_model_schemas(
    table: &PgTableDescriptor,
    version: OpenApiVersion,
    flags: &ModelFlags,
    schemas: &mut BTreeMap<String, serde_json::Value>,
) -> ModelSchemaMeta {
    let schema_name = table.table_name;
    let mut model_props = serde_json::Map::new();
    let mut read_props = serde_json::Map::new();
    let mut create_props = serde_json::Map::new();
    let mut create_required: Vec<&'static str> = Vec::new();
    let mut update_props = serde_json::Map::new();
    let mut created_props = serde_json::Map::new();
    let mut query_props = serde_json::Map::new();
    let mut select_props = serde_json::Map::new();
    let mut sort_props = serde_json::Map::new();
    let mut shown_once_cols: Vec<&'static str> = Vec::new();
    let mut editable_lists: Vec<&'static str> = Vec::new();
    let sort_order = serde_json::json!({ "$ref": "#/components/schemas/SortOrder" });

    for col in table.columns() {
        let name = || col.name.to_string();
        let answered = pg_column_schema(table, col, version, Way::Answered);
        if col.shown_once {
            shown_once_cols.push(col.name);
            created_props.insert(name(), answered);
        } else if is_readable_column(table, col) {
            // A create answers what a read does, also what the documentation leaves out.
            model_props.insert(name(), answered.clone());
            read_props.insert(name(), answered.clone());
            created_props.insert(name(), answered);
            if is_documented_column(table, col) {
                query_props.insert(
                    name(),
                    serde_json::json!({ "$ref": pg_query_filter_ref(col) }),
                );
                select_props.insert(name(), serde_json::json!({ "type": "boolean" }));
                if is_sortable_pg_column(col) {
                    sort_props.insert(name(), sort_order.clone());
                }
            }
        }
        if col.primary || col.hide_column_in_documentation || is_written_only_by_oneuptime(col) {
            continue;
        }
        let is_open_to =
            |operation| !effective_column_permissions(table, col, operation).is_empty();
        if is_open_to(DatabaseRequestType::Create) {
            create_props.insert(name(), pg_column_schema(table, col, version, Way::Sent));
            if is_pg_column_required_in_create_schema(table, col) {
                create_required.push(col.name);
            }
        }
        // A column OneUptime keeps once the record exists is in the update schema once the
        // record's update hooks move the record for it, as Node's service did.
        if is_open_to(DatabaseRequestType::Update)
            && !is_after_create_column_kept_from_updates(table.table_name, col)
        {
            update_props.insert(name(), pg_column_schema(table, col, version, Way::Sent));
        }
    }

    // The lists of related records (`labels`, `ownerUsers`), and the relations of one record a
    // sort may go through (monitors by `currentMonitorStatus.priority`).
    for rel in table.relations() {
        let name = || rel.property_name.to_string();
        let is_open_to = |operation| is_relation_open_to(table, rel, operation);
        if rel.relation_type == "many-to-one" {
            if is_open_to(DatabaseRequestType::Read) {
                if let Some(rel_sort) = ensure_relation_sort_schema(rel.target_table, schemas) {
                    sort_props.insert(
                        name(),
                        serde_json::json!({ "$ref": format!("#/components/schemas/{rel_sort}") }),
                    );
                }
            }
            continue;
        }
        if rel.relation_type != "many-to-many" {
            continue;
        }
        let list = pg_list_schema(rel, version);
        if is_open_to(DatabaseRequestType::Read) {
            model_props.insert(name(), list.clone());
            read_props.insert(name(), list.clone());
            created_props.insert(name(), list.clone());
            query_props.insert(
                name(),
                serde_json::json!({ "$ref": "#/components/schemas/QueryFilterEntityArray" }),
            );
            let select_entry = ensure_relation_select_schema(rel.target_table, schemas)
                .map_or_else(
                    || serde_json::json!({ "type": "boolean" }),
                    |rel_select| {
                        serde_json::json!({
                            "oneOf": [
                                { "type": "boolean" },
                                { "$ref": format!("#/components/schemas/{rel_select}") }
                            ]
                        })
                    },
                );
            select_props.insert(name(), select_entry);
        }
        if rel.server_owned == Some("always") {
            continue;
        }
        if is_open_to(DatabaseRequestType::Create) {
            create_props.insert(name(), list.clone());
            if is_pg_relation_required_in_create_schema(rel) {
                create_required.push(rel.property_name);
            }
        }
        if is_open_to(DatabaseRequestType::Update) {
            update_props.insert(name(), list);
            editable_lists.push(rel.property_name);
        }
    }

    let has_shown_once = !shown_once_cols.is_empty();
    let group_by_cols = count_by_group_columns(table);

    schemas.insert(
        schema_name.to_string(),
        serde_json::json!({ "type": "object", "properties": model_props }),
    );
    if flags.can_read || flags.can_create || flags.can_update {
        schemas.insert(
            format!("{schema_name}ReadSchema"),
            serde_json::json!({
                "type": "object",
                "description": format!("Read schema for {schema_name}"),
                "additionalProperties": false,
                "properties": read_props
            }),
        );
    }
    if flags.can_create {
        let mut cs = serde_json::json!({
            "type": "object",
            "description": format!("Create schema for {schema_name}"),
            "additionalProperties": false,
            "properties": create_props
        });
        if !create_required.is_empty() {
            cs["required"] = serde_json::json!(create_required);
        }
        schemas.insert(format!("{schema_name}CreateSchema"), cs);
        if has_shown_once {
            schemas.insert(
                format!("{schema_name}CreatedSchema"),
                serde_json::json!({
                    "type": "object",
                    "description": format!("Created response schema for {schema_name} including shown-once fields."),
                    "additionalProperties": false,
                    "properties": created_props
                }),
            );
        }
    }
    if flags.can_update {
        schemas.insert(
            format!("{schema_name}UpdateSchema"),
            serde_json::json!({
                "type": "object",
                "description": format!("Update schema for {schema_name}"),
                "additionalProperties": false,
                "properties": update_props
            }),
        );
    }
    if flags.can_delete {
        schemas.insert(
            format!("{schema_name}DeleteSchema"),
            serde_json::json!({
                "type": "object",
                "description": format!("Delete schema for {schema_name}"),
                "additionalProperties": false,
                "properties": {
                    "_id": { "$ref": "#/components/schemas/RecordId" }
                }
            }),
        );
    }
    schemas.insert(
        format!("{schema_name}QuerySchema"),
        serde_json::json!({
            "type": "object",
            "description": format!("Query filter schema for {schema_name}."),
            "properties": query_props
        }),
    );
    schemas.insert(
        format!("{schema_name}SelectSchema"),
        serde_json::json!({
            "type": "object",
            "description": format!("Select fields schema for {schema_name}: set each desired field to true."),
            "additionalProperties": false,
            "properties": select_props
        }),
    );
    schemas.insert(
        format!("{schema_name}SortSchema"),
        serde_json::json!({
            "type": "object",
            "description": format!("Sort schema for {schema_name}: a field and its order, or a relation of one record and a field of the related record."),
            "additionalProperties": false,
            "properties": sort_props
        }),
    );
    if !group_by_cols.is_empty() {
        schemas.insert(
            format!("{schema_name}GroupBySchema"),
            serde_json::json!({
                "type": "array",
                "description": format!("Fields to group {schema_name} records by (from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} unique fields)."),
                "items": {
                    "type": "string",
                    "enum": group_by_cols
                },
                "minItems": 1,
                "maxItems": COUNT_BY_GROUP_MAX_COLUMNS,
                "uniqueItems": true
            }),
        );
    }

    ModelSchemaMeta {
        shown_once_cols,
        editable_lists,
        group_by_cols,
        is_telemetry: false,
    }
}

fn insert_read_paths(
    base: &str,
    schema_name: &'static str,
    tag_name: &'static str,
    flags: &ModelFlags,
    meta: &ModelSchemaMeta,
    paths: &mut BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
) {
    // POST {base}/get-list and POST {base}/count are emitted for every documented
    // model (matching legacy OpenAPIUtil.generateListApiSpec / generateCountApiSpec),
    // including CurrentUser-scoped models such as `User` so downstream generators
    // (e.g. Terraform's hand-written `oneuptime_user` data source) see the resource.
    let mut list_body = serde_json::json!({
        "query": { "$ref": format!("#/components/schemas/{schema_name}QuerySchema") },
        "select": { "$ref": format!("#/components/schemas/{schema_name}SelectSchema") },
        "sort": { "$ref": format!("#/components/schemas/{schema_name}SortSchema") },
        "limit": { "$ref": "#/components/schemas/ListLimit" },
        "skip": { "$ref": "#/components/schemas/ListSkip" }
    });
    let mut list_answer = serde_json::json!({
        "data": { "type": "array", "items": { "$ref": format!("#/components/schemas/{schema_name}") } },
        "count": { "type": "integer" }
    });
    let mut item_body = serde_json::json!({
        "select": { "$ref": format!("#/components/schemas/{schema_name}SelectSchema") }
    });
    if meta.is_telemetry {
        list_body["groupBy"] = serde_json::json!({ "$ref": format!("#/components/schemas/{schema_name}GroupBySchema") });
    } else {
        list_body["countUpTo"] =
            serde_json::json!({ "$ref": "#/components/schemas/ListCountUpTo" });
        list_answer["isCountCapped"] =
            serde_json::json!({ "$ref": "#/components/schemas/ListIsCountCapped" });
        for body in [&mut list_body, &mut item_body] {
            body["readableColumnsOnly"] =
                serde_json::json!({ "$ref": "#/components/schemas/ReadableColumnsOnly" });
        }
    }
    let mut resp_list = standard_error_responses(false);
    resp_list.insert(
        "200".to_string(),
        serde_json::json!({
            "description": "Successful response",
            "content": { "application/json": { "schema": { "type": "object", "properties": list_answer } } }
        }),
    );
    paths.entry(format!("{base}/get-list")).or_default().insert(
        "post".to_string(),
        serde_json::json!({
            "operationId": format!("list{schema_name}"),
            "summary": format!("List {tag_name}"),
            "description": format!("Endpoint to list all {tag_name} items"),
            "tags": [tag_name],
            "requestBody": {
                "required": false,
                "content": {
                    "application/json": {
                        "schema": { "type": "object", "properties": list_body }
                    }
                }
            },
            "responses": resp_list
        }),
    );

    // POST {base}/count
    let mut resp_count = standard_error_responses(false);
    resp_count.insert(
        "200".to_string(),
        serde_json::json!({
            "description": "Successful response",
            "content": { "application/json": { "schema": { "type": "object", "properties": { "count": { "type": "integer" } } } } }
        }),
    );
    paths.entry(format!("{base}/count")).or_default().insert(
        "post".to_string(),
        serde_json::json!({
            "operationId": format!("count{schema_name}"),
            "summary": format!("Count {tag_name}"),
            "description": format!("Endpoint to count {tag_name} items"),
            "tags": [tag_name],
            "requestBody": {
                "required": false,
                "content": {
                    "application/json": {
                        "schema": {
                            "type": "object",
                            "properties": {
                                "query": { "$ref": format!("#/components/schemas/{schema_name}QuerySchema") }
                            }
                        }
                    }
                }
            },
            "responses": resp_count
        }),
    );

    // POST {base}/count-by-group
    if !meta.group_by_cols.is_empty() {
        let mut resp_cbg = standard_error_responses(false);
        resp_cbg.insert(
            "200".to_string(),
            serde_json::json!({
                "description": "Successful response",
                "content": {
                    "application/json": {
                        "schema": { "$ref": "#/components/schemas/CountByGroupAnswer" }
                    }
                }
            }),
        );
        paths
            .entry(format!("{base}/count-by-group"))
            .or_default()
            .insert(
                "post".to_string(),
                serde_json::json!({
                    "operationId": format!("countByGroup{schema_name}"),
                    "summary": format!("Count {tag_name} by group"),
                    "description": format!("How many of the {tag_name} items the query matches have each value of the fields named in groupBy: from 1 to {COUNT_BY_GROUP_MAX_COLUMNS} of them, each once. A field you may not read is refused."),
                    "tags": [tag_name],
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "required": ["groupBy"],
                                    "properties": {
                                        "query": { "$ref": format!("#/components/schemas/{schema_name}QuerySchema") },
                                        "groupBy": { "$ref": format!("#/components/schemas/{schema_name}GroupBySchema") }
                                    }
                                }
                            }
                        }
                    },
                    "responses": resp_cbg
                }),
            );
    }

    if flags.can_read {
        // POST {base}/{id}/get-item
        let mut resp_item = standard_error_responses(true);
        resp_item.insert(
            "200".to_string(),
            serde_json::json!({
                "description": "Successful response",
                "content": { "application/json": { "schema": { "$ref": format!("#/components/schemas/{schema_name}") } } }
            }),
        );
        paths
            .entry(format!("{base}/{{id}}/get-item"))
            .or_default()
            .insert(
                "post".to_string(),
                serde_json::json!({
                    "operationId": format!("get{schema_name}"),
                    "summary": format!("Get {tag_name}"),
                    "description": format!("Endpoint to retrieve a single {tag_name} by ID"),
                    "tags": [tag_name],
                    "parameters": [{
                        "name": "id",
                        "in": "path",
                        "required": true,
                        "description": format!("ID of the {tag_name} to retrieve"),
                        "schema": { "type": "string", "format": "uuid" }
                    }],
                    "requestBody": {
                        "required": false,
                        "content": {
                            "application/json": {
                                "schema": { "type": "object", "properties": item_body }
                            }
                        }
                    },
                    "responses": resp_item
                }),
            );
    }
}

/// What an update changes entry by entry: the IDs for each of `lists`, by the list's field.
fn list_changes_schema(lists: &[&str], words: &str) -> serde_json::Value {
    let of_one_list = || {
        serde_json::json!({
            "type": "array",
            "items": { "type": "string", "format": "uuid" }
        })
    };
    let properties: serde_json::Map<String, serde_json::Value> = lists
        .iter()
        .map(|list| (list.to_string(), of_one_list()))
        .collect();
    serde_json::json!({
        "type": "object",
        "description": words,
        "additionalProperties": false,
        "properties": properties
    })
}

fn insert_write_paths(
    base: &str,
    schema_name: &'static str,
    tag_name: &'static str,
    flags: &ModelFlags,
    meta: &ModelSchemaMeta,
    paths: &mut BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
) {
    let has_shown_once = !meta.shown_once_cols.is_empty();
    if flags.can_create {
        let created_ref = if has_shown_once {
            format!("#/components/schemas/{schema_name}CreatedSchema")
        } else {
            format!("#/components/schemas/{schema_name}ReadSchema")
        };
        let create_desc = if has_shown_once {
            format!(
                "Endpoint to create a new {tag_name}. Its answer is the only one that holds {}: keep it from there. OneUptime keeps only its hash.",
                meta.shown_once_cols.join(", ")
            )
        } else {
            format!("Endpoint to create a new {tag_name}")
        };
        let mut created = serde_json::json!({
            "description": "Created successfully",
            "content": { "application/json": { "schema": { "$ref": created_ref } } }
        });
        if !meta.is_telemetry {
            created["headers"] = serde_json::json!({
                "X-OneUptime-Fields-Left-Out": {
                    "description": "The fields of the request the create left out because only OneUptime writes them, each by the name it was sent under, joined by a comma: the new record has OneUptime's value of each. Sent only when the create left one out.",
                    "schema": { "type": "string", "example": "createdByUserId, lastRollupAt" }
                }
            });
        }
        let mut resp_create = standard_error_responses(false);
        resp_create.insert("200".to_string(), created);
        paths.entry(base.to_owned()).or_default().insert(
            "post".to_string(),
            serde_json::json!({
                "operationId": format!("create{schema_name}"),
                "summary": format!("Create {tag_name}"),
                "description": create_desc,
                "tags": [tag_name],
                "requestBody": {
                    "required": true,
                    "content": { "application/json": { "schema": { "type": "object", "required": ["data"], "properties": { "data": { "$ref": format!("#/components/schemas/{schema_name}CreateSchema") } } } } }
                },
                "responses": resp_create
            }),
        );
    }

    if flags.can_update {
        let mut resp_upd = standard_error_responses(true);
        resp_upd.insert(
            "200".to_string(),
            serde_json::json!({
                "description": "Updated successfully. The answer is empty: get the record to read what changed.",
                "content": { "application/json": { "schema": { "type": "object" } } }
            }),
        );
        let mut update_body = serde_json::json!({
            "type": "object",
            "required": ["data"],
            "properties": {
                "data": { "$ref": format!("#/components/schemas/{schema_name}UpdateSchema") }
            }
        });
        let update_desc = if meta.editable_lists.is_empty() {
            format!("Endpoint to update an existing {tag_name}")
        } else {
            for (field, words) in [
                ("addToList", "The IDs of related records to add to each list, by the list's field. An entry the record has already changes nothing."),
                ("removeFromList", "The IDs of related records to take off each list, by the list's field. An entry the record does not have changes nothing."),
            ] {
                update_body["properties"][field] = list_changes_schema(&meta.editable_lists, words);
            }
            format!("Endpoint to update an existing {tag_name}. To add single entries to a list of related records, or take them off, without sending the whole list, send them in addToList and removeFromList, by the list's field: only those entries change, so one OneUptime adds at the same moment stays. A list is named in data or in these, not both.")
        };
        paths.entry(format!("{base}/{{id}}")).or_default().insert(
            "put".to_string(),
            serde_json::json!({
                "operationId": format!("update{schema_name}"),
                "summary": format!("Update {tag_name}"),
                "description": update_desc,
                "tags": [tag_name],
                "parameters": [{
                    "name": "id",
                    "in": "path",
                    "required": true,
                    "description": format!("ID of the {tag_name} to update"),
                    "schema": { "type": "string", "format": "uuid" }
                }],
                "requestBody": {
                    "required": true,
                    "content": { "application/json": { "schema": update_body } }
                },
                "responses": resp_upd
            }),
        );
    }

    if flags.can_delete {
        let mut resp_del = standard_error_responses(true);
        resp_del.insert(
            "200".to_string(),
            serde_json::json!({ "description": "Deleted successfully" }),
        );
        let mut delete_op = serde_json::json!({
            "operationId": format!("delete{schema_name}"),
            "summary": format!("Delete {tag_name}"),
            "description": format!("Endpoint to delete an existing {tag_name} by ID"),
            "tags": [tag_name],
            "parameters": [{
                "name": "id",
                "in": "path",
                "required": true,
                "description": format!("ID of the {tag_name} to delete"),
                "schema": { "type": "string", "format": "uuid" }
            }],
            "responses": resp_del
        });
        if let Some(delete_body) = delete_choices_request_body(schema_name) {
            delete_op["requestBody"] = delete_body;
        }
        paths
            .entry(format!("{base}/{{id}}"))
            .or_default()
            .insert("delete".to_string(), delete_op);
    }
}

fn emit_ch_model(
    table: &ChTableDescriptor,
    raw_base: &str,
    cat: &'static str,
    version: OpenApiVersion,
    schemas: &mut BTreeMap<String, serde_json::Value>,
    paths: &mut BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    tags: &mut Vec<serde_json::Value>,
) {
    let schema_name = table.table_name;
    let tag_name = if !table.singular_name.is_empty() {
        table.singular_name
    } else {
        table.table_name
    };
    let base = normalize_crud_path(raw_base);
    tags.push(serde_json::json!({
        "name": tag_name,
        "description": format!("API endpoints for {tag_name}"),
        "x-oneuptime-table": table.table_name,
        "x-oneuptime-telemetry": true,
        "x-oneuptime-group": cat
    }));
    let flags = ModelFlags {
        can_create: !should_exclude_api_for_permissions(table.create_permissions()),
        can_read: !should_exclude_api_for_permissions(table.read_permissions()),
        can_update: !should_exclude_api_for_permissions(table.update_permissions()),
        can_delete: !should_exclude_api_for_permissions(table.delete_permissions()),
    };
    let meta = ModelSchemaMeta {
        is_telemetry: true,
        ..ModelSchemaMeta::default()
    };
    insert_ch_model_schemas(table, version, &flags, schemas);
    insert_read_paths(&base, schema_name, tag_name, &flags, &meta, paths);
    insert_write_paths(&base, schema_name, tag_name, &flags, &meta, paths);
}

/// Whether a list of a telemetry table may be sorted by `col`: it holds one value, not a list or
/// a map.
fn is_sortable_ch_column(col: &ChColumnDescriptor) -> bool {
    !col.column_type.starts_with("Array")
        && !matches!(
            col.column_type,
            "JSON" | "JSON Array" | "Map(String, String)"
        )
}

/// Whether a list of a telemetry table may be grouped by `col`: its values repeat, as a name's
/// do and a measured number's or a moment's do not.
fn is_groupable_ch_column(col: &ChColumnDescriptor) -> bool {
    matches!(
        col.column_type,
        "Text" | "Object ID" | "Boolean" | "Number" | "UInt8" | "Date"
    )
}

fn insert_ch_model_schemas(
    table: &ChTableDescriptor,
    version: OpenApiVersion,
    flags: &ModelFlags,
    schemas: &mut BTreeMap<String, serde_json::Value>,
) {
    let schema_name = table.table_name;
    let mut read_props = serde_json::Map::new();
    let mut create_props = serde_json::Map::new();
    let mut create_required: Vec<&'static str> = Vec::new();
    let mut update_props = serde_json::Map::new();
    let mut query_props = serde_json::Map::new();
    let mut select_props = serde_json::Map::new();
    let mut sort_props = serde_json::Map::new();
    let mut group_by_props = serde_json::Map::new();
    let boolean = || serde_json::json!({ "type": "boolean" });
    for col in table.columns() {
        let name = || col.key.to_string();
        let is_readable = !col.read_permissions().is_empty();
        if is_readable {
            read_props.insert(name(), ch_column_schema(col, version, Way::Answered));
        }
        // Every reader of the table may name a row's ID and the time it came in.
        if is_readable || matches!(col.key, "_id" | "createdAt") {
            query_props.insert(
                name(),
                serde_json::json!({ "$ref": ch_query_filter_ref(col) }),
            );
            select_props.insert(name(), boolean());
            if is_sortable_ch_column(col) {
                sort_props.insert(
                    name(),
                    serde_json::json!({ "$ref": "#/components/schemas/SortOrder" }),
                );
            }
            if is_groupable_ch_column(col) {
                group_by_props.insert(name(), boolean());
            }
        }
        if !col.create_permissions().is_empty() {
            create_props.insert(name(), ch_column_schema(col, version, Way::Sent));
            if col.required && col.documented_default.is_none() && !col.is_tenant_id {
                create_required.push(col.key);
            }
        }
        if !col.update_permissions().is_empty() {
            update_props.insert(name(), ch_column_schema(col, version, Way::Sent));
        }
    }
    let mut insert = |suffix: &str, words: String, properties: serde_json::Value| {
        schemas.insert(
            format!("{schema_name}{suffix}"),
            serde_json::json!({
                "type": "object",
                "description": words,
                "additionalProperties": false,
                "properties": properties
            }),
        );
    };
    insert(
        "ReadSchema",
        format!("Read schema for {schema_name}"),
        serde_json::json!(read_props),
    );
    if flags.can_update {
        let words = if update_props.is_empty() {
            format!("Update schema for {schema_name}. No field can be updated: the API refuses an update of any field.")
        } else {
            format!("Update schema for {schema_name}")
        };
        insert("UpdateSchema", words, serde_json::json!(update_props));
    }
    insert(
        "QuerySchema",
        format!("Query filter schema for {schema_name}."),
        serde_json::json!(query_props),
    );
    insert(
        "SelectSchema",
        format!("Select fields schema for {schema_name}."),
        serde_json::json!(select_props),
    );
    insert(
        "SortSchema",
        format!("Sort schema for {schema_name}."),
        serde_json::json!(sort_props),
    );
    insert(
        "GroupBySchema",
        format!("Group-by fields schema for {schema_name}."),
        serde_json::json!(group_by_props),
    );
    if flags.can_create {
        insert(
            "CreateSchema",
            format!("Create schema for {schema_name}"),
            serde_json::json!(create_props),
        );
    }
    if let Some(create) = schemas.get_mut(&format!("{schema_name}CreateSchema")) {
        create["required"] = serde_json::json!(create_required);
    }
    schemas.insert(
        schema_name.to_string(),
        serde_json::json!({
            "type": "object",
            "x-oneuptime-telemetry": true,
            "properties": read_props
        }),
    );
}

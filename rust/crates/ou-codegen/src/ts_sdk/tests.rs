use super::render::{list_literal, optional_literal};
use super::*;
use flate2::read::GzDecoder;
use std::collections::BTreeSet;
use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Every `(sql_type, column_type)` pair the Postgres models use, with its TypeScript type.
const PG_EXPECTED: &[(&str, &str, TsType)] = &[
    ("bigint", "Big Number", TsType::Number),
    ("bigint", "Big Positive Number", TsType::Number),
    ("boolean", "Boolean", TsType::Boolean),
    ("bytea", "File", TsType::Bytes),
    ("decimal", "Number", TsType::Number),
    ("int4", "Number", TsType::Number),
    ("integer", "Number", TsType::Number),
    ("integer", "Positive Number", TsType::Number),
    ("jsonb", "JSON", TsType::JsonValue),
    ("jsonb", "Monitor Steps", TsType::JsonObject),
    ("smallint", "Small Number", TsType::Number),
    ("smallint", "Small Positive Number", TsType::Number),
    ("text", "CSS", TsType::String),
    ("text", "HTML", TsType::String),
    ("text", "JavaSCript", TsType::String),
    ("text", "Long Text", TsType::String),
    ("text", "Markdown", TsType::String),
    ("text", "Object ID", TsType::String),
    ("text", "Text", TsType::String),
    ("text", "URL", TsType::String),
    ("text", "Very Long Text", TsType::String),
    ("timestamptz", "Date", TsType::Date),
    ("uuid", "Object ID", TsType::String),
    ("varchar", "Color", TsType::String),
    ("varchar", "Custom Field Type", TsType::String),
    ("varchar", "Description", TsType::String),
    ("varchar", "Domain", TsType::String),
    ("varchar", "Email", TsType::String),
    ("varchar", "Hashed String", TsType::String),
    ("varchar", "Long Text", TsType::String),
    ("varchar", "Monitor Type", TsType::String),
    ("varchar", "Name", TsType::String),
    ("varchar", "One Time Password", TsType::String),
    ("varchar", "Permission", TsType::String),
    ("varchar", "Phone", TsType::String),
    ("varchar", "Short URL", TsType::String),
    ("varchar", "Slug", TsType::String),
    ("varchar", "Text", TsType::String),
    ("varchar", "Version", TsType::String),
    ("varchar", "Very Long Text", TsType::String),
    ("varchar", "Workflow Status", TsType::String),
];

/// Every column type the ClickHouse models use, with its TypeScript type.
const CH_EXPECTED: &[(&str, TsType)] = &[
    ("AggregateFunction", TsType::Unknown),
    ("Array of Big Numbers", TsType::NumberArray),
    ("Array of Decimals", TsType::NumberArray),
    ("Array of Numbers", TsType::NumberArray),
    ("Array of Text", TsType::StringArray),
    ("Big Number", TsType::Number),
    ("Boolean", TsType::Boolean),
    ("Date", TsType::Date),
    ("DateTime64", TsType::Date),
    ("Decimal", TsType::Number),
    ("JSON", TsType::JsonObject),
    ("JSON Array", TsType::JsonArray),
    ("Long Number", TsType::Number),
    ("Map(String, String)", TsType::JsonObject),
    ("Number", TsType::Number),
    ("Object ID", TsType::String),
    ("Text", TsType::String),
    ("UInt64", TsType::Number),
    ("UInt8", TsType::Number),
];

#[test]
fn every_postgres_column_type_in_schema_ir_maps_to_its_typescript_type() -> TestResult {
    let mut seen: BTreeSet<(&str, &str)> = BTreeSet::new();
    for table in PG_TABLES {
        for column in table.columns() {
            let column_type = column.column_type.ok_or("a column without a type")?;
            seen.insert((column.sql_type, column_type));
        }
    }
    let expected: BTreeSet<(&str, &str)> =
        PG_EXPECTED.iter().map(|(sql, ct, _)| (*sql, *ct)).collect();
    // A new pair in the models needs its mapping checked here.
    assert_eq!(seen, expected);
    for (sql, column_type, ts) in PG_EXPECTED {
        assert_eq!(
            pg_ts_type(Some(column_type), sql),
            *ts,
            "{sql} / {column_type}"
        );
    }
    Ok(())
}

#[test]
fn every_clickhouse_column_type_in_schema_ir_maps_to_its_typescript_type() {
    let seen: BTreeSet<&str> = CH_TABLES
        .iter()
        .flat_map(|t| t.columns().iter().map(|c| c.column_type))
        .collect();
    let expected: BTreeSet<&str> = CH_EXPECTED.iter().map(|(ct, _)| *ct).collect();
    assert_eq!(seen, expected);
    for (column_type, ts) in CH_EXPECTED {
        assert_eq!(ch_ts_type(column_type), *ts, "{column_type}");
    }
    // The ClickHouse types the models have not used yet.
    assert_eq!(ch_ts_type("IP"), TsType::String);
    assert_eq!(ch_ts_type("Port"), TsType::Number);
    assert!(ch_is_nullable("Nullable(String)"));
    assert!(ch_is_nullable("LowCardinality(Nullable(String))"));
    assert!(!ch_is_nullable("LowCardinality(String)"));
    assert!(!ch_is_nullable(
        "SimpleAggregateFunction(max, Nullable(String))"
    ));
}

#[test]
fn column_types_the_models_do_not_use_and_sql_fallbacks_map_too() {
    for (column_type, ts) in [
        ("Password", TsType::String),
        ("IP", TsType::String),
        ("Port", TsType::Number),
        ("Buffer", TsType::Bytes),
        ("Array", TsType::StringArray),
    ] {
        assert_eq!(
            pg_ts_type(Some(column_type), "varchar"),
            ts,
            "{column_type}"
        );
    }
    for (sql, ts) in [
        ("uuid", TsType::String),
        ("citext", TsType::String),
        ("int8", TsType::Number),
        ("double precision", TsType::Number),
        ("bool", TsType::Boolean),
        ("date", TsType::Date),
        ("bytea", TsType::Bytes),
        ("json", TsType::JsonValue),
        ("tsvector", TsType::Unknown),
    ] {
        // No column type, or one this does not know: the SQL type decides.
        assert_eq!(pg_ts_type(None, sql), ts, "{sql}");
        assert_eq!(pg_ts_type(Some("Entity"), sql), ts, "{sql}");
        assert_eq!(sql_ts_type(sql), ts, "{sql}");
    }
    let written: Vec<(&str, Option<&str>)> = [
        TsType::String,
        TsType::Number,
        TsType::Boolean,
        TsType::Date,
        TsType::Bytes,
        TsType::JsonValue,
        TsType::JsonObject,
        TsType::JsonArray,
        TsType::StringArray,
        TsType::NumberArray,
        TsType::Unknown,
    ]
    .into_iter()
    .map(|t| (t.as_typescript(), t.json_import()))
    .collect();
    assert_eq!(
        written,
        vec![
            ("string", None),
            ("number", None),
            ("boolean", None),
            ("Date", None),
            ("Uint8Array", None),
            ("JSONValue", Some("JSONValue")),
            ("JSONObject", Some("JSONObject")),
            ("JSONArray", Some("JSONArray")),
            ("Array<string>", None),
            ("Array<number>", None),
            ("unknown", None),
        ]
    );
}

#[test]
fn odd_names_are_escaped() {
    assert_eq!(
        string_literal("a\"b\\c\nd\re\tf\u{1}g\u{2028}h😀"),
        "\"a\\\"b\\\\c\\nd\\re\\tf\\u0001g\\u2028h😀\""
    );
    assert_eq!(property_key("type"), "type");
    assert_eq!(property_key("_id"), "_id");
    assert_eq!(property_key("$ref"), "$ref");
    assert_eq!(property_key("odd-name"), "\"odd-name\"");
    assert_eq!(property_key("9lives"), "\"9lives\"");
    assert_eq!(property_key(""), "\"\"");
    assert_eq!(property_key("naïve"), "\"naïve\"");
    assert!(is_identifier_name("camelCase9"));
    assert!(!is_identifier_name("with space"));
    assert_eq!(type_identifier("Reseller Plan"), "ResellerPlan");
    assert_eq!(type_identifier("status-page domain"), "statusPageDomain");
    assert_eq!(type_identifier("9Lives"), "_9Lives");
    assert_eq!(type_identifier("Date"), "DateModel");
    assert_eq!(type_identifier("default"), "defaultModel");
    assert_eq!(type_identifier("¿?"), "Model");
    assert_eq!(comment_text("closes */ early"), "closes *\\/ early");
    assert_eq!(optional_literal(None), "null");
    assert_eq!(optional_literal(Some("x")), "\"x\"");
    assert_eq!(list_literal(&[]), "[]");
    assert_eq!(
        list_literal(&["A".to_string(), "B\"".to_string()]),
        "[\"A\", \"B\\\"\"]"
    );
}

fn odd_database_model() -> DatabaseModelSpec {
    let everyone = vec!["ProjectOwner".to_string(), "ProjectAdmin".to_string()];
    DatabaseModelSpec {
        class_name: "Reseller Plan".to_string(),
        table_name: "Reseller \"Plan\"".to_string(),
        singular_name: "Plan */".to_string(),
        plural_name: "Plans".to_string(),
        crud_api_path: None,
        tenant_column: Some("projectId".to_string()),
        access: TableAccessSpec {
            create: everyone.clone(),
            read: everyone.clone(),
            update: Vec::new(),
            delete: Vec::new(),
        },
        columns: vec![
            DatabaseColumnSpec {
                name: "odd-name".to_string(),
                sql_type: "varchar".to_string(),
                column_type: Some("Text".to_string()),
                length: Some("100".to_string()),
                create: everyone.clone(),
                read: vec!["Viewer".to_string()],
                ..DatabaseColumnSpec::default()
            },
            DatabaseColumnSpec {
                name: "settings".to_string(),
                sql_type: "jsonb".to_string(),
                column_type: None,
                nullable: true,
                required: true,
                primary: true,
                unique: true,
                computed: true,
                encrypted: true,
                hashed: true,
                secret: true,
                shown_once: true,
                length: Some("max".to_string()),
                server_owned: Some("always".to_string()),
                relation_column: Some("settingsId".to_string()),
                ..DatabaseColumnSpec::default()
            },
        ],
        relations: vec![
            RelationSpec {
                property_name: "parent".to_string(),
                relation_type: "many-to-one".to_string(),
                target_table: "Reseller \"Plan\"".to_string(),
                join_column: Some("parentId".to_string()),
                nullable: true,
                on_delete: Some("CASCADE".to_string()),
                ..RelationSpec::default()
            },
            RelationSpec {
                property_name: "owner".to_string(),
                relation_type: "many-to-one".to_string(),
                target_table: "User".to_string(),
                join_column: Some("ownerId".to_string()),
                ..RelationSpec::default()
            },
            RelationSpec {
                property_name: "elsewhere".to_string(),
                relation_type: "many-to-many".to_string(),
                target_table: "NotAModel".to_string(),
                join_table: Some("PlanElsewhere".to_string()),
                ..RelationSpec::default()
            },
        ],
        ..DatabaseModelSpec::default()
    }
}

/// Who may read a synthetic model: enough for the SDK to describe it.
fn readable() -> TableAccessSpec {
    TableAccessSpec {
        read: vec!["ProjectMember".to_string()],
        ..TableAccessSpec::default()
    }
}

fn user_model() -> DatabaseModelSpec {
    DatabaseModelSpec {
        class_name: "User".to_string(),
        table_name: "User".to_string(),
        singular_name: "User".to_string(),
        plural_name: "Users".to_string(),
        crud_api_path: Some("/user".to_string()),
        access: readable(),
        columns: vec![DatabaseColumnSpec {
            name: "_id".to_string(),
            sql_type: "uuid".to_string(),
            column_type: Some("Object ID".to_string()),
            nullable: true,
            ..DatabaseColumnSpec::default()
        }],
        ..DatabaseModelSpec::default()
    }
}

fn odd_analytics_model() -> AnalyticsModelSpec {
    AnalyticsModelSpec {
        class_name: "Log".to_string(),
        table_name: "LogItemV3".to_string(),
        singular_name: "Log".to_string(),
        plural_name: "Logs".to_string(),
        crud_api_path: Some("/logs".to_string()),
        primary_keys: vec!["projectId".to_string()],
        sort_keys: vec!["projectId".to_string(), "time".to_string()],
        default_sort_column: "time".to_string(),
        enable_documentation: true,
        access: readable(),
        columns: vec![
            AnalyticsColumnSpec {
                key: "projectId".to_string(),
                column_type: "Object ID".to_string(),
                clickhouse_type: "String".to_string(),
                required: true,
                is_tenant_id: true,
                has_declared_access_control: true,
                read: vec!["ProjectMember".to_string()],
                ..AnalyticsColumnSpec::default()
            },
            AnalyticsColumnSpec {
                key: "severity text".to_string(),
                column_type: "Text".to_string(),
                clickhouse_type: "LowCardinality(Nullable(String))".to_string(),
                default_expression: Some("'info'".to_string()),
                has_declared_access_control: true,
                read: vec!["ProjectMember".to_string()],
                ..AnalyticsColumnSpec::default()
            },
            AnalyticsColumnSpec {
                key: "attributes".to_string(),
                column_type: "Map(String, String)".to_string(),
                clickhouse_type: "String".to_string(),
                has_declared_access_control: true,
                read: vec!["ProjectMember".to_string()],
                ..AnalyticsColumnSpec::default()
            },
        ],
        ..AnalyticsModelSpec::default()
    }
}

#[test]
fn synthetic_models_render_odd_names_relations_and_access_faithfully() -> TestResult {
    let files = generate_ts_sdk(
        &[odd_database_model(), user_model()],
        &[odd_analytics_model()],
    )?;
    assert!(files.owned_directories().contains(GENERATED_DIRECTORY));
    let plan = files
        .get_text("src/generated/DatabaseModels/ResellerPlan.ts")
        .ok_or("ResellerPlan.ts")?;
    assert!(plan.starts_with(GENERATED_HEADER));
    // The table name keeps its quotes, escaped; the comment cannot be closed early.
    assert!(plan.contains("tableName: \"Reseller \\\"Plan\\\"\","));
    assert!(plan.contains(
        " * Plan *\\/: a record of the Postgres table `Reseller \"Plan\"`, with no API of its own."
    ));
    assert!(plan.contains("  \"odd-name\"?: string;\n"));
    // No column type: the SQL type decides, and the descriptor says the SQL type.
    assert!(plan.contains("  settings?: JSONValue | null;\n"));
    assert!(plan.contains("import type { JSONObject, JSONValue } from \"../../runtime/Json\";"));
    // A relation to the model itself needs no import, one to another model does, and one to
    // a table that is no model is a plain object.
    assert!(plan.contains("  parent?: ResellerPlan | null;\n"));
    assert!(plan.contains("  owner?: User;\n"));
    assert!(plan.contains("  elsewhere?: Array<JSONObject>;\n"));
    assert!(plan.contains("import type { User } from \"./User\";"));
    assert!(!plan.contains("from \"./ResellerPlan\""));
    assert!(plan.contains("export type ResellerPlanColumn =\n  | \"odd-name\"\n  | \"settings\";"));
    assert!(plan.contains(
        "export type ResellerPlanRelation =\n  | \"parent\"\n  | \"owner\"\n  | \"elsewhere\";"
    ));
    assert!(
        plan.contains("const TABLE_CREATE: PermissionList = [\"ProjectOwner\", \"ProjectAdmin\"];")
    );
    assert!(plan.contains("const TABLE_DELETE: PermissionList = [];"));
    assert!(plan.contains("    \"odd-name\": { type: \"Text\", sqlType: \"varchar\", tsType: \"string\", length: 100, access: { create: TABLE_CREATE, read: [\"Viewer\"] } },"));
    // A length that is no number is left out.
    assert!(plan.contains("    settings: { type: \"jsonb\", sqlType: \"jsonb\", tsType: \"JSONValue\", nullable: true, required: true, primary: true, unique: true, computed: true, encrypted: true, hashed: true, secret: true, shownOnce: true, serverOwned: \"always\", relationColumn: \"settingsId\" },"));
    assert!(plan.contains("    parent: { type: \"many-to-one\", target: \"Reseller \\\"Plan\\\"\", joinColumn: \"parentId\", nullable: true, onDelete: \"CASCADE\" },"));
    assert!(plan.contains("    elsewhere: { type: \"many-to-many\", target: \"NotAModel\", joinTable: \"PlanElsewhere\" },"));
    // The tenant column it names is no column of its own, so no field of the descriptor does.
    assert!(
        plan.contains("  crudApiPath: null,\n  tenantColumn: null,\n  accessControlColumn: null,")
    );

    let user = files
        .get_text("src/generated/DatabaseModels/User.ts")
        .ok_or("User.ts")?;
    assert!(user.contains("export type UserRelation = never;"));
    assert!(user.contains(", with the API at `/api/user`."));
    assert!(!user.contains("runtime/Json"));
    assert!(user.contains("  relations: {\n  },\n};\n"));

    let log = files
        .get_text("src/generated/AnalyticsModels/Log.ts")
        .ok_or("Log.ts")?;
    assert!(log.contains("  \"severity text\"?: string | null;\n"));
    assert!(log.contains("  attributes?: JSONObject;\n"));
    assert!(log.contains("  tenantColumn: \"projectId\",\n"));
    assert!(log.contains("  defaultSortColumn: \"time\",\n"));
    assert!(
        log.contains("  primaryKeys: [\"projectId\"],\n  sortKeys: [\"projectId\", \"time\"],\n")
    );
    assert!(log.contains("    \"severity text\": { type: \"Text\", tsType: \"string\", nullable: true, defaultExpression: \"'info'\", access: { read: TABLE_READ } },"));
    assert!(
            log.contains("    projectId: { type: \"Object ID\", tsType: \"string\", required: true, tenantId: true, access: { read: TABLE_READ } },")
        );
    // Who may use its records, as a Postgres model's descriptor says it.
    assert!(log.contains(
            "import type { AnalyticsModelDescriptor, PermissionList } from \"../../runtime/Descriptor\";"
        ));
    assert!(log.contains("  | \"attributes\";\n\nconst TABLE_CREATE: PermissionList = [];\nconst TABLE_READ: PermissionList = [\"ProjectMember\"];\nconst TABLE_UPDATE: PermissionList = [];\nconst TABLE_DELETE: PermissionList = [];\n\n/** How the `LogItemV3` table is read. */"));
    assert!(log.contains("  isOperationalResource: false,\n  access: { create: TABLE_CREATE, read: TABLE_READ, update: TABLE_UPDATE, delete: TABLE_DELETE },\n  columns: {\n"));

    let index = files.get_text("src/generated/Index.ts").ok_or("Index.ts")?;
    assert!(index.contains(" * Postgres: none.\n *\n * ClickHouse: none.\n */\n"));
    assert!(
        index.contains("import { ResellerPlanDescriptor } from \"./DatabaseModels/ResellerPlan\";")
    );
    assert!(index.contains("export * from \"./AnalyticsModels/Log\";"));
    assert!(index.contains("DATABASE_MODEL_DESCRIPTORS: ReadonlyArray<AnyDatabaseModelDescriptor> = [\n  ResellerPlanDescriptor,\n  UserDescriptor,\n];"));
    assert!(index.contains("ANALYTICS_MODEL_DESCRIPTORS: ReadonlyArray<AnyAnalyticsModelDescriptor> = [\n  LogDescriptor,\n];"));

    // An analytics model without a tenant column, path or columns.
    let bare = generate_ts_sdk(
        &[],
        &[AnalyticsModelSpec {
            class_name: "Bare".to_string(),
            access: readable(),
            ..AnalyticsModelSpec::default()
        }],
    )?;
    let bare_text = bare
        .get_text("src/generated/AnalyticsModels/Bare.ts")
        .ok_or("Bare.ts")?;
    assert!(bare_text.contains("export type BareColumn = never;"));
    assert!(bare_text.contains("  tenantColumn: null,\n"));
    assert!(bare_text.contains("with no API of its own."));
    Ok(())
}

#[test]
fn colliding_names_are_refused() {
    let named = |class_name: &str| DatabaseModelSpec {
        class_name: class_name.to_string(),
        table_name: class_name.to_string(),
        access: readable(),
        ..DatabaseModelSpec::default()
    };
    // Two class names that make the same type name.
    assert!(matches!(
        generate_ts_sdk(&[named("Status Page"), named("StatusPage")], &[]),
        Err(TsSdkError::NameCollision { ref name, .. }) if name == "StatusPage"
    ));
    // A model whose name is another's descriptor.
    let err = generate_ts_sdk(&[named("Foo"), named("FooDescriptor")], &[]);
    assert!(
        matches!(err, Err(TsSdkError::NameCollision { ref name, .. }) if name == "FooDescriptor")
    );
    assert!(err
        .err()
        .map(|e| e.to_string())
        .is_some_and(|s| s.contains("`Foo` and `FooDescriptor`")));
    // File names that differ only in case.
    let case = generate_ts_sdk(
        &[named("Probe")],
        &[AnalyticsModelSpec {
            class_name: "probe".to_string(),
            access: readable(),
            ..AnalyticsModelSpec::default()
        }],
    );
    assert!(case.is_ok(), "different folders never collide");
    let same_folder = generate_ts_sdk(&[named("Probe"), named("PROBE")], &[]);
    assert!(matches!(
        same_folder,
        Err(TsSdkError::FileNameCollision { ref file, .. }) if file == "src/generated/databasemodels/probe.ts"
    ));
    assert!(same_folder
        .err()
        .map(|e| e.to_string())
        .is_some_and(|s| s.contains("differ only in case")));
    // A column and a relation of the same name.
    let mut both = named("Both");
    both.columns.push(DatabaseColumnSpec {
        name: "owner".to_string(),
        sql_type: "uuid".to_string(),
        ..DatabaseColumnSpec::default()
    });
    both.relations.push(RelationSpec {
        property_name: "owner".to_string(),
        relation_type: "many-to-one".to_string(),
        target_table: "Both".to_string(),
        ..RelationSpec::default()
    });
    let property = generate_ts_sdk(&[both], &[]);
    assert_eq!(
        property,
        Err(TsSdkError::PropertyCollision {
            model: "Both".to_string(),
            property: "owner".to_string()
        })
    );
    assert!(property
        .err()
        .map(|e| e.to_string())
        .is_some_and(|s| s.contains("both named `owner`")));
}

#[test]
fn models_named_like_the_runtime_are_exported_with_model_appended() -> TestResult {
    let named = |class_name: &str| DatabaseModelSpec {
        class_name: class_name.to_string(),
        table_name: class_name.to_string(),
        access: readable(),
        ..DatabaseModelSpec::default()
    };
    let files = generate_ts_sdk(
        &[
            // The runtime's own names, ...
            named("Filter"),
            named("OneUptimeClient"),
            // ... a name whose descriptor is one (DatabaseColumnDescriptor), ...
            named("DatabaseColumn"),
            // ... one whose type is one only once suffixed once (QueryModel is free), ...
            named("Query"),
            // ... and a name that clashes with nothing.
            named("Monitor"),
        ],
        &[AnalyticsModelSpec {
            class_name: "ModelEvent".to_string(),
            table_name: "ModelEvent".to_string(),
            access: readable(),
            ..AnalyticsModelSpec::default()
        }],
    )?;
    for path in [
        "src/generated/DatabaseModels/FilterModel.ts",
        "src/generated/DatabaseModels/OneUptimeClientModel.ts",
        "src/generated/DatabaseModels/DatabaseColumnModel.ts",
        "src/generated/DatabaseModels/QueryModel.ts",
        "src/generated/DatabaseModels/Monitor.ts",
        "src/generated/AnalyticsModels/ModelEventModel.ts",
    ] {
        assert!(files.get_text(path).is_some(), "{path} is written");
    }
    let filter = files
        .get_text("src/generated/DatabaseModels/FilterModel.ts")
        .ok_or("FilterModel.ts")?;
    assert!(filter.contains("export interface FilterModel {"));
    assert!(filter.contains("export const FilterModelDescriptor: DatabaseModelDescriptor<"));
    assert!(filter.contains("  className: \"Filter\",\n  tableName: \"Filter\","));
    // Every name a model exports is free of the runtime's.
    let index = files.get_text("src/generated/Index.ts").ok_or("Index.ts")?;
    for name in RUNTIME_EXPORTS {
        assert!(
            !index.contains(&format!("{{ {name} }}")),
            "no model exports {name}"
        );
    }
    assert!(RUNTIME_EXPORTS.windows(2).all(|pair| pair[0] < pair[1]));
    Ok(())
}

#[test]
fn models_no_permission_may_use_are_left_out() -> TestResult {
    // A key only OneUptime reads, which a described model relates to, ...
    let key = DatabaseModelSpec {
        class_name: "SigningKey".to_string(),
        table_name: "SigningKey".to_string(),
        ..DatabaseModelSpec::default()
    };
    let mut user = user_model();
    user.relations.push(RelationSpec {
        property_name: "signingKey".to_string(),
        relation_type: "many-to-one".to_string(),
        target_table: "SigningKey".to_string(),
        join_column: Some("signingKeyId".to_string()),
        nullable: true,
        ..RelationSpec::default()
    });
    // ... and a vault: no permission may do anything with either. Deleting alone is something.
    let vault = AnalyticsModelSpec {
        class_name: "SecretVault".to_string(),
        table_name: "SecretVaultV1".to_string(),
        ..AnalyticsModelSpec::default()
    };
    let deletable = DatabaseModelSpec {
        class_name: "Deletable".to_string(),
        table_name: "Deletable".to_string(),
        access: TableAccessSpec {
            delete: vec!["ProjectOwner".to_string()],
            ..TableAccessSpec::default()
        },
        ..DatabaseModelSpec::default()
    };
    assert!(key.access.is_empty() && vault.access.is_empty());
    assert!(!deletable.access.is_empty());
    let files = generate_ts_sdk(&[key, user, deletable], &[odd_analytics_model(), vault])?;
    assert_eq!(
        files.files().keys().collect::<Vec<_>>(),
        vec![
            "src/generated/AnalyticsModels/Log.ts",
            "src/generated/DatabaseModels/Deletable.ts",
            "src/generated/DatabaseModels/User.ts",
            "src/generated/Index.ts"
        ]
    );
    // The relation is a plain object, ...
    let user_text = files
        .get_text("src/generated/DatabaseModels/User.ts")
        .ok_or("User.ts")?;
    assert!(user_text.contains("  signingKey?: JSONObject | null;\n"));
    assert!(user_text.contains("import type { JSONObject } from \"../../runtime/Json\";"));
    assert!(!user_text.contains("from \"./SigningKey\""));
    // ... and the index says what is left out, and why; the vault's table is named nowhere.
    let index = files.get_text("src/generated/Index.ts").ok_or("Index.ts")?;
    assert!(index.contains("their table access lists are all empty"));
    assert!(
        index.contains(" * Postgres (1): SigningKey.\n *\n * ClickHouse (1): SecretVault.\n */\n")
    );
    assert!(!index.contains("SigningKeyDescriptor"));
    assert!(!index.contains("SecretVaultDescriptor"));
    for (path, bytes) in files.files() {
        let text = std::str::from_utf8(bytes)?;
        assert!(
            !text.contains("SecretVaultV1"),
            "{path} names the vault's table"
        );
    }
    Ok(())
}

const NOBODY: &[&str] = &[];

/// A text column with the lists given (create, read, update).
fn column(name: &str, lists: [&[&str]; 3]) -> DatabaseColumnSpec {
    let [create, read, update] = lists;
    DatabaseColumnSpec {
        name: name.to_string(),
        sql_type: "varchar".to_string(),
        column_type: Some("Text".to_string()),
        create: owned_list(create),
        read: owned_list(read),
        update: owned_list(update),
        ..DatabaseColumnSpec::default()
    }
}

fn many_to_one(property_name: &str, target_table: &str, join_column: &str) -> RelationSpec {
    RelationSpec {
        property_name: property_name.to_string(),
        relation_type: "many-to-one".to_string(),
        target_table: target_table.to_string(),
        join_column: Some(join_column.to_string()),
        ..RelationSpec::default()
    }
}

#[test]
fn columns_no_permission_may_use_are_left_out_with_the_relations_stored_in_them() -> TestResult {
    let members: &[&str] = &["ProjectMember"];
    let vault = DatabaseModelSpec {
        class_name: "Vault".to_string(),
        table_name: "Vault".to_string(),
        access: readable(),
        // The descriptor names a column or relation it describes, and none it leaves out.
        tenant_column: Some("managerId".to_string()),
        access_control_column: Some("owner".to_string()),
        slugify_column: Some("name".to_string()),
        save_slug_to_column: Some("resetToken".to_string()),
        columns: vec![
            column("name", [members, members, members]),
            // Only OneUptime sets or reads it.
            column("resetToken", [NOBODY, NOBODY, NOBODY]),
            // The create that makes the record answers it, once.
            DatabaseColumnSpec {
                shown_once: true,
                ..column("apiKey", [NOBODY, NOBODY, NOBODY])
            },
            // Read through a relation to the vault, whoever its own lists name.
            DatabaseColumnSpec {
                read_on_relation: Some(RelationReaders::EveryReaderOfTheRelation),
                ..column("isGlobal", [NOBODY, NOBODY, NOBODY])
            },
            // Read through a relation to the vault by its own readers alone.
            DatabaseColumnSpec {
                read_on_relation: Some(RelationReaders::ColumnReaders),
                ..column("sensitivity", [NOBODY, members, NOBODY])
            },
            // Who owns it is OneUptime's alone; who manages it, its readers'.
            column("ownerId", [NOBODY, NOBODY, NOBODY]),
            column("managerId", [NOBODY, members, NOBODY]),
        ],
        relations: vec![
            many_to_one("owner", "User", "ownerId"),
            many_to_one("manager", "User", "managerId"),
            RelationSpec {
                property_name: "labels".to_string(),
                relation_type: "many-to-many".to_string(),
                target_table: "Label".to_string(),
                join_table: Some("VaultLabel".to_string()),
                ..RelationSpec::default()
            },
        ],
        ..DatabaseModelSpec::default()
    };
    let files = generate_ts_sdk(&[vault, user_model()], &[])?;
    let text = files
        .get_text("src/generated/DatabaseModels/Vault.ts")
        .ok_or("Vault.ts")?;
    for kept in [
            "  name?: string;\n",
            "  apiKey?: string;\n",
            "  isGlobal?: string;\n",
            "  managerId?: string;\n",
            "  manager?: User;\n",
            "  labels?: Array<JSONObject>;\n",
            "export type VaultColumn =\n  | \"name\"\n  | \"apiKey\"\n  | \"isGlobal\"\n  | \"sensitivity\"\n  | \"managerId\";",
            "export type VaultRelation =\n  | \"manager\"\n  | \"labels\";",
            "    apiKey: { type: \"Text\", sqlType: \"varchar\", tsType: \"string\", shownOnce: true },",
            "    isGlobal: { type: \"Text\", sqlType: \"varchar\", tsType: \"string\", readOnRelation: \"every-reader-of-the-relation\" },",
            "    sensitivity: { type: \"Text\", sqlType: \"varchar\", tsType: \"string\", readOnRelation: \"column-readers\", access: { read: TABLE_READ } },",
            "    managerId: { type: \"Text\", sqlType: \"varchar\", tsType: \"string\", access: { read: TABLE_READ } },",
            "A column no permission may set, read\n * or change is not here, nor a relation stored in one",
            "  tenantColumn: \"managerId\",\n  accessControlColumn: null,\n  slugifyColumn: \"name\",\n  saveSlugToColumn: null,\n",
        ] {
            assert!(text.contains(kept), "Vault.ts lacks {kept:?}");
        }
    for left_out in ["resetToken", "ownerId", "owner?:", "owner:", "\"owner\""] {
        assert!(!text.contains(left_out), "Vault.ts names {left_out:?}");
    }
    let index = files.get_text("src/generated/Index.ts").ok_or("Index.ts")?;
    assert!(
        index.contains("Left out of a model are the columns no permission may set, read or change")
    );
    Ok(())
}

#[test]
fn who_reads_a_column_through_a_relation_is_decided_as_the_server_decides_it() {
    use RelationReaders::{ColumnReaders, EveryReaderOfTheRelation};
    // Common's RelationReadersUtil: no relation reads a column that does not say one may, and
    // a column its own readers alone read through one says so; any other is a label on the row.
    assert_eq!(RelationReaders::of(false, Some(COLUMN_READERS)), None);
    assert_eq!(RelationReaders::of(false, None), None);
    assert_eq!(
        RelationReaders::of(true, Some(COLUMN_READERS)),
        Some(ColumnReaders)
    );
    assert_eq!(
        RelationReaders::of(true, None),
        Some(EveryReaderOfTheRelation)
    );
    for declared in ["every-reader-of-the-relation", "another-kind"] {
        assert_eq!(
            RelationReaders::of(true, Some(declared)),
            Some(EveryReaderOfTheRelation),
            "{declared}"
        );
    }
    assert_eq!(ColumnReaders.as_str(), "column-readers");
    assert_eq!(
        EveryReaderOfTheRelation.as_str(),
        "every-reader-of-the-relation"
    );

    // A column held to its own readers that has none is read through no relation, so the API
    // never hands it out; a label on the row is read through one whoever its lists name.
    let members: &[&str] = &["ProjectMember"];
    let held = |name: &str, read: &[&str]| DatabaseColumnSpec {
        read_on_relation: Some(ColumnReaders),
        ..column(name, [NOBODY, read, NOBODY])
    };
    let mut store = DatabaseModelSpec {
        class_name: "Store".to_string(),
        table_name: "Store".to_string(),
        access: readable(),
        columns: vec![
            held("sensitivity", members),
            held("riskScore", NOBODY),
            DatabaseColumnSpec {
                read_on_relation: Some(EveryReaderOfTheRelation),
                ..column("name", [NOBODY, NOBODY, NOBODY])
            },
        ],
        ..DatabaseModelSpec::default()
    };
    store.merge_column_access();
    let readers: Vec<(&str, Option<RelationReaders>, bool)> = store
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.read_on_relation, c.is_used()))
        .collect();
    assert_eq!(
        readers,
        [
            ("sensitivity", Some(ColumnReaders), true),
            ("riskScore", None, false),
            ("name", Some(EveryReaderOfTheRelation), true),
        ]
    );
}

/// A column's lists after the merge: create, read, update.
fn lists_of(model: &DatabaseModelSpec, name: &str) -> Option<[Vec<String>; 3]> {
    model
        .columns
        .iter()
        .find(|c| c.name == name)
        .map(|c| [c.create.clone(), c.read.clone(), c.update.clone()])
}

#[test]
fn the_columns_every_model_has_take_the_lists_the_server_gives_them() {
    let owner: &[&str] = &["ProjectOwner"];
    let table = TableAccessSpec {
        create: owned_list(&["CreateThing", "ProjectOwner"]),
        read: owned_list(&["ProjectApiKey", "ProjectOwner", "UnAuthorizedSsoUser"]),
        update: owned_list(&["EditThing"]),
        delete: owned_list(&["DeleteThing"]),
    };
    let undeclared = [
        "_id",
        "createdAt",
        "deletedAt",
        "updatedAt",
        "version",
        "createdByActorType",
        "lastModifiedByUserId",
        "criteria",
        "emptiedLimits",
        "whenToPage",
        "workingHours",
        "workingHoursTimezone",
        "workingHoursHolidayCalendarId",
        "aiHoldTimeInMinutes",
        "pageAs",
        "resetToken",
    ];
    let mut thing = DatabaseModelSpec {
        class_name: "Thing".to_string(),
        table_name: "Thing".to_string(),
        access: table.clone(),
        columns: undeclared
            .into_iter()
            .map(|name| column(name, [NOBODY, NOBODY, NOBODY]))
            .chain([
                column(
                    "createdByUserId",
                    [NOBODY, &["ProjectOwner", "Public"], NOBODY],
                ),
                column("title", [owner, owner, owner]),
            ])
            .collect(),
        ..DatabaseModelSpec::default()
    };
    thing.merge_column_access();
    let table_lists = [
        table.create.clone(),
        table.read.clone(),
        table.update.clone(),
    ];
    let read_only = |read: &[&str]| [Vec::new(), owned_list(read), Vec::new()];

    // The id, a rule's criteria and an on-call rule's columns: the table's lists.
    for name in [
        "_id",
        "criteria",
        "whenToPage",
        "workingHours",
        "workingHoursTimezone",
        "workingHoursHolidayCalendarId",
        "aiHoldTimeInMinutes",
        "pageAs",
    ] {
        assert_eq!(lists_of(&thing, name), Some(table_lists.clone()), "{name}");
    }
    // The timestamps: the table's, Project API Key reading in the SSO marker's place, once.
    for name in ["createdAt", "deletedAt", "updatedAt"] {
        assert_eq!(
            lists_of(&thing, name),
            Some([
                table.create.clone(),
                owned_list(&["ProjectApiKey", "ProjectOwner"]),
                table.update.clone()
            ]),
            "{name}"
        );
    }
    // The version: read as the timestamps are, set by nobody.
    assert_eq!(
        lists_of(&thing, "version"),
        Some(read_only(&["ProjectApiKey", "ProjectOwner"]))
    );
    // Why OneUptime switched a rule off: read with the rule, set by nobody.
    assert_eq!(
        lists_of(&thing, "emptiedLimits"),
        Some([Vec::new(), table.read.clone(), Vec::new()])
    );
    // What created and last changed it: read by who may read who created it, never by a
    // status page's visitor.
    for name in ["createdByActorType", "lastModifiedByUserId"] {
        assert_eq!(lists_of(&thing, name), Some(read_only(owner)), "{name}");
    }
    // The rest as declared: a token nobody's, the title and who created it their own lists'.
    assert_eq!(lists_of(&thing, "resetToken"), Some(read_only(NOBODY)));
    assert_eq!(
        lists_of(&thing, "title"),
        Some([owned_list(owner), owned_list(owner), owned_list(owner)])
    );
    assert_eq!(
        lists_of(&thing, "createdByUserId"),
        Some(read_only(&["ProjectOwner", "Public"]))
    );

    // A model that does not say who created a record: the record's readers read what did. A
    // `criteria` without `emptiedLimits` is no rule's, and some on-call columns no on-call
    // rule's: they keep their own lists. Without the SSO marker, the version's readers are
    // the table's, a status page's visitor among them.
    let mut other = DatabaseModelSpec {
        access: TableAccessSpec {
            read: owned_list(&["Public", "ProjectOwner"]),
            ..table.clone()
        },
        columns: vec![
            column("createdByActorId", [NOBODY, NOBODY, NOBODY]),
            column("criteria", [NOBODY, owner, NOBODY]),
            column("whenToPage", [NOBODY, NOBODY, NOBODY]),
            column("version", [NOBODY, NOBODY, NOBODY]),
        ],
        ..DatabaseModelSpec::default()
    };
    other.merge_column_access();
    assert_eq!(
        lists_of(&other, "version"),
        Some(read_only(&["Public", "ProjectOwner"]))
    );
    assert_eq!(lists_of(&other, "createdByActorId"), Some(read_only(owner)));
    assert_eq!(lists_of(&other, "criteria"), Some(read_only(owner)));
    assert_eq!(lists_of(&other, "whenToPage"), Some(read_only(NOBODY)));
}

fn schema_ir_spec(table_name: &str) -> Result<DatabaseModelSpec, String> {
    ou_schema_ir::find_pg_table(table_name)
        .map(DatabaseModelSpec::from_descriptor)
        .ok_or(format!("missing {table_name}"))
}

fn column_of(model: &DatabaseModelSpec, name: &str) -> Result<DatabaseColumnSpec, String> {
    model
        .columns
        .iter()
        .find(|c| c.name == name)
        .cloned()
        .ok_or(format!("{} has no {name}", model.class_name))
}

#[test]
fn schema_ir_models_carry_the_lists_the_server_enforces() -> TestResult {
    // A person's reset and sign-in tokens are OneUptime's alone.
    let user = schema_ir_spec("User")?;
    for token in ["resetPasswordToken", "magicLinkToken"] {
        assert!(!column_of(&user, token)?.is_used(), "{token}");
    }
    // Project API Key reads when a project was created, in the SSO marker's place.
    let project = schema_ir_spec("Project")?;
    assert!(project
        .access
        .read
        .iter()
        .any(|p| p == SSO_MARKER_PERMISSION));
    // So it reads its version, which a session awaiting the SSO sign-in reads no more than when
    // the project was created.
    for name in ["createdAt", "version"] {
        let read = column_of(&project, name)?.read;
        assert!(
            read.iter().any(|p| p == PROJECT_API_KEY_PERMISSION),
            "{name}"
        );
        assert!(!read.iter().any(|p| p == SSO_MARKER_PERMISSION), "{name}");
    }
    // A rule's criteria and an on-call rule's columns are the rule's to write.
    let rule = schema_ir_spec("IncidentOnCallRule")?;
    let criteria = column_of(&rule, "criteria")?;
    assert_eq!(criteria.update, rule.access.update);
    assert_eq!(column_of(&rule, "whenToPage")?.create, rule.access.create);
    let emptied = column_of(&rule, "emptiedLimits")?;
    assert!(emptied.create.is_empty() && emptied.update.is_empty());
    assert_eq!(emptied.read, rule.access.read);
    // A call log does not say who created it: its readers read what did.
    let call_log = schema_ir_spec("CallLog")?;
    assert!(call_log
        .columns
        .iter()
        .all(|c| c.name != CREATED_BY_USER_ID_COLUMN));
    assert_eq!(
        column_of(&call_log, "createdByActorType")?.read,
        call_log.access.read
    );
    // A probe's being global is read through relations alone, by every reader of one.
    let probe = schema_ir_spec("Probe")?;
    let is_global = column_of(&probe, "isGlobalProbe")?;
    assert!(!is_global.has_access() && is_global.is_used());
    assert_eq!(
        is_global.read_on_relation,
        Some(RelationReaders::EveryReaderOfTheRelation)
    );
    // Its report of the traps it refused, through a relation too, but by its own readers alone.
    let traps = column_of(&probe, "snmpTrapReceiver")?;
    assert_eq!(traps.read_on_relation, Some(RelationReaders::ColumnReaders));
    assert!(!traps.read.is_empty());
    // A reset token is read through no relation.
    assert_eq!(
        column_of(&user, "resetPasswordToken")?.read_on_relation,
        None
    );

    // Relation access control (#13918): UserOnCallLog.acknowledgedByUser explicitly declares
    // empty lists even though acknowledgedByUserId is readable, while IncidentOnCallRule's
    // workingHoursHolidayCalendar omits @ColumnAccessControl and takes the table's lists.
    let user_on_call_log = schema_ir_spec("UserOnCallLog")?;
    assert!(column_of(&user_on_call_log, "acknowledgedByUserId")?.has_access());
    let ack_rel = user_on_call_log
        .relations
        .iter()
        .find(|r| r.property_name == "acknowledgedByUser")
        .ok_or("UserOnCallLog.acknowledgedByUser")?;
    assert!(ack_rel.has_declared_access_control);
    assert!(!ack_rel.has_access());

    let cal_rel = rule
        .relations
        .iter()
        .find(|r| r.property_name == "workingHoursHolidayCalendar")
        .ok_or("IncidentOnCallRule.workingHoursHolidayCalendar")?;
    assert!(!cal_rel.has_declared_access_control);
    assert_eq!(cal_rel.create, rule.access.create);
    assert_eq!(cal_rel.read, rule.access.read);
    assert_eq!(cal_rel.update, rule.access.update);

    let incident = schema_ir_spec("Incident")?;
    let last_mod_rel = incident
        .relations
        .iter()
        .find(|r| r.property_name == "lastModifiedByUser")
        .ok_or("Incident.lastModifiedByUser")?;
    assert_eq!(
        last_mod_rel.read,
        column_of(&incident, "createdByActorType")?.read
    );
    assert!(last_mod_rel.create.is_empty() && last_mod_rel.update.is_empty());

    // ClickHouse column access control (#13918): base columns inherit table access when
    // undeclared, undeclared internal columns (retentionDate) stay closed, and declared
    // stricter columns (RumSession.identifiedUserLabel, RumSessionChunk.payload) keep their own.
    let log = ou_schema_ir::find_ch_table("LogItemV3")
        .map(AnalyticsModelSpec::from_descriptor)
        .ok_or("LogItemV3")?;
    let log_id = log
        .columns
        .iter()
        .find(|c| c.key == "_id")
        .ok_or("Log._id")?;
    assert_eq!(log_id.read, log.access.read);
    assert_eq!(log_id.create, log.access.create);
    let log_retention = log
        .columns
        .iter()
        .find(|c| c.key == "retentionDate")
        .ok_or("Log.retentionDate")?;
    assert!(!log_retention.has_declared_access_control);
    assert!(!log_retention.has_access());

    let rum_session = ou_schema_ir::find_ch_table("RumSessionV1")
        .map(AnalyticsModelSpec::from_descriptor)
        .ok_or("RumSessionV1")?;
    let user_label = rum_session
        .columns
        .iter()
        .find(|c| c.key == "identifiedUserLabel")
        .ok_or("RumSession.identifiedUserLabel")?;
    assert!(user_label.has_declared_access_control);
    assert!(user_label
        .read
        .iter()
        .any(|p| p == "ReadRumSessionReplayPayload"));
    assert_ne!(user_label.read, rum_session.access.read);
    Ok(())
}

#[test]
fn declared_empty_access_control_and_closed_relations_or_ch_columns_match_node() -> TestResult {
    // Explicit empty @ColumnAccessControl overrides base-model merges for rules and CH base columns.
    let table = TableAccessSpec {
        create: owned_list(&["ProjectOwner"]),
        read: owned_list(&["ProjectMember"]),
        update: owned_list(&["ProjectOwner"]),
        delete: Vec::new(),
    };
    let mut rule = DatabaseModelSpec {
        class_name: "ClosedRule".to_string(),
        table_name: "ClosedRule".to_string(),
        access: table.clone(),
        columns: vec![
            DatabaseColumnSpec {
                has_declared_access_control: true,
                ..column("criteria", [NOBODY, NOBODY, NOBODY])
            },
            column("emptiedLimits", [NOBODY, NOBODY, NOBODY]),
            column("ackUserId", [NOBODY, &["ProjectMember"], NOBODY]),
        ],
        relations: vec![RelationSpec {
            property_name: "ackUser".to_string(),
            relation_type: "many-to-one".to_string(),
            target_table: "User".to_string(),
            join_column: Some("ackUserId".to_string()),
            has_declared_access_control: true,
            ..RelationSpec::default()
        }],
        ..DatabaseModelSpec::default()
    };
    rule.merge_column_access();
    // `criteria` declared empty ACL -> stays closed; `emptiedLimits` undeclared -> inherits table read.
    assert!(!column_of(&rule, "criteria")?.has_access());
    assert_eq!(column_of(&rule, "emptiedLimits")?.read, table.read);

    let mut ch = AnalyticsModelSpec {
        class_name: "Audit".to_string(),
        table_name: "AuditV1".to_string(),
        default_sort_column: "createdAt".to_string(),
        primary_keys: vec!["_id".to_string()],
        sort_keys: vec!["createdAt".to_string()],
        access: table,
        columns: vec![
            AnalyticsColumnSpec {
                key: "_id".to_string(),
                column_type: "Object ID".to_string(),
                clickhouse_type: "String".to_string(),
                required: true,
                ..AnalyticsColumnSpec::default()
            },
            AnalyticsColumnSpec {
                key: "createdAt".to_string(),
                column_type: "Date".to_string(),
                clickhouse_type: "DateTime".to_string(),
                required: true,
                ..AnalyticsColumnSpec::default()
            },
            AnalyticsColumnSpec {
                key: "retentionDate".to_string(),
                column_type: "Date".to_string(),
                clickhouse_type: "DateTime".to_string(),
                required: true,
                ..AnalyticsColumnSpec::default()
            },
            AnalyticsColumnSpec {
                key: "payload".to_string(),
                column_type: "Text".to_string(),
                clickhouse_type: "String".to_string(),
                has_declared_access_control: true,
                read: owned_list(&["ProjectOwner"]),
                ..AnalyticsColumnSpec::default()
            },
        ],
        ..AnalyticsModelSpec::default()
    };
    ch.merge_column_access();
    let files = generate_ts_sdk(&[rule, user_model()], &[ch])?;
    let rule_ts = files
        .get_text("src/generated/DatabaseModels/ClosedRule.ts")
        .ok_or("ClosedRule.ts")?;
    assert!(rule_ts.contains("ackUserId"));
    assert!(!rule_ts.contains("ackUser?:"));
    assert!(!rule_ts.contains("ackUser:"));
    assert!(!rule_ts.contains("criteria"));

    let audit_ts = files
        .get_text("src/generated/AnalyticsModels/Audit.ts")
        .ok_or("Audit.ts")?;
    assert!(audit_ts.contains("_id: { type: \"Object ID\", tsType: \"string\", required: true, access: { create: TABLE_CREATE, read: TABLE_READ, update: TABLE_UPDATE } },"));
    assert!(audit_ts.contains(
        "payload: { type: \"Text\", tsType: \"string\", access: { read: [\"ProjectOwner\"] } },"
    ));
    assert!(!audit_ts.contains("retentionDate"));
    Ok(())
}

/// The undeclared columns of a model some permission may use that the merge leaves closed, as
/// the server leaves them.
const CLOSED_UNDECLARED_COLUMNS: [(&str, &str); 2] = [
    // Nobody may read a file's record, so nobody reads its version.
    ("File", "version"),
    // Declared with no lists (it is deprecated): a reader of a relation to the service reads it.
    ("Service", "serviceLanguage"),
];

/// ou-schema-ir records a column the model declares no lists for as closed. The server opens
/// such a column only where Common's base models merge lists into it by name, which the
/// generator mirrors; a new undeclared column is either one of those (and the merge must name
/// it) or closed (and listed above).
#[test]
fn undeclared_columns_are_the_ones_the_merge_names() -> TestResult {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema-ir/schema-ir.json.gz");
    let ir: serde_json::Value =
        serde_json::from_reader(GzDecoder::new(std::fs::File::open(path)?))?;
    let mut closed: Vec<(String, String)> = Vec::new();
    let mut undeclared = 0;
    for model in ir["postgresModels"].as_array().ok_or("no postgresModels")? {
        let spec = schema_ir_spec(model["tableName"].as_str().ok_or("no tableName")?)?;
        if spec.access.is_empty() {
            continue;
        }
        for column in model["columns"].as_array().ok_or("no columns")? {
            if !column["accessControl"].is_null() {
                continue;
            }
            undeclared += 1;
            let name = column["name"].as_str().ok_or("no name")?;
            if !column_of(&spec, name)?.has_access() {
                closed.push((spec.class_name.clone(), name.to_string()));
            }
        }
    }
    closed.sort();
    assert_eq!(
        closed,
        CLOSED_UNDECLARED_COLUMNS.map(|(m, c)| (m.to_string(), c.to_string()))
    );
    // Every model's id, timestamps and version, and the rules' columns.
    assert!(undeclared > 3000, "{undeclared}");
    Ok(())
}

/// The Postgres and ClickHouse tables some permission may use, which the SDK describes.
fn described_tables() -> (usize, usize) {
    let any = |lists: [&[&str]; 4]| lists.iter().any(|list| !list.is_empty());
    (
        PG_TABLES
            .iter()
            .filter(|t| {
                any([
                    t.create_permissions(),
                    t.read_permissions(),
                    t.update_permissions(),
                    t.delete_permissions(),
                ])
            })
            .count(),
        CH_TABLES
            .iter()
            .filter(|t| {
                any([
                    t.create_permissions(),
                    t.read_permissions(),
                    t.update_permissions(),
                    t.delete_permissions(),
                ])
            })
            .count(),
    )
}

#[test]
fn schema_ir_output_is_deterministic_and_complete() -> TestResult {
    let first = generate_ts_sdk_from_schema_ir()?;
    let second = generate_ts_sdk_from_schema_ir()?;
    assert_eq!(first, second);
    // One file per public model + public Index.ts, plus the 8 UI-used internal/admin models
    // + InternalModels/Index.ts.
    let (database, analytics) = described_tables();
    assert!(database < PG_TABLES.len() && analytics < CH_TABLES.len());
    let internal_count = UI_INTERNAL_DATABASE_MODELS.len();
    assert_eq!(internal_count, 8);
    assert_eq!(first.len(), database + analytics + 1 + internal_count + 1);
    let index = first.get_text("src/generated/Index.ts").ok_or("Index.ts")?;
    assert!(index.contains(&format!(" * Postgres ({}): ", PG_TABLES.len() - database)));
    assert!(index.contains(&format!(
        " * ClickHouse ({}): ",
        CH_TABLES.len() - analytics
    )));
    // Public SDK files (DatabaseModels/, AnalyticsModels/) never name internal/admin models
    // like EnterpriseLicense; the public Index.ts only mentions them in its left-out comment
    // and never exports them. Security Events vaults are named nowhere at all.
    for (path, bytes) in first.files() {
        let text = std::str::from_utf8(bytes)?;
        let is_internal = path.starts_with("src/generated/InternalModels/");
        if path != "src/generated/Index.ts" && !is_internal {
            assert!(
                !text.contains("EnterpriseLicense"),
                "{path} names EnterpriseLicense"
            );
        }
        for vault in ["SecurityUserVaultV1", "SecurityAddressVaultV1"] {
            assert!(!text.contains(vault), "{path} names {vault}");
        }
    }
    assert!(
        !index.contains("InternalModels"),
        "public Index.ts must never import or export InternalModels"
    );
    for internal_name in UI_INTERNAL_DATABASE_MODELS {
        assert!(
            !index.contains(&format!("{internal_name}Descriptor")),
            "public Index.ts must not export {internal_name}Descriptor"
        );
        let file_path = format!("src/generated/InternalModels/{internal_name}.ts");
        assert!(
            first.get_text(&file_path).is_some(),
            "missing internal model file {file_path}"
        );
    }
    let internal_index = first
        .get_text("src/generated/InternalModels/Index.ts")
        .ok_or("InternalModels/Index.ts")?;
    assert_eq!(
        internal_index.matches("export * from").count(),
        internal_count
    );
    assert!(internal_index.contains("INTERNAL_DATABASE_MODEL_DESCRIPTORS"));
    let license_activity = first
        .get_text("src/generated/InternalModels/EnterpriseLicenseActivity.ts")
        .ok_or("EnterpriseLicenseActivity.ts")?;
    assert!(license_activity
        .contains("import type { EnterpriseLicense } from \"./EnterpriseLicense\";"));
    assert!(license_activity.contains("import type { User } from \"../DatabaseModels/User\";"));
    let global_config = first
        .get_text("src/generated/InternalModels/GlobalConfig.ts")
        .ok_or("GlobalConfig.ts")?;
    assert!(global_config.contains("  crudApiPath: \"/global-config\",\n"));
    assert!(global_config.contains("import type { User } from \"../DatabaseModels/User\";"));
    for left_out in ["EnterpriseLicense", "GlobalConfig", "SecurityUserVault"] {
        assert!(
            index.contains(&format!(" {left_out},")),
            "the index names {left_out}"
        );
    }
    assert!(index
        .lines()
        .all(|line| line.len() <= 100 || line.starts_with("import ")));

    let incident = first
        .get_text("src/generated/DatabaseModels/Incident.ts")
        .ok_or("Incident.ts")?;
    for expected in [
            "export interface Incident {\n",
            "  _id?: string | null;\n",
            "  title?: string;\n",
            "  declaredAt?: Date;\n",
            "  labels?: Array<Label>;\n",
            "  project?: Project",
            "import type { Label } from \"./Label\";",
            "export const IncidentDescriptor: DatabaseModelDescriptor<\n  Incident,\n  IncidentColumn,\n  IncidentRelation\n> = {",
            "  crudApiPath: \"/incident\",\n",
            "  tenantColumn: \"projectId\",\n",
            "  accessControlColumn: \"labels\",\n",
            "  slugifyColumn: \"title\",\n",
            "    labels: { type: \"many-to-many\", target: \"Label\"",
            // The id and what created the record, with the lists the server reads them by.
            "    _id: { type: \"Object ID\", sqlType: \"uuid\", tsType: \"string\", nullable: true, primary: true, computed: true, readOnRelation: \"every-reader-of-the-relation\", access: { create: TABLE_CREATE, read: TABLE_READ, update: TABLE_UPDATE } },",
            "    createdByActorType: { type: \"Text\", sqlType: \"varchar\", tsType: \"string\", nullable: true, computed: true, length: 100, access: { read: TABLE_READ } },",
            "    version: { type: \"Number\", sqlType: \"int4\", tsType: \"number\", nullable: true, computed: true, access: { read: TABLE_READ } },",
        ] {
            assert!(incident.contains(expected), "Incident.ts lacks {expected:?}");
        }

    // A person's tokens are OneUptime's alone; the relation that names who created a chat
    // message is stored in a column no permission may read.
    let user = first
        .get_text("src/generated/DatabaseModels/User.ts")
        .ok_or("User.ts")?;
    for token in ["resetPasswordToken", "magicLinkToken"] {
        assert!(!user.contains(token), "User.ts names {token}");
    }
    let message = first
        .get_text("src/generated/DatabaseModels/AIConversationMessage.ts")
        .ok_or("AIConversationMessage.ts")?;
    assert!(!message.contains("createdByUser"));

    // A table is named as PostgreSQL holds it, and called in a page by its own words.
    let plan = first
        .get_text("src/generated/DatabaseModels/ResellerPlan.ts")
        .ok_or("ResellerPlan.ts")?;
    assert!(plan.contains("  tableName: \"ResellerPlan\",\n"));
    assert!(plan.contains("  singularName: \"Reseller Plan\",\n"));

    let log = first
        .get_text("src/generated/AnalyticsModels/Log.ts")
        .ok_or("Log.ts")?;
    assert!(log.contains("  kind: \"AnalyticsDatabase\",\n"));
    assert!(log.contains("  time?: Date;\n"));
    assert!(!log.contains("retentionDate"));
    assert!(log.contains("_id: { type: \"Object ID\", tsType: \"string\", required: true, access: { create: TABLE_CREATE, read: TABLE_READ, update: TABLE_UPDATE } },"));
    assert!(log.contains("body: { type: \"Text\", tsType: \"string\", nullable: true, access: { create: TABLE_CREATE, read: TABLE_READ } },"));

    let user_on_call_log = first
        .get_text("src/generated/DatabaseModels/UserOnCallLog.ts")
        .ok_or("UserOnCallLog.ts")?;
    assert!(user_on_call_log.contains("acknowledgedByUserId"));
    assert!(!user_on_call_log.contains("acknowledgedByUser?:"));
    assert!(!user_on_call_log.contains("acknowledgedByUser:"));

    let incident_on_call_rule = first
        .get_text("src/generated/DatabaseModels/IncidentOnCallRule.ts")
        .ok_or("IncidentOnCallRule.ts")?;
    assert!(incident_on_call_rule.contains("workingHoursHolidayCalendar: { type: \"many-to-one\", target: \"HolidayCalendar\", joinColumn: \"workingHoursHolidayCalendarId\", nullable: true, onDelete: \"SET NULL\", access: { create: TABLE_CREATE, read: TABLE_READ, update: TABLE_UPDATE } },"));

    let rum_session = first
        .get_text("src/generated/AnalyticsModels/RumSession.ts")
        .ok_or("RumSession.ts")?;
    assert!(rum_session.contains("identifiedUserLabel:"));
    assert!(rum_session.contains("ReadRumSessionReplayPayload"));

    assert_eq!(index.matches("export * from").count(), database + analytics);
    // Every file ends with a newline and has no trailing spaces.
    for (path, bytes) in first.files() {
        let text = std::str::from_utf8(bytes)?;
        assert!(text.ends_with('\n'), "{path}");
        assert!(!text.contains(" \n"), "{path}");
    }
    Ok(())
}

#[test]
fn internal_allowlist_never_leaks_into_public_index_and_keeps_other_secrets_excluded() -> TestResult
{
    let admin_cfg = DatabaseModelSpec {
        class_name: "GlobalConfig".to_string(),
        table_name: "GlobalConfig".to_string(),
        singular_name: "Global Config".to_string(),
        plural_name: "Global Configs".to_string(),
        crud_api_path: Some("/global-config".to_string()),
        columns: vec![
            column("_id", [NOBODY, NOBODY, NOBODY]),
            column("smtpPassword", [NOBODY, NOBODY, NOBODY]),
            column("lastModifiedByUserId", [NOBODY, NOBODY, NOBODY]),
        ],
        relations: vec![many_to_one(
            "lastModifiedByUser",
            "User",
            "lastModifiedByUserId",
        )],
        ..DatabaseModelSpec::default()
    };
    let secret_token = DatabaseModelSpec {
        class_name: "InternalSecretSession".to_string(),
        table_name: "InternalSecretSession".to_string(),
        columns: vec![column("secretHash", [NOBODY, NOBODY, NOBODY])],
        ..DatabaseModelSpec::default()
    };
    let vault = AnalyticsModelSpec {
        class_name: "SecurityUserVault".to_string(),
        table_name: "SecurityUserVaultV1".to_string(),
        ..AnalyticsModelSpec::default()
    };

    let files = generate_ts_sdk_with_internal(
        &[user_model(), admin_cfg, secret_token],
        &[vault],
        &["GlobalConfig"],
    )?;
    assert_eq!(
        files.files().keys().collect::<Vec<_>>(),
        vec![
            "src/generated/DatabaseModels/User.ts",
            "src/generated/Index.ts",
            "src/generated/InternalModels/GlobalConfig.ts",
            "src/generated/InternalModels/Index.ts",
        ]
    );
    let cfg_text = files
        .get_text("src/generated/InternalModels/GlobalConfig.ts")
        .ok_or("GlobalConfig.ts")?;
    assert!(cfg_text.contains("  smtpPassword?: string;\n"));
    assert!(cfg_text.contains("import type { User } from \"../DatabaseModels/User\";"));
    assert!(cfg_text.contains("  lastModifiedByUser?: User;\n"));

    let pub_index = files.get_text("src/generated/Index.ts").ok_or("Index.ts")?;
    assert!(!pub_index.contains("GlobalConfigDescriptor"));
    assert!(!pub_index.contains("InternalModels"));

    let int_index = files
        .get_text("src/generated/InternalModels/Index.ts")
        .ok_or("InternalModels/Index.ts")?;
    assert!(int_index.contains("GlobalConfigDescriptor"));
    assert!(!int_index.contains("InternalSecretSession"));
    assert!(!int_index.contains("SecurityUserVault"));
    Ok(())
}

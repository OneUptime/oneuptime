//! The unique rules the service holds are the models' own, a second record of a pair is refused in
//! the words of its model (#18108), and a name a project requires to be unique is refused in the
//! words that say which kind and which name (#16936).

use ou_db_pg::testing::{any_record, store_record, TestingError};
use ou_db_pg::unique_constraints::{
    name_key_sql, UNIQUE_COLUMNS_TOGETHER_SPECS, UNIQUE_COLUMN_BY_SPECS, UNIQUE_WHEN_REQUIRED_SPECS,
};
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PostgresErrorTranslator, SqlxPgExecutor,
    TakenBy, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, pg_tables, SchemaIrDocument, SchemaIrUniqueByEntry};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A project that requires unique names, and one that does not.
const STRICT: &str = "31111111-1111-4111-8111-111111111111";
const LOOSE: &str = "32222222-2222-4222-8222-222222222222";
const PERSON: &str = "33333333-3333-4333-8333-333333333333";

#[test]
fn every_unique_rule_of_the_models_is_held_and_no_other() -> TestResult {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema-ir/schema-ir.json.gz");
    let document = SchemaIrDocument::from_path(&path)?;

    let mut by_scope: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut together: BTreeSet<(String, Vec<String>)> = BTreeSet::new();
    for model in &document.postgres_models {
        let table = &model.table_name;
        for columns in &model.unique_columns_together {
            together.insert((table.clone(), columns.clone()));
        }
        for entry in model.columns.iter().flat_map(|column| &column.unique_by) {
            let SchemaIrUniqueByEntry::Object(rules) = entry else {
                return Err(format!("{table} has a unique rule of another form: {entry:?}").into());
            };
            for (column, scope) in &rules.0 {
                let scope = match scope {
                    Value::Array(columns) => columns
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect(),
                    scope => vec![scope.as_str().ok_or("a scope is a column")?.to_string()],
                };
                by_scope.insert((table.clone(), column.clone()), scope);
            }
        }
    }

    let held_by_scope: BTreeMap<(String, String), Vec<String>> = UNIQUE_COLUMN_BY_SPECS
        .iter()
        .map(|spec| {
            let scope = spec.scope_columns.iter().map(ToString::to_string).collect();
            (
                (spec.table_name.to_string(), spec.column.to_string()),
                scope,
            )
        })
        .collect();
    assert_eq!(held_by_scope, by_scope);
    assert_eq!(held_by_scope.len(), UNIQUE_COLUMN_BY_SPECS.len());

    let held_together: BTreeSet<(String, Vec<String>)> = UNIQUE_COLUMNS_TOGETHER_SPECS
        .iter()
        .map(|spec| {
            let columns = spec.columns.iter().map(ToString::to_string).collect();
            (spec.table_name.to_string(), columns)
        })
        .collect();
    assert_eq!(held_together, together);
    Ok(())
}

/// What stands between the first pair of double quotes of `text`.
fn quoted(text: &str) -> Option<&str> {
    text.split('"').nth(1)
}

/// A table, columns of it that are unique together, and what is said when they are not.
type UniquePair = (String, Vec<String>, String);

/// Every pair the models say is unique, with the table, the columns and the refusal of its model
/// file: `@UniqueColumnsTogether(["incidentId", ...], "This alert is ...")`.
fn pairs_of_the_models() -> Result<BTreeSet<UniquePair>, Box<dyn std::error::Error>> {
    let common = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/Common");
    let mut pairs = BTreeSet::new();
    for entry in std::fs::read_dir(common.join("Models/DatabaseModels"))? {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "ts") {
            continue;
        }
        let source = std::fs::read_to_string(&path)?;
        for declared in source.split("\n@UniqueColumnsTogether(").skip(1) {
            let named = |what: &str| format!("{}: {what}", path.display());
            let metadata = source.split("@TableMetadata({").nth(1);
            let table = metadata.and_then(|metadata| metadata.split("tableName: ").nth(1));
            let table = table.and_then(quoted).ok_or_else(|| named("no table"))?;
            let (columns, refusal) = declared
                .split_once(']')
                .ok_or_else(|| named("no columns"))?;
            let columns: Vec<String> = columns
                .split('"')
                .skip(1)
                .step_by(2)
                .map(str::to_string)
                .collect();
            let refusal = refusal.trim_start_matches([',', ' ', '\n']);
            let refusal = if refusal.starts_with('"') {
                quoted(refusal).map(str::to_string)
            } else {
                // The Dashboard compares this one, so it is a constant of both.
                let links =
                    std::fs::read_to_string(common.join("Types/Incident/IncidentAlertLink.ts"))?;
                let name = "export const INCIDENT_ALERT_ALREADY_LINKED_MESSAGE";
                assert!(
                    refusal.starts_with(&name["export const ".len()..]),
                    "{refusal}"
                );
                links
                    .split_once(name)
                    .and_then(|(_, value)| quoted(value).map(str::to_string))
            };
            let refusal = refusal.ok_or_else(|| named("no refusal"))?;
            pairs.insert((table.to_string(), columns, refusal));
        }
    }
    Ok(pairs)
}

#[test]
fn every_pair_is_refused_in_the_words_of_its_model() -> TestResult {
    let texts = |columns: &[&str]| columns.iter().map(ToString::to_string).collect();
    let held: BTreeSet<(String, Vec<String>, String)> = UNIQUE_COLUMNS_TOGETHER_SPECS
        .iter()
        .map(|spec| {
            let (table, refusal) = (spec.table_name.to_string(), spec.refusal.to_string());
            (table, texts(spec.columns), refusal)
        })
        .collect();
    assert_eq!(held, pairs_of_the_models()?);
    Ok(())
}

/// The check before the write says so, and so does the index, for a record that was not there yet
/// when the check looked.
#[tokio::test]
async fn a_second_record_of_a_pair_is_refused_by_the_check_and_by_the_index() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    // One of every kind, so that whatever a pair names is there.
    let (first, second) = (Uuid::from_u128(1 << 124), Uuid::from_u128(2 << 124));
    for table in pg_tables() {
        let kind = table.table_name;
        if kind != "GlobalConfig" {
            store_record(&pool, kind, &any_record(table, first, first, |_| true)).await?;
        }
    }
    for spec in UNIQUE_COLUMNS_TOGETHER_SPECS {
        let kind = spec.table_name;
        let table = find_pg_table(kind).ok_or("no such table")?;
        // The field to change is named when there is one beside the project.
        let named = match spec.columns {
            ["projectId", field] | [field, "projectId"] => Some(*field),
            _ => None,
        };
        let is_refused = |refused: &DbError| {
            matches!(refused, DbError::ValueTaken { message, key_columns, field, .. }
                if message == spec.refusal
                    && spec.columns == key_columns.as_slice()
                    && field.as_deref() == named)
        };
        let mut pair = any_record(table, first, first, |_| true);
        pair.retain(|column, _| spec.columns.contains(&column.as_str()));
        assert_eq!(pair.len(), spec.columns.len(), "{kind}");

        let root = InteractionProps::root();
        let created = service.create(table, pair.clone(), &root, vec![]).await;
        let refused = created
            .err()
            .ok_or_else(|| format!("{kind}: a second one"))?;
        assert!(is_refused(&refused), "{kind}: {refused:?}");

        let mut meanwhile = any_record(table, second, first, |_| true);
        meanwhile.extend(pair);
        match store_record(&pool, kind, &meanwhile).await {
            Err(TestingError::Sqlx(error)) => {
                let refused = PostgresErrorTranslator::translate_sqlx(&error, Some(kind));
                assert!(is_refused(&refused), "{kind}: {refused:?}");
            }
            other => return Err(format!("{kind}: {other:?}").into()),
        }
    }
    Ok(())
}

/// The index of each kind a project can require unique names for is on the very text its check
/// compares by, so that the check is one read of the index.
#[tokio::test]
async fn the_check_of_a_required_name_reads_the_index_built_for_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let index_of = |name: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT pg_get_expr(indexprs, indrelid) FROM pg_index WHERE indexrelid = to_regclass($1)",
            )
            .bind(format!("\"{name}\""))
            .fetch_optional(&pool)
            .await
        }
    };
    let mut kinds = 0;
    for spec in UNIQUE_WHEN_REQUIRED_SPECS {
        let (table, column) = (spec.table_name, spec.column);
        let sql = format!(
            "CREATE INDEX \"checked_{table}\" ON \"{table}\" (\"projectId\", ({}))",
            name_key_sql(&format!("\"{column}\"::text"))
        );
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
        let built = index_of(format!("IDX_{}_PROJECT_NAME_KEY", table.to_uppercase())).await?;
        assert!(built.is_some(), "{table} has no index of its names");
        assert_eq!(
            index_of(format!("checked_{table}")).await?,
            built,
            "{table}"
        );
        kinds += 1;
    }
    let indexes: i64 = sqlx::query_scalar(
        r"SELECT count(*) FROM pg_indexes WHERE indexname LIKE 'IDX\_%\_PROJECT\_NAME\_KEY'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(indexes, kinds);
    Ok(())
}

fn person(project: &str, permission: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(PERSON, Some(project));
    props.user_tenant_access_permission.insert(
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow(permission)],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn seeded_service(pool: &PgPool) -> Result<PgService, sqlx::Error> {
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug, \"requireUniqueNames\") VALUES ('{STRICT}', 1, 'Strict', 'strict', true), ('{LOOSE}', 1, 'Loose', 'loose', false)"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{PERSON}', 1, 'person@example.com', 'person')"),
        // One status each, of the project's own ID.
        "INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) SELECT _id, 1, _id, 'Operational', slug, '#2ab57d', 1 FROM \"Project\"".to_string(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    }
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// What a write was refused with, and who it says has the name.
fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> (String, Option<TakenBy>) {
    match result {
        Err(DbError::NameTaken {
            message, taken_by, ..
        }) => (message, taken_by.map(|holder| *holder)),
        Err(DbError::BadData(message)) => (message, None),
        other => (format!("not refused: {other:?}"), None),
    }
}

#[tokio::test]
async fn a_name_the_project_requires_to_be_unique_is_refused_with_its_kind_and_the_name(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = &seeded_service(&pool).await?;
    let monitors = find_pg_table("Monitor").ok_or("no Monitor table")?;
    let keys = find_pg_table("ApiKey").ok_or("no ApiKey table")?;
    let owner = person(STRICT, "ProjectOwner");
    let root = InteractionProps::root();
    let monitor = |project: &str, name: &str| {
        row(json!({
            "projectId": project,
            "name": name,
            "monitorType": "Manual",
            "currentMonitorStatusId": project
        }))
    };
    let create = |data: Map<String, Value>, props: &InteractionProps| {
        let props = props.clone();
        async move {
            let created = service.create(monitors, data, &props, vec![]).await?;
            let id = created.record.get("_id").and_then(Value::as_str);
            Ok::<_, DbError>(id.unwrap_or_default().to_string())
        }
    };
    let rename = |id: &str, name: &str| {
        let query = row(json!({ "_id": id }));
        let data = row(json!({ "name": name, "description": "Edited" }));
        service.update_by(monitors, UpdateBy::new(query, data, owner.clone()))
    };

    let api = create(monitor(STRICT, "API  health"), &owner).await?;
    let web = create(monitor(STRICT, "Web"), &owner).await?;

    // Whatever its case and white space, by the name of the monitor that has it.
    let holder = Some(TakenBy {
        is_archived: false,
        id: Some(api.clone()),
    });
    let taken = "Another monitor in this project is already called API health, and the project requires unique names. Pick another name.";
    assert_eq!(
        refusal(create(monitor(STRICT, " api\u{a0}HEALTH "), &owner).await),
        (taken.to_string(), holder.clone())
    );
    assert_eq!(
        refusal(rename(&web, "API Health").await),
        (taken.to_string(), holder)
    );

    // To somebody who may not read that monitor: the name as they wrote it, and nothing of it.
    let blind = person(STRICT, "CreateProjectMonitor");
    assert_eq!(
        refusal(create(monitor(STRICT, "api health"), &blind).await),
        (
            "Another monitor in this project is already called api health, and the project requires unique names. Pick another name.".to_string(),
            Some(TakenBy::default())
        )
    );

    // An archived one keeps its name.
    let mut archived = monitor(STRICT, "Legacy");
    archived.insert("isArchived".to_string(), json!(true));
    let legacy = create(archived, &root).await?;
    assert_eq!(
        refusal(create(monitor(STRICT, "legacy"), &owner).await),
        (
            "An archived monitor in this project is already called Legacy, and the project requires unique names. Unarchive it, or pick another name.".to_string(),
            Some(TakenBy { is_archived: true, id: Some(legacy) })
        )
    );

    // A kind of two words, one an acronym. A hook, which this service has not, makes its secret.
    let key = || {
        row(
            json!({ "projectId": STRICT, "name": "Deploy", "expiresAt": "2030-01-01T00:00:00.000Z" }),
        )
    };
    let mut first = key();
    first.insert("apiKey".to_string(), json!("made by the hook"));
    service.create(keys, first, &root, vec![]).await?;
    assert_eq!(
        refusal(service.create(keys, key(), &owner, vec![]).await).0,
        "Another API key in this project is already called Deploy, and the project requires unique names. Pick another name."
    );

    // Two that got one name before the project required it: each is saved with its name, or a
    // change of its case, and renamed apart; neither is renamed onto the other's.
    let twin = create(monitor(STRICT, "web"), &root).await?;
    assert_eq!(rename(&web, "Web").await?, 1);
    assert_eq!(rename(&twin, "WEB").await?, 1);
    assert_eq!(rename(&twin, "Web 2").await?, 1);
    assert!(refusal(rename(&twin, "Web").await)
        .0
        .contains("already called Web"));

    // Several renamed at once: refused where the project requires unique names, and only there.
    let rename_all = |project: &str| {
        let query = row(json!({ "projectId": project }));
        let data = row(json!({ "name": "Same" }));
        let props = person(project, "ProjectOwner");
        service.update_by(monitors, UpdateBy::new(query, data, props))
    };
    assert_eq!(
        refusal(rename_all(STRICT).await).0,
        "One update cannot give several records of one kind the same name while the project requires unique names. Rename them one at a time."
    );
    for _ in 0..2 {
        create(monitor(LOOSE, "Web"), &person(LOOSE, "ProjectOwner")).await?;
    }
    assert_eq!(rename_all(LOOSE).await?, 2);
    Ok(())
}

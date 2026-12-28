//! The unique rules the service holds are the models' own, a second record of a pair is refused in
//! the words of its model (#18108), and a name a project requires to be unique is refused in the
//! words that say which kind and which name (#16936), also to one of two that take it at the same
//! moment (#20017).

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
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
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

/// A monitor called `name`, as it is created.
fn monitor(project: &str, name: &str) -> Map<String, Value> {
    row(json!({
        "projectId": project,
        "name": name,
        "monitorType": "Manual",
        "currentMonitorStatusId": project
    }))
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

/// Waits until so many statements of this database wait for something that another one holds.
async fn until_waiting(pool: &PgPool, statements: i64) -> Result<(), sqlx::Error> {
    let waiting = "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
    while sqlx::query_scalar::<_, i64>(waiting)
        .fetch_one(pool)
        .await?
        < statements
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// What two writes to `table` come to that are made at the same moment: each has looked whether
/// its name is free before either is written.
pub(crate) async fn at_once<T>(
    pool: &PgPool,
    table: &str,
    one: impl Future<Output = Result<T, DbError>>,
    other: impl Future<Output = Result<T, DbError>>,
) -> Result<[Result<T, DbError>; 2], Box<dyn std::error::Error>> {
    let mut held = pool.begin().await?;
    let hold = format!("LOCK TABLE \"{table}\" IN SHARE MODE");
    sqlx::query(sqlx::AssertSqlSafe(hold))
        .execute(&mut *held)
        .await?;
    let let_go = async {
        until_waiting(pool, 2).await?;
        held.commit().await
    };
    let all = async { tokio::join!(one, other, let_go) };
    let (one, other, let_go) = tokio::time::timeout(Duration::from_secs(30), all).await?;
    let_go?;
    Ok([one, other])
}

/// Creates a monitor as the owner of its project, and returns its id.
async fn added(service: &PgService, project: &str, name: &str) -> Result<String, DbError> {
    let monitors = find_pg_table("Monitor").ok_or(DbError::BadData("no such table".into()))?;
    let owner = person(project, "ProjectOwner");
    let created = service.create(monitors, monitor(project, name), &owner, vec![]);
    let id = created.await?.record["_id"].as_str().map(str::to_string);
    Ok(id.unwrap_or_default())
}

/// Renames a monitor of the project that requires unique names as its owner, and returns its id.
async fn renamed(service: &PgService, id: &str, name: &str) -> Result<String, DbError> {
    let monitors = find_pg_table("Monitor").ok_or(DbError::BadData("no such table".into()))?;
    let (query, data) = (row(json!({ "_id": id })), row(json!({ "name": name })));
    let update_by = UpdateBy::new(query, data, person(STRICT, "ProjectOwner"));
    assert_eq!(service.update_by(monitors, update_by).await?, 1);
    Ok(id.to_string())
}

/// Two creates, two renames, and a create and a rename: whichever comes first gets the name, and
/// the other is refused as one of a taken name is, with the ID of the monitor that has it.
#[tokio::test]
async fn of_two_that_take_one_name_at_the_same_moment_one_gets_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = &seeded_service(&pool).await?;
    let first = added(service, STRICT, "First").await?;
    let second = added(service, STRICT, "Second").await?;
    let third = added(service, STRICT, "Third").await?;

    let one = added(service, STRICT, "Billing");
    let other = added(service, STRICT, " billing ");
    let creates = at_once(&pool, "Monitor", one, other).await?;
    let one = renamed(service, &first, "Checkout");
    let other = renamed(service, &second, "CHECKOUT");
    let renames = at_once(&pool, "Monitor", one, other).await?;
    let one = added(service, STRICT, "Search");
    let other = renamed(service, &third, "search");
    let both = at_once(&pool, "Monitor", one, other).await?;

    for (name, [one, other]) in [
        ("billing", creates),
        ("checkout", renames),
        ("search", both),
    ] {
        let (saved, refused) = match (one, other) {
            (Ok(id), refused @ Err(_)) | (refused @ Err(_), Ok(id)) => (id, refused),
            both => return Err(format!("{name}: not one of the two is saved: {both:?}").into()),
        };
        let held: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT "_id"::text, "name" FROM "Monitor" WHERE lower(btrim("name")) = $1"#,
        )
        .bind(name)
        .fetch_all(&pool)
        .await?;
        let [(id, shown)] = held.as_slice() else {
            return Err(format!("{name}: {held:?}").into());
        };
        assert_eq!(*id, saved, "{name}");
        let holder = TakenBy {
            is_archived: false,
            id: Some(saved),
        };
        let says = format!(
            "Another monitor in this project is already called {}, and the project requires unique names. Pick another name.",
            shown.trim()
        );
        assert_eq!(refusal(refused), (says, Some(holder)), "{name}");
    }

    // Names may repeat where the project does not require unique ones.
    let one = added(service, LOOSE, "Billing");
    let other = added(service, LOOSE, "Billing");
    let [one, other] = at_once(&pool, "Monitor", one, other).await?;
    assert_ne!(one?, other?);
    Ok(())
}

/// A create that is under way keeps nobody waiting but one of its own name: not one of another
/// name, of another kind or in another project.
#[tokio::test]
async fn a_write_waits_only_for_another_one_of_its_own_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = &seeded_service(&pool).await?;
    let slow = Uuid::from_u128(5);
    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = true"#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority)
           VALUES ($1, 1, $2::uuid, 'Slow', 'slow', '#ff0000', 2)"#,
    )
    .bind(slow)
    .bind(STRICT)
    .execute(&pool)
    .await?;
    let monitors = find_pg_table("Monitor").ok_or("no Monitor table")?;
    let templates = find_pg_table("IncidentNoteTemplate").ok_or("no IncidentNoteTemplate table")?;
    let owner = person(STRICT, "ProjectOwner");

    // The first one stands still in the middle of its write, which needs the row of its status.
    let mut held = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "MonitorStatus" WHERE "_id" = $1 FOR UPDATE"#)
        .bind(slow)
        .execute(&mut *held)
        .await?;
    let mut web = monitor(STRICT, "Web");
    web.insert("currentMonitorStatusId".to_string(), json!(slow));
    let first = service.create(monitors, web, &owner, vec![]);
    let meanwhile = async {
        until_waiting(&pool, 1).await?;
        added(service, STRICT, "Web 2").await?;
        added(service, LOOSE, "Web").await?;
        let template = json!({ "projectId": STRICT, "templateName": "Web", "templateDescription": "d", "note": "n" });
        let template = service.create(templates, row(template), &owner, vec![]);
        template.await?;
        let let_go = async {
            until_waiting(&pool, 2).await?;
            held.commit().await
        };
        let (second, let_go) = tokio::join!(added(service, STRICT, "web"), let_go);
        let_go?;
        Ok::<_, Box<dyn std::error::Error>>(second)
    };
    let all = async { tokio::join!(first, meanwhile) };
    let (first, second) = tokio::time::timeout(Duration::from_secs(30), all).await?;
    let first = first?.record["_id"].as_str().map(str::to_string);
    let (says, holder) = refusal(second?);
    assert!(says.contains("already called Web, and"), "{says}");
    assert_eq!(holder.and_then(|holder| holder.id), first);
    Ok(())
}

/// Live-Postgres `@UniqueColumnBy`, `@UniqueColumnsTogether`, `@UniqueNameWhenRequired`, and
/// tenant-relation validation compare UUIDs canonically regardless of case or surrounding
/// whitespace (#21232).
#[tokio::test]
async fn uppercase_and_padded_uuids_enforce_unique_rules_and_tenant_relation_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded_service(&pool).await?;

    let project_id = Uuid::parse_str("a1b2c3d4-e5f6-4111-8111-abcdef123456")?;
    let other_project_id = Uuid::parse_str("b2c3d4e5-f6a7-4222-8222-bcdef1234567")?;
    let user_id = Uuid::parse_str("c3d4e5f6-a7b8-4333-8333-cdef12345678")?;
    for (pid, slug) in [(project_id, "case-proj"), (other_project_id, "other-proj")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", version, name, slug, "requireUniqueNames") VALUES ($1, 1, $2, $2, true)"#,
        )
        .bind(pid)
        .bind(slug)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority)
               VALUES ($1, 1, $1, 'Operational', 'operational', '#00ff00', 1)"#,
        )
        .bind(pid)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, name, email, slug)
           VALUES ($1, 1, 'Case User', 'case-user@example.com', 'case-user')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    let team_id = Uuid::parse_str("d4e5f6a7-b8c9-4444-8444-def123456789")?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Core', 'core')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let pid_lower = project_id.to_string();
    let pid_upper = pid_lower.to_uppercase();
    let owner = person(&pid_lower, "ProjectOwner");

    // 1. Tenant relation validation accepts the same project UUID in uppercase or padded form,
    //    and still rejects a different project UUID.
    let monitors = find_pg_table("Monitor").ok_or("no Monitor table")?;
    let mut with_upper_rel = monitor(&pid_lower, "Uppercase Relation Monitor");
    with_upper_rel.insert(
        "project".to_string(),
        json!({ "_id": format!("  {pid_upper}  ") }),
    );
    let created_monitor = service
        .create(monitors, with_upper_rel, &owner, Vec::new())
        .await?;
    let monitor_id = Uuid::parse_str(
        created_monitor.record["_id"]
            .as_str()
            .ok_or("monitor _id")?,
    )?;

    let mut with_wrong_rel = monitor(&pid_lower, "Wrong Project Monitor");
    with_wrong_rel.insert(
        "project".to_string(),
        json!({ "_id": other_project_id.to_string().to_uppercase() }),
    );
    let wrong_rel_err = service
        .create(monitors, with_wrong_rel, &owner, Vec::new())
        .await
        .err()
        .ok_or("expected cross-project relation refusal")?;
    assert!(
        matches!(wrong_rel_err, DbError::BadData(ref msg) if msg.contains("does not belong to this project")),
        "{wrong_rel_err:?}"
    );

    // 2. @UniqueColumnsTogether: MonitorOwnerUser(["monitorId", "userId", "projectId"]) must
    //    refuse a duplicate even when monitorId / userId are sent in uppercase with whitespace.
    let owner_users = find_pg_table("MonitorOwnerUser").ok_or("no MonitorOwnerUser table")?;
    service
        .create(
            owner_users,
            row(json!({
                "projectId": pid_lower,
                "monitorId": monitor_id.to_string(),
                "userId": user_id.to_string(),
            })),
            &owner,
            Vec::new(),
        )
        .await?;
    let dup_owner_err = service
        .create(
            owner_users,
            row(json!({
                "projectId": pid_lower,
                "monitorId": format!("  {}  ", monitor_id.to_string().to_uppercase()),
                "userId": user_id.to_string().to_uppercase(),
            })),
            &owner,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected @UniqueColumnsTogether refusal for uppercase UUIDs")?;
    assert!(
        matches!(dup_owner_err, DbError::ValueTaken { ref message, .. } if message == "This user is already an owner of this monitor."),
        "{dup_owner_err:?}"
    );

    // 3. @UniqueColumnBy: Label(name) scoped by projectId (and DashboardOIDC(name) scoped by
    //    non-tenant UUID dashboardId) must refuse duplicates when scope UUID is uppercase/padded.
    let labels = find_pg_table("Label").ok_or("no Label table")?;
    let root = InteractionProps::root();
    service
        .create(
            labels,
            row(json!({
                "projectId": pid_lower,
                "name": "Production",
                "color": "#ff0000",
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let dup_label_err = service
        .create(
            labels,
            row(json!({
                "projectId": format!("  {pid_upper}  "),
                "name": "production",
                "color": "#00ff00",
            })),
            &root,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected @UniqueColumnBy refusal for uppercase/padded projectId")?;
    assert!(
        matches!(dup_label_err, DbError::NameTaken { ref message, .. } if message.contains("already exists")),
        "{dup_label_err:?}"
    );

    // Non-tenant UUID scope column via non-root caller: DashboardOIDC(name) scoped by dashboardId.
    let dashboards = find_pg_table("Dashboard").ok_or("no Dashboard table")?;
    let created_dash = service
        .create(
            dashboards,
            row(json!({
                "projectId": pid_lower,
                "name": "Ops Dashboard",
                "dashboardViewConfig": {},
            })),
            &owner,
            Vec::new(),
        )
        .await?;
    let dash_id = Uuid::parse_str(created_dash.record["_id"].as_str().ok_or("dashboard _id")?)?;
    let oidc = find_pg_table("DashboardOIDC").ok_or("no DashboardOIDC table")?;
    service
        .create(
            oidc,
            row(json!({
                "projectId": pid_lower,
                "dashboardId": dash_id.to_string(),
                "name": "Okta",
                "description": "Okta SSO",
                "discoveryURL": "https://idp.example.com/.well-known/openid-configuration",
                "issuerURL": "https://idp.example.com",
                "clientId": "cid",
                "clientSecret": "csec",
                "scopes": "openid email",
                "emailClaimName": "email",
            })),
            &owner,
            Vec::new(),
        )
        .await?;
    let dup_oidc_err = service
        .create(
            oidc,
            row(json!({
                "projectId": pid_lower,
                "dashboardId": format!(" {} ", dash_id.to_string().to_uppercase()),
                "name": "okta",
                "description": "Okta SSO 2",
                "discoveryURL": "https://idp2.example.com/.well-known/openid-configuration",
                "issuerURL": "https://idp2.example.com",
                "clientId": "cid2",
                "clientSecret": "csec2",
                "scopes": "openid email",
                "emailClaimName": "email",
            })),
            &owner,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected @UniqueColumnBy refusal for uppercase dashboardId")?;
    assert!(
        matches!(dup_oidc_err, DbError::NameTaken { ref message, .. } if message.contains("already exists")),
        "{dup_oidc_err:?}"
    );

    Ok(())
}

/// Sixteen simultaneous `@UniqueColumnBy` creates for the same `Label` name in one project create
/// exactly one row and refuse the other fifteen with `NameTaken`; two simultaneous renames onto
/// the same target name likewise let only one through (#21704).
#[tokio::test]
async fn sixteen_concurrent_label_creates_with_same_name_make_one_row() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Race Proj', $2)"#,
    )
    .bind(pid)
    .bind(format!("race-proj-{}", pid.simple()))
    .execute(&pool)
    .await?;

    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let labels = find_pg_table("Label").ok_or("no Label table")?;
    let owner = person(&pid.to_string(), "ProjectOwner");

    let barrier = Arc::new(tokio::sync::Barrier::new(16));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..16 {
        let svc = Arc::clone(&svc);
        let owner = owner.clone();
        let barrier = Arc::clone(&barrier);
        let pid_str = pid.to_string();
        set.spawn(async move {
            barrier.wait().await;
            svc.create(
                labels,
                row(json!({
                    "projectId": pid_str,
                    "name": "Critical",
                    "color": "#ef4444",
                })),
                &owner,
                Vec::new(),
            )
            .await
        });
    }

    let mut ok_count = 0usize;
    let mut taken_count = 0usize;
    while let Some(res) = set.join_next().await {
        match res? {
            Ok(_) => ok_count += 1,
            Err(DbError::NameTaken { ref message, .. })
                if message == "Label with the same name already exists." =>
            {
                taken_count += 1;
            }
            Err(other) => {
                return Err(format!("unexpected concurrent create error: {other:?}").into())
            }
        }
    }
    assert_eq!(ok_count, 1);
    assert_eq!(taken_count, 15);

    let db_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Label" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(db_count, 1);

    // Concurrent renames of two distinct labels to the same new name also serialize cleanly.
    let first = svc
        .create(
            labels,
            row(json!({ "projectId": pid.to_string(), "name": "Alpha", "color": "#111111" })),
            &owner,
            Vec::new(),
        )
        .await?
        .record;
    let second = svc
        .create(
            labels,
            row(json!({ "projectId": pid.to_string(), "name": "Beta", "color": "#222222" })),
            &owner,
            Vec::new(),
        )
        .await?
        .record;
    let id1 = first["_id"].as_str().ok_or("id1")?.to_string();
    let id2 = second["_id"].as_str().ok_or("id2")?.to_string();

    let upd_barrier = Arc::new(tokio::sync::Barrier::new(2));
    let mut upd_set = tokio::task::JoinSet::new();
    for id in [id1, id2] {
        let svc = Arc::clone(&svc);
        let owner = owner.clone();
        let barrier = Arc::clone(&upd_barrier);
        upd_set.spawn(async move {
            barrier.wait().await;
            svc.update_by(
                labels,
                UpdateBy::new(
                    row(json!({ "_id": id })),
                    row(json!({ "name": "Gamma" })),
                    owner,
                ),
            )
            .await
        });
    }
    let mut upd_ok = 0usize;
    let mut upd_taken = 0usize;
    while let Some(res) = upd_set.join_next().await {
        match res? {
            Ok(1) => upd_ok += 1,
            Err(DbError::NameTaken { .. }) => upd_taken += 1,
            other => return Err(format!("unexpected concurrent update result: {other:?}").into()),
        }
    }
    assert_eq!((upd_ok, upd_taken), (1, 1));
    Ok(())
}

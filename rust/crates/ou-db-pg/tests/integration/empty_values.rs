//! What nothing (`null`) means in a write, over a real PostgreSQL holding the Node release's
//! schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a list
//! without records, the default of a setting that always has a value, and a refusal for a field
//! that has none. An empty text for a date means nothing too (#20587).

use async_trait::async_trait;
use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgColumnDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
/// The record whose settings are sent as nothing, and the one that was never told any.
const EMPTIED: Uuid = Uuid::from_u128(0x66666666_6666_4666_8666_666666666666);
const UNTOLD: Uuid = Uuid::from_u128(0x77777777_7777_4777_8777_777777777777);

fn service_over(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

/// Whether `column` is a setting that always has a value, and a default for it.
fn is_setting(column: &PgColumnDescriptor) -> bool {
    !column.nullable
        && !column.computed
        && column.default_value.is_some()
        && !["_id", "createdAt", "updatedAt", "version"].contains(&column.name)
}

/// The row `id` of `table`, as the database holds it.
async fn stored(pool: &PgPool, table: &str, id: Uuid) -> TestResult<Value> {
    let sql = format!(r#"SELECT to_jsonb(row) FROM "{table}" row WHERE _id = $1"#);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
async fn every_setting_sent_as_nothing_is_its_default() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service_over(&pool);
    let root = InteractionProps::root();
    let mut settings_checked = 0;
    let mut wrong = Vec::new();
    for table in pg_tables() {
        let kind = table.table_name;
        let settings: Vec<_> = table.columns().iter().filter(|c| is_setting(c)).collect();
        // There is one record of the server's own settings, and the database has it already.
        if settings.is_empty() || kind == "GlobalConfig" {
            continue;
        }
        let told = any_record(table, EMPTIED, EMPTIED, |column| !column.nullable);
        let untold = any_record(table, UNTOLD, UNTOLD, |column| {
            !column.nullable && !is_setting(column)
        });
        for record in [&told, &untold] {
            store_record(&pool, kind, record)
                .await
                .map_err(|error| format!("{kind}: {error}"))?;
        }
        let nothing: PgRow = settings
            .iter()
            .map(|column| (column.name.to_string(), Value::Null))
            .collect();
        if let Err(error) = service
            .update_one_by_id(table, EMPTIED, nothing, None, &root)
            .await
        {
            wrong.push(format!("{kind}: {error}"));
            continue;
        }
        let emptied = stored(&pool, kind, EMPTIED).await?;
        let untold = stored(&pool, kind, UNTOLD).await?;
        for column in settings {
            let (is, default) = (&emptied[column.name], &untold[column.name]);
            // Such as the time of the write, which is another in each record.
            let is_worked_out = column.sql_type == "timestamptz";
            let is_default = if is_worked_out {
                !is.is_null() && *is != told[column.name]
            } else {
                is == default
            };
            if !is_default {
                wrong.push(format!("{kind}.{}: {is}, not {default}", column.name));
            }
            settings_checked += 1;
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(settings_checked > 1_100, "{settings_checked}");
    Ok(())
}

#[tokio::test]
async fn a_list_sent_as_nothing_has_no_records() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service_over(&pool);
    let root = InteractionProps::root();
    let is_needed = |column: &PgColumnDescriptor| !column.nullable && !is_setting(column);
    // The project, and the state, the severity and the label each record names.
    for kind in [
        "Project",
        "Label",
        "IncidentState",
        "IncidentSeverity",
        "AlertState",
        "AlertSeverity",
        "ScheduledMaintenanceState",
    ] {
        let table = find_pg_table(kind).ok_or(kind)?;
        store_record(&pool, kind, &any_record(table, PROJECT, PROJECT, is_needed)).await?;
    }
    let label = json!({ "_id": PROJECT });
    let select = json!({ "labels": { "_id": true }, "title": true });
    let select = select.as_object();

    for kind in ["Incident", "Alert", "ScheduledMaintenance"] {
        let table = find_pg_table(kind).ok_or(kind)?;
        let lists: Map<String, Value> = table
            .relations()
            .iter()
            .filter(|relation| relation.relation_type == "many-to-many")
            .map(|relation| (relation.property_name.to_string(), Value::Null))
            .collect();
        assert!(lists.len() > 15, "{kind}: {lists:?}");

        let mut record = any_record(table, PROJECT, PROJECT, is_needed);
        record.extend(lists.clone());
        let made = service.create(table, record, &root, vec![]).await?;
        let id = Uuid::parse_str(made.record["_id"].as_str().ok_or("no id")?)?;
        let labels = async || -> TestResult<Value> {
            let read = service.find_one_by_id(table, id, select, &root).await?;
            Ok(read.ok_or("not there")?["labels"].clone())
        };
        assert_eq!(labels().await?, json!([]), "{kind}");

        let mut one_label = PgRow::new();
        one_label.insert("labels".to_string(), json!([label]));
        service
            .update_one_by_id(table, id, one_label, None, &root)
            .await?;
        assert_eq!(labels().await?, json!([label]), "{kind}");
        service
            .update_one_by_id(table, id, lists, None, &root)
            .await?;
        assert_eq!(labels().await?, json!([]), "{kind}");

        // A field without a default is refused, in the words of a create without it.
        let mut untitled = PgRow::new();
        untitled.insert("title".to_string(), Value::Null);
        let refused = service
            .update_one_by_id(table, id, untitled, None, &root)
            .await;
        assert_eq!(
            refused.map_err(|error| error.to_string()),
            Err("title is required. Fill in Title, then try again.".to_string()),
            "{kind}"
        );
    }
    Ok(())
}

/// A layer of hooks that notes the end each write of an announcement gives it.
#[derive(Debug, Default)]
struct EndsWritten(Mutex<Vec<Value>>);

impl EndsWritten {
    fn note(&self, data: &PgRow) {
        self.0.lock().extend(data.get("endAnnouncementAt").cloned());
    }
}

#[async_trait]
impl ModelHooks for EndsWritten {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.note(&create_by.data);
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.note(&update_by.data);
        Ok(OnUpdate::new(update_by))
    }
}

#[tokio::test]
async fn a_date_sent_as_an_empty_text_is_none() -> TestResult {
    const KIND: &str = "StatusPageAnnouncement";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ends = Arc::new(EndsWritten::default());
    let mut hooks = PgHookRegistry::default();
    hooks.register_additional(KIND, Arc::clone(&ends) as Arc<dyn ModelHooks>)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();
    let is_needed = |column: &PgColumnDescriptor| !column.nullable && !is_setting(column);
    let project = find_pg_table("Project").ok_or("Project")?;
    let project = any_record(project, PROJECT, PROJECT, is_needed);
    store_record(&pool, "Project", &project).await?;
    let table = find_pg_table(KIND).ok_or(KIND)?;
    let writes =
        |column: &str, value: &Value| PgRow::from_iter([(column.to_string(), value.clone())]);

    for empty in [
        json!(""),
        json!(" "),
        json!({ "_type": "DateTime", "value": "" }),
    ] {
        let mut announcement = any_record(table, PROJECT, PROJECT, is_needed);
        announcement.insert("_id".to_string(), json!(Uuid::new_v4()));
        announcement.extend(writes("endAnnouncementAt", &empty));
        let made = service.create(table, announcement, &root, vec![]).await?;
        let id = Uuid::parse_str(made.record["_id"].as_str().ok_or("no id")?)?;
        let end = async || -> TestResult<Value> {
            Ok(stored(&pool, KIND, id).await?["endAnnouncementAt"].clone())
        };
        assert_eq!(end().await?, Value::Null, "{empty}");

        let date = json!("2099-01-01T00:00:00.000Z");
        for (value, has_end) in [(&date, true), (&empty, false)] {
            service
                .update_one_by_id(table, id, writes("endAnnouncementAt", value), None, &root)
                .await?;
            assert_eq!(end().await?.is_string(), has_end, "{empty}");
        }
        let seen = std::mem::take(&mut *ends.0.lock());
        assert_eq!(seen, [Value::Null, date, Value::Null], "{empty}");

        // A date it always has is asked for in the words of a write without it.
        let refused = service
            .update_one_by_id(table, id, writes("showAnnouncementAt", &empty), None, &root)
            .await;
        assert_eq!(
            refused.map_err(|error| error.to_string()),
            Err("showAnnouncementAt is required. Fill in Show At, then try again.".to_string()),
            "{empty}"
        );
    }
    Ok(())
}

//! What is told of a table's writes (`PgHookRegistry::tell_of_writes`), with `PgService` over a
//! real PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`):
//! every way the service writes rows, with hooks or without, and nothing for a write that wrote
//! none.

use async_trait::async_trait;
use ou_db_pg::written_rows::{RowsWritten, WrittenRowsListener};
use ou_db_pg::{
    HookRegistryError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ACME: &str = "11111111-1111-4111-8111-111111111111";
const GLOBEX: &str = "22222222-2222-4222-8222-222222222222";
const TABLE: &str = "LogDropFilter";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// One write, as it was told: the projects, the columns, and the names of the table's rows that
/// another connection read just then.
#[derive(Debug, PartialEq, Eq)]
struct Told {
    projects: Vec<String>,
    columns: Vec<String>,
    names: Vec<String>,
    are_deleted: bool,
}

fn told(projects: &[&str], columns: &[&str], names: &[&str]) -> Told {
    let texts = |texts: &[&str]| texts.iter().map(ToString::to_string).collect();
    Told {
        projects: texts(projects),
        columns: texts(columns),
        names: texts(names),
        are_deleted: false,
    }
}

struct Listener {
    pool: PgPool,
    told: Mutex<Vec<Told>>,
}

impl Listener {
    /// What it was told since it was last asked.
    fn take(&self) -> Vec<Told> {
        std::mem::take(&mut *self.told.lock())
    }
}

#[async_trait]
impl WrittenRowsListener for Listener {
    async fn rows_written(&self, written: RowsWritten<'_>) {
        let names = sqlx::query_scalar::<_, String>(
            r#"SELECT "name" FROM "LogDropFilter" WHERE "deletedAt" IS NULL ORDER BY "name""#,
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let mut projects = written.project_ids;
        projects.sort();
        self.told.lock().push(Told {
            projects,
            columns: written.columns.iter().map(ToString::to_string).collect(),
            names: std::iter::once(written.table_name.to_string())
                .chain(names)
                .collect(),
            are_deleted: written.are_deleted,
        });
    }
}

async fn add(service: &PgService, project: &str, name: &str, ignore: bool) -> TestResult<Uuid> {
    let mut props = InteractionProps::root();
    props.ignore_hooks = ignore;
    let filter = json!({
        "projectId": project,
        "name": name,
        "filterQuery": "severityText = 'DEBUG'",
        "action": "drop",
        "isEnabled": true
    });
    let created = service
        .create(table(TABLE)?, row(filter), &props, Vec::new())
        .await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("no _id")?)?)
}

#[tokio::test]
async fn every_write_of_a_table_is_told_once_it_is_committed() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    for (project, slug) in [(ACME, "acme"), (GLOBEX, "globex")] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, $2, $2)"#,
        )
        .bind(project)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    let listener = Arc::new(Listener {
        pool: pool.clone(),
        told: Mutex::default(),
    });
    let mut hooks = PgHookRegistry::new();
    hooks.tell_of_writes(TABLE, Arc::clone(&listener) as Arc<dyn WrittenRowsListener>)?;
    // One listener a table, and only a table of OneUptime's.
    assert_eq!(
        hooks.tell_of_writes(TABLE, Arc::clone(&listener) as Arc<dyn WrittenRowsListener>),
        Err(HookRegistryError::AlreadyRegistered(TABLE))
    );
    assert_eq!(
        hooks.tell_of_writes(
            "NoTable",
            Arc::clone(&listener) as Arc<dyn WrittenRowsListener>
        ),
        Err(HookRegistryError::UnknownTable("NoTable".to_string()))
    );
    assert!(hooks.told_of_writes("Label").is_none());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let filters = table(TABLE)?;
    let root = InteractionProps::root();
    let mut no_hooks = InteractionProps::root();
    no_hooks.ignore_hooks = true;

    // A create, one that skips the hooks too.
    let a = add(&service, ACME, "a", false).await?;
    let b = add(&service, ACME, "b", true).await?;
    let c = add(&service, GLOBEX, "c", false).await?;
    assert_eq!(
        listener.take(),
        [
            told(&[ACME], &[], &[TABLE, "a"]),
            told(&[ACME], &[], &[TABLE, "a", "b"]),
            told(&[GLOBEX], &[], &[TABLE, "a", "b", "c"]),
        ]
    );

    // An update, and one of the rows of two projects in one write.
    let name = row(json!({ "name": "a2" }));
    service
        .update_one_by_id(filters, a, name, None, &no_hooks)
        .await?;
    let both = json!({ "_id": { "_type": "Includes", "value": [a, c] } });
    let off = row(json!({ "isEnabled": false }));
    let update = UpdateBy::new(row(both), off, root.clone());
    assert_eq!(service.update_by(filters, update).await?, 2);
    assert_eq!(
        listener.take(),
        [
            told(&[ACME], &["name"], &[TABLE, "a2", "b", "c"]),
            told(&[ACME, GLOBEX], &["isEnabled"], &[TABLE, "a2", "b", "c"]),
        ]
    );

    // A column written by id does not say whose the row is.
    let count = row(json!({ "droppedCount": 3 }));
    assert!(
        service
            .update_columns_by_id_without_hooks(filters, a, count)
            .await?
    );
    assert_eq!(
        listener.take(),
        [told(&[], &["droppedCount"], &[TABLE, "a2", "b", "c"])]
    );

    // A move in the list.
    let moved = service.move_in_list(filters, b, a, &root).await?;
    assert!(!moved.changed_rows.is_empty(), "{moved:?}");
    assert_eq!(
        listener.take(),
        [told(&[ACME], &[], &[TABLE, "a2", "b", "c"])]
    );

    // An update that fails at its second row: the first is written.
    sqlx::query(r#"CREATE UNIQUE INDEX "one_name" ON "LogDropFilter" ("projectId", "name")"#)
        .execute(&pool)
        .await?;
    let both = json!({ "_id": { "_type": "Includes", "value": [a, b] } });
    let same = row(json!({ "name": "same" }));
    let update = UpdateBy::new(row(both), same, no_hooks.clone());
    assert!(service.update_by(filters, update).await.is_err());
    let after = listener.take();
    assert_eq!(after.len(), 1, "{after:?}");
    assert_eq!(after[0].projects, [ACME]);
    assert!(after[0].names.contains(&"same".to_string()), "{after:?}");

    // Writes that reach no row, and those of another table, are not told.
    let nobody = Uuid::new_v4();
    let name = row(json!({ "name": "d" }));
    assert_eq!(
        service
            .update_one_by_id(filters, nobody, name.clone(), None, &root)
            .await?,
        0
    );
    assert!(
        !service
            .update_columns_by_id_without_hooks(filters, nobody, name)
            .await?
    );
    assert_eq!(
        service
            .delete_one_by_id(filters, nobody, false, &root)
            .await?,
        0
    );
    let label = json!({ "projectId": ACME, "name": "tier", "color": "#0000ff" });
    service
        .create(table("Label")?, row(label), &root, Vec::new())
        .await?;
    assert_eq!(listener.take(), []);

    // A delete, and one for good.
    let names: Vec<String> = sqlx::query_scalar(r#"SELECT "name" FROM "LogDropFilter""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(names.len(), 3);
    service.delete_one_by_id(filters, c, false, &root).await?;
    service
        .delete_one_by_id(filters, a, true, &no_hooks)
        .await?;
    let after = listener.take();
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(after.iter().all(|told| told.are_deleted), "{after:?}");
    assert_eq!(after[0].projects, [GLOBEX]);
    assert!(!after[0].names.contains(&"c".to_string()), "{after:?}");
    assert_eq!(after[1].projects, [ACME]);
    assert_eq!(after[1].names.len(), 2, "{after:?}");
    Ok(())
}

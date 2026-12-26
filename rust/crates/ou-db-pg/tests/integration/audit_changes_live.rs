//! What the audit log is told a record was made with, an update changed, and a deleted record held,
//! read out of a real PostgreSQL holding the Node release's schema: each column as the row held it
//! and as it holds it now, whatever its type.

use ou_db_pg::{
    join_table_columns, InteractionProps, PgService, PgServiceConfig, RecordingAuditEmitter,
    SqlxPgExecutor,
};
use ou_schema_ir::{find_pg_table, pg_tables, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const EDITOR: &str = "44444444-4444-4444-8444-444444444444";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("not an object: {other}")),
    }
}

fn id_of(row: &Map<String, Value>) -> Result<Uuid, Box<dyn std::error::Error>> {
    Ok(row["_id"].as_str().ok_or("no _id")?.parse()?)
}

struct Harness {
    service: PgService,
    audit: Arc<RecordingAuditEmitter>,
    editor: InteractionProps,
}

impl Harness {
    async fn create(&self, name: &str, row: Value) -> Result<Uuid, Box<dyn std::error::Error>> {
        let created = self
            .service
            .create(table(name)?, object(row)?, &self.editor, vec![])
            .await?;
        id_of(&created.record)
    }

    /// The row the audit log is told a delete of the record removed.
    async fn told_deleted(
        &self,
        name: &str,
        id: Uuid,
    ) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
        let before = self.audit.deletes().len();
        let deleted = self
            .service
            .delete_one_by_id(table(name)?, id, false, &self.editor)
            .await?;
        assert_eq!(deleted, 1);
        let mut told = self.audit.deletes().split_off(before);
        assert_eq!(told.len(), 1, "{told:?}");
        let (event, row) = told.pop().ok_or("nothing told")?;
        assert_eq!(event.operation, "delete");
        assert_eq!(event.table_name, name);
        assert_eq!(event.record_id, id.to_string());
        assert_eq!(event.tenant_id.as_deref(), Some(PROJECT));
        assert_eq!(event.user_id.as_deref(), Some(EDITOR));
        Ok(row)
    }

    /// The columns the audit log is told `data` changed in the row, before and after.
    async fn told_of(
        &self,
        name: &str,
        id: Uuid,
        data: Value,
    ) -> Result<Option<(Value, Value)>, Box<dyn std::error::Error>> {
        let events = self.audit.events().len();
        let before = self.audit.updates().len();
        self.service
            .update_one_by_id(table(name)?, id, object(data)?, None, &self.editor)
            .await?;
        assert_eq!(self.audit.events().len(), events);
        let mut told = self.audit.updates().split_off(before);
        assert!(told.len() <= 1, "{told:?}");
        Ok(told.pop().map(|update| {
            assert_eq!(update.event.record_id, id.to_string());
            assert_eq!(update.event.tenant_id.as_deref(), Some(PROJECT));
            assert_eq!(update.event.user_id.as_deref(), Some(EDITOR));
            (Value::Object(update.before), Value::Object(update.after))
        }))
    }
}

/// A service on a fresh database holding a project and one person of it, who makes every write.
async fn harness(pool: sqlx::PgPool) -> Result<Harness, Box<dyn std::error::Error>> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{EDITOR}', 1, 'editor@example.com', 'editor')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }
    let audit = Arc::new(RecordingAuditEmitter::default());
    let config = PgServiceConfig {
        audit_emitter: Some(audit.clone()),
        ..PgServiceConfig::default()
    };
    let mut editor = InteractionProps::root();
    editor.tenant_id = Some(PROJECT.to_string());
    editor.user_id = Some(EDITOR.to_string());
    Ok(Harness {
        service: PgService::new(Arc::new(SqlxPgExecutor::new(pool, None)), config),
        audit,
        editor,
    })
}

#[tokio::test]
async fn the_audit_log_is_told_each_changed_column_as_the_row_held_it_and_holds_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(pool).await?;

    let label = |name: &str| json!({ "projectId": PROJECT, "name": name, "color": "#0000ff" });
    let blue = h.create("Label", label("Blue")).await?;
    let red = h.create("Label", label("Red")).await?;
    let policy = json!({
        "projectId": PROJECT,
        "name": "Primary",
        "acknowledgementTimeoutInMinutes": 5,
        "customFields": { "Region": "EU" },
        "labels": [blue.to_string()],
    });
    let policy = h.create("OnCallDutyPolicy", policy).await?;
    assert_eq!(h.audit.events().len(), 3);

    // The whole form sent back: only what the person changed in it is told.
    let form = json!({
        "name": "Primary",
        "acknowledgementTimeoutInMinutes": 10,
        "customFields": { "Region": "US" },
        "labels": [red.to_string()],
    });
    let (before, after) = h
        .told_of("OnCallDutyPolicy", policy, form.clone())
        .await?
        .ok_or("nothing told")?;
    assert_eq!(
        before,
        json!({
            "acknowledgementTimeoutInMinutes": 5,
            "customFields": { "Region": "EU" },
            "labels": [{ "_id": blue.to_string(), "name": "Blue" }],
        })
    );
    assert_eq!(
        after,
        json!({
            "acknowledgementTimeoutInMinutes": 10,
            "customFields": { "Region": "US" },
            "labels": [{ "_id": red.to_string(), "name": "Red" }],
        })
    );
    // And sent once more, nothing is.
    assert_eq!(h.told_of("OnCallDutyPolicy", policy, form).await?, None);

    // Archiving it is told with who archived it, and when.
    let (before, after) = h
        .told_of("OnCallDutyPolicy", policy, json!({ "isArchived": true }))
        .await?
        .ok_or("nothing told")?;
    let stood = json!({ "isArchived": false, "archivedAt": null, "archivedByUserId": null });
    assert_eq!(before, stood);
    assert_eq!(after["isArchived"], json!(true));
    assert_eq!(after["archivedByUserId"], json!(EDITOR));
    assert!(after["archivedAt"].is_string(), "{after}");
    let (before, after_unarchiving) = h
        .told_of("OnCallDutyPolicy", policy, json!({ "isArchived": false }))
        .await?
        .ok_or("nothing told")?;
    assert_eq!((before, after_unarchiving), (after, stood));

    // A credential kept encrypted is compared as the text it is: written again, no change.
    let mail = json!({
        "projectId": PROJECT,
        "name": "Mail",
        "hostname": "smtp.example.com",
        "port": 587,
        "fromEmail": "alerts@example.com",
        "fromName": "Alerts",
        "password": "first",
    });
    let mail = h.create("ProjectSMTPConfig", mail).await?;
    let password = |password: &str| json!({ "password": password });
    let same = h
        .told_of("ProjectSMTPConfig", mail, password("first"))
        .await?;
    assert_eq!(same, None);
    let (_, after) = h
        .told_of("ProjectSMTPConfig", mail, password("second"))
        .await?
        .ok_or("nothing told")?;
    let told = after["password"].as_str().ok_or("no password told")?;
    assert_ne!(told, "second");
    let update = h.audit.updates().pop().ok_or("no update")?;
    assert_eq!(update.include_columns, ["password"]);
    Ok(())
}

/// The lists a record was made with are in no column of its row, so the audit log is told them
/// beside it: the same of a record made through the service, and of one written round it.
#[tokio::test]
async fn the_audit_log_is_told_the_lists_a_record_was_made_with() -> TestResult {
    const TEAM: &str = "55555555-5555-4555-8555-555555555555";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(pool.clone()).await?;
    sqlx::query(
        "INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ($1, 1, $2, 'Night', 'night')",
    )
    .bind(TEAM.parse::<Uuid>()?)
    .bind(PROJECT.parse::<Uuid>()?)
    .execute(&pool)
    .await?;
    let label = json!({ "projectId": PROJECT, "name": "Payments", "color": "#0000ff" });
    let label = h.create("Label", label).await?;
    let permission = json!({
        "projectId": PROJECT,
        "teamId": TEAM,
        "permission": "ReadProjectIncident",
        "labels": [{ "_id": label }],
    });
    let permission = h.create("TeamPermission", permission).await?;
    h.service
        .announce_insert("TeamPermission", &[permission])
        .await;

    let creates = h.audit.creates().into_iter();
    let told: Vec<(String, Value)> = creates
        .map(|(event, lists)| (event.table_name, Value::Object(lists)))
        .collect();
    let limited_to = json!({ "labels": [{ "_id": label, "name": "Payments" }] });
    assert_eq!(
        told,
        [
            ("Label".to_string(), json!({})),
            ("TeamPermission".to_string(), limited_to.clone()),
            ("TeamPermission".to_string(), limited_to),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_audit_log_is_told_all_a_deleted_record_held() -> TestResult {
    const STATE: &str = "55555555-5555-4555-8555-555555555555";
    const SEVERITY: &str = "66666666-6666-4666-8666-666666666666";
    const INCIDENT: &str = "77777777-7777-4777-8777-777777777777";
    const FILE: &str = "88888888-8888-4888-8888-888888888888";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(pool.clone()).await?;
    let statements = [
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{STATE}', 1, '{PROJECT}', 'Identified', 'identified', '#ff0000', 1)"),
        format!("INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Critical', 'critical', '#ff0000', 1)"),
        format!("INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\") VALUES ('{INCIDENT}', 1, '{PROJECT}', 'Checkout is down', 'checkout-is-down', '{STATE}', '{SEVERITY}')"),
        format!("INSERT INTO \"File\" (_id, version, name, slug, \"fileType\", file, \"isPublic\") VALUES ('{FILE}', 1, 'graph.png', 'graph', 'image/png', 'x', false)"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }

    // A label: what it was called, and its every other value.
    let label = json!({
        "projectId": PROJECT,
        "name": "Payments",
        "description": "Card payments",
        "color": "#0000ff",
    });
    let label = h.create("Label", label).await?;
    let row = h.told_deleted("Label", label).await?;
    assert_eq!(row["name"], json!("Payments"));
    assert_eq!(row["description"], json!("Card payments"));
    assert_eq!(row["color"], json!("#0000ff"));
    assert_eq!(row["isArchived"], json!(false));
    assert_eq!(row["archivedAt"], Value::Null);
    assert_eq!(row["archivedByUser"], Value::Null);
    assert_eq!(row["project"], json!({ "_id": PROJECT, "name": "Acme" }));
    assert_eq!(row["createdByUserId"], json!(EDITOR));
    // Whoever has no name is called by their address.
    let editor = json!({ "_id": EDITOR, "name": "editor@example.com" });
    assert_eq!(row["createdByUser"], editor);
    for column in table("Label")?.columns() {
        assert!(row.contains_key(column.name), "{}", column.name);
    }

    // A note of an incident: what it said, and the incident it was of.
    let note = json!({
        "projectId": PROJECT,
        "incidentId": INCIDENT,
        "note": "Rolled back the payments deploy",
    });
    let note = h.create("IncidentInternalNote", note).await?;
    sqlx::query(
        "INSERT INTO \"IncidentInternalNoteFile\" (\"incidentInternalNoteId\", \"fileId\") VALUES ($1, $2)",
    )
    .bind(note)
    .bind(FILE.parse::<Uuid>()?)
    .execute(&pool)
    .await?;
    let row = h.told_deleted("IncidentInternalNote", note).await?;
    assert_eq!(row["note"], json!("Rolled back the payments deploy"));
    assert_eq!(row["incidentId"], json!(INCIDENT));
    // An incident has no name of its own to give, and neither has a file a project's.
    assert_eq!(row["incident"], json!({ "_id": INCIDENT }));
    assert_eq!(row["attachments"], json!([{ "_id": FILE }]));
    assert_eq!(row["isOwnerNotified"], json!(false));
    assert!(row["createdAt"].is_string());

    // And nothing is left of either.
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM \"Label\") + (SELECT count(*) FROM \"IncidentInternalNote\")",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, 0);
    Ok(())
}

/// A delete reads its rows whole first, and every record they name, and deletes nothing when it
/// cannot: so every column and every list the server knows a table by is in the database.
#[tokio::test]
async fn every_table_is_read_whole() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = harness(pool.clone()).await?;
    let mut unread = Vec::new();
    for table in pg_tables() {
        let nobody = object(json!({ "_id": Uuid::new_v4().to_string() }))?;
        let props = InteractionProps::root();
        let read = h
            .service
            .find_by(table, nobody, None, None, 0, 1, &props, false)
            .await;
        match read {
            Ok(found) => assert!(found.rows.is_empty(), "{}", table.table_name),
            Err(error) => unread.push(format!("{}: {error:?}", table.table_name)),
        }
        for relation in table.relations() {
            let Some(join_table) = relation.join_table else {
                continue;
            };
            let (row, record) = join_table_columns(table, relation);
            let sql = format!("SELECT \"{row}\", \"{record}\" FROM \"{join_table}\" LIMIT 0");
            let read = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .execute(&pool)
                .await;
            if let Err(error) = read {
                let list = relation.property_name;
                unread.push(format!("{}.{list}: {error}", table.table_name));
            }
        }
    }
    assert_eq!(unread, Vec::<String>::new());
    Ok(())
}

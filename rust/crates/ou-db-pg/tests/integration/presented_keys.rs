//! The keys senders present, over a real PostgreSQL (`OU_TEST_PG_URL`): a monitor's, a workflow's,
//! a telemetry ingestion key, the link of a form and the name in an address. Whoever has the record
//! of a key gets what is sent with it, so no record is given a key that another one has, or that
//! another project had.

use futures::future::join_all;
use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, TakenBy, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_testkit::quote_pg_ident;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The columns whose keys senders present.
const KEYS: [(&str, &str); 8] = [
    ("Monitor", "incomingRequestSecretKey"),
    ("Monitor", "serverMonitorSecretKey"),
    ("Monitor", "incomingEmailSecretKey"),
    ("Monitor", "incomingEmailCustomLocalPart"),
    ("Workflow", "webhookSecretKey"),
    ("Workflow", "incomingEmailSecretKey"),
    ("TelemetryIngestionKey", "secretKey"),
    ("Form", "shareKey"),
];

/// Those that are kept as they are, with no hash beside them. No two records can have one.
const KEPT_AS_THEY_ARE: [&str; 2] = ["incomingEmailCustomLocalPart", "shareKey"];

const SECRET: &str = "the-secret-of-this-installation";

/// What a person calls the key, and what they do to give it up.
fn words(column: &str) -> (&'static str, &'static str) {
    match column {
        "incomingEmailCustomLocalPart" => ("name", "Change"),
        _ => ("key", "Reset"),
    }
}

/// What the service says of a key that is not to be had, and that is none of the caller's business.
fn taken(column: &str) -> String {
    let (key, _) = words(column);
    format!("This {key} cannot be used: another record has it, or another project had it before. Choose another {key}, then try again.")
}

/// What it says where `holder` has it, a record of the same project.
fn taken_by(table: &str, column: &str, holder: Uuid, archived: &str) -> String {
    let (key, give_up) = words(column);
    let kind = match table {
        "TelemetryIngestionKey" => "ingestion key".to_string(),
        _ => table.to_lowercase(),
    };
    let name = name_of(holder);
    format!("This {key} cannot be used: the {archived}{kind} \"{name}\" has it. {give_up} it there or delete that one first, or choose another {key}, then try again.")
}

/// What the tests call a record.
fn name_of(id: Uuid) -> String {
    format!("Record {}", id.simple())
}

/// The service of a server with `secret`, and with the one it replaced while that is set.
fn service(pool: &PgPool, secret: &str, previous: Option<&str>) -> PgService {
    let config = PgServiceConfig {
        encryption_secret: secret.to_string(),
        previous_encryption_secret: previous.map(ToString::to_string),
        ..PgServiceConfig::default()
    };
    PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config)
}

async fn project(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let table = find_table("Project").ok_or("no Project")?;
    let row = any_record(table, id, id, |column| !column.nullable);
    store_record(pool, "Project", &row).await?;
    Ok(id)
}

/// A record of `table` in `project` with what the database asks of it, and the records it names.
/// Its key, where it cannot do without one, is one nobody else has.
async fn record(pool: &PgPool, table: &str, project: Uuid) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let row = row_of(pool, table, project, id).await?;
    store_record(pool, table, &row).await?;
    Ok(id)
}

async fn row_of(pool: &PgPool, table: &str, project: Uuid, id: Uuid) -> TestResult<PgRow> {
    if table == "Monitor" {
        let status = find_table("MonitorStatus").ok_or("no MonitorStatus")?;
        let status = any_record(status, id, project, |column| !column.nullable);
        store_record(pool, "MonitorStatus", &status).await?;
    }
    let descriptor = find_table(table).ok_or_else(|| format!("no {table}"))?;
    let mut row = any_record(descriptor, id, project, |column| !column.nullable);
    row.insert("name".to_string(), json!(name_of(id)));
    if row.contains_key("isArchived") {
        row.insert("isArchived".to_string(), json!(false));
    }
    for required in ["secretKey", "shareKey"] {
        if row.contains_key(required) {
            row.insert(required.to_string(), json!(Uuid::new_v4()));
        }
    }
    Ok(row)
}

/// Gives the record `id` the key, as a person, Terraform or the Dashboard's reset button does.
async fn give(db: &PgService, at: (&str, &str), id: Uuid, key: &str) -> Result<(), DbError> {
    give_value(db, at, id, json!(key)).await
}

/// The same with the key as `value` has it.
async fn give_value(
    db: &PgService,
    (table, column): (&str, &str),
    id: Uuid,
    value: Value,
) -> Result<(), DbError> {
    let descriptor = find_table(table).ok_or_else(|| DbError::BadData(table.to_string()))?;
    let data = PgRow::from_iter([(column.to_string(), value)]);
    let written = db.update_one_by_id(descriptor, id, data, None, &InteractionProps::root());
    match written.await? {
        1 => Ok(()),
        rows => Err(DbError::BadData(format!("{rows} rows written"))),
    }
}

/// The record's key as its readers see it.
async fn key_of(db: &PgService, (table, column): (&str, &str), id: Uuid) -> TestResult<Value> {
    let descriptor = find_table(table).ok_or_else(|| format!("no {table}"))?;
    let select = PgRow::from_iter([(column.to_string(), Value::Bool(true))]);
    let row = db
        .find_one_by_id(descriptor, id, Some(&select), &InteractionProps::root())
        .await?
        .ok_or("the record is gone")?;
    Ok(row.get(column).cloned().unwrap_or_default())
}

/// Holds `written` to the refusal of a key that is not to be had, which names nobody.
fn assert_taken<T: std::fmt::Debug>(at: (&str, &str), why: &str, written: Result<T, DbError>) {
    assert_refused(at, why, written, &taken(at.1), None);
}

/// Holds `written` to the refusal of a key that `holder` has, a record of the same project.
fn assert_taken_by<T: std::fmt::Debug>(
    at: (&str, &str),
    holder: Uuid,
    why: &str,
    written: Result<T, DbError>,
) {
    let message = taken_by(at.0, at.1, holder, "");
    let holder = TakenBy {
        is_archived: false,
        id: Some(holder.to_string()),
    };
    assert_refused(at, why, written, &message, Some(&holder));
}

fn assert_refused<T: std::fmt::Debug>(
    (table, column): (&str, &str),
    why: &str,
    written: Result<T, DbError>,
    expected: &str,
    holder: Option<&TakenBy>,
) {
    let refusal = match &written {
        Err(DbError::ValueTaken {
            message,
            field,
            taken_by,
            ..
        }) => Some((message.as_str(), field.as_deref(), taken_by.as_deref())),
        _ => None,
    };
    let taken = Some((expected, Some(column), holder));
    assert_eq!(refusal, taken, "{table}.{column}: {why}: {written:?}");
}

#[tokio::test]
async fn a_key_that_another_record_has_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let (ours, theirs) = (project(&pool).await?, project(&pool).await?);
    for at in KEYS {
        let (table, column) = at;
        let holder = record(&pool, table, ours).await?;
        let other = record(&pool, table, ours).await?;
        let stranger = record(&pool, table, theirs).await?;
        let key = Uuid::new_v4().to_string();
        let (others, strangers) = (
            key_of(&db, at, other).await?,
            key_of(&db, at, stranger).await?,
        );
        give(&db, at, holder, &key).await?;

        assert_taken(at, "another project", give(&db, at, stranger, &key).await);
        assert_taken_by(at, holder, "ours", give(&db, at, other, &key).await);
        // As a sender may write it, except where every letter counts.
        if column != "webhookSecretKey" {
            let shouted = key.to_uppercase();
            assert_taken(at, "in capitals", give(&db, at, stranger, &shouted).await);
        }
        for project in [ours, theirs] {
            let mut row = row_of(&pool, table, project, Uuid::new_v4()).await?;
            row.insert(column.to_string(), json!(key));
            let descriptor = find_table(table).ok_or("no table")?;
            let created = db.create(descriptor, row, &InteractionProps::root(), Vec::new());
            match project == ours {
                true => assert_taken_by(at, holder, "a new record", created.await),
                false => assert_taken(at, "a new record of theirs", created.await),
            }
        }

        // Nothing was written, and its holder may be given it again.
        assert_eq!(key_of(&db, at, other).await?, others);
        assert_eq!(key_of(&db, at, stranger).await?, strangers);
        give(&db, at, holder, &key).await?;
        assert_eq!(key_of(&db, at, holder).await?, json!(key));
        // A key that nobody had is anybody's.
        give(&db, at, stranger, &Uuid::new_v4().to_string()).await?;
    }
    Ok(())
}

/// Somebody in `project` who has these `permissions` there and no others.
fn person(project: Uuid, permissions: Vec<UserPermission>) -> InteractionProps {
    let (id, project) = (Uuid::new_v4().to_string(), project.to_string());
    let mut props = InteractionProps::for_user(&id, Some(&project));
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// Who is refused a key that a record of their own project has is told which one it is, to reset it
/// there or to delete that one. Who is kept from that record, by a label it carries, hears what they
/// would hear of another project's.
#[tokio::test]
async fn a_refusal_names_a_record_that_the_caller_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let ours = project(&pool).await?;
    let label = Uuid::new_v4();
    let labels = find_table("Label").ok_or("no Label")?;
    let row = any_record(labels, label, ours, |column| !column.nullable);
    store_record(&pool, "Label", &row).await?;
    for at in KEYS {
        let (table, column) = at;
        let descriptor = find_table(table).ok_or("no table")?;
        let holder = record(&pool, table, ours).await?;
        let other = record(&pool, table, ours).await?;
        let key = Uuid::new_v4().to_string();
        give(&db, at, holder, &key).await?;
        let (read, edit) = match table {
            "Monitor" => ("ReadProjectMonitor", "EditProjectMonitor"),
            "Workflow" => ("ReadWorkflow", "EditWorkflow"),
            "Form" => ("ReadForm", "EditForm"),
            _ => ("ReadTelemetryIngestionKey", "EditTelemetryIngestionKey"),
        };
        let mut permissions = vec![UserPermission::allow(read), UserPermission::allow(edit)];
        let reader = person(ours, permissions.clone());
        let ask = |props: &InteractionProps, key: String| {
            let data = PgRow::from_iter([(column.to_string(), json!(key))]);
            let (db, props) = (&db, props.clone());
            async move {
                db.update_one_by_id(descriptor, other, data, None, &props)
                    .await
            }
        };
        assert_taken_by(at, holder, "a reader", ask(&reader, key.clone()).await);

        let mut people = vec![reader.clone()];
        // Only these carry labels, and are ever archived. Of the other kinds, whoever may change one
        // reads them all.
        if ["Monitor", "Workflow"].contains(&table) {
            let carries = format!(
                r#"INSERT INTO "{table}Label" ("{}Id", "labelId") VALUES ($1, $2)"#,
                table.to_lowercase()
            );
            sqlx::query(sqlx::AssertSqlSafe(carries))
                .bind(holder)
                .bind(label)
                .execute(&pool)
                .await?;
            permissions.push(UserPermission::block(read).with_labels([label.to_string()]));
            let kept_from_it = person(ours, permissions);
            let refused = ask(&kept_from_it, key.clone()).await;
            assert_taken(at, "kept from it", refused);

            // Nobody finds an archived record in the lists, so they are told that it is one.
            let archive = format!(r#"UPDATE "{table}" SET "isArchived" = true WHERE "_id" = $1"#);
            sqlx::query(sqlx::AssertSqlSafe(archive))
                .bind(holder)
                .execute(&pool)
                .await?;
            let archived = TakenBy {
                is_archived: true,
                id: Some(holder.to_string()),
            };
            let message = taken_by(table, column, holder, "archived ");
            let refused = ask(&reader, key.clone()).await;
            assert_refused(at, "archived", refused, &message, Some(&archived));
            let refused = ask(&kept_from_it, key.clone()).await;
            assert_taken(at, "archived, kept from it", refused);
            people.push(kept_from_it);
        }
        // Each of them may give a key that nobody has.
        for person in &people {
            let given = ask(person, Uuid::new_v4().to_string()).await?;
            assert_eq!(given, 1, "{at:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_key_given_up_stays_its_projects() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let root = InteractionProps::root();
    for at in KEYS {
        let (table, _) = at;
        let descriptor = find_table(table).ok_or("no table")?;
        let (ours, theirs) = (project(&pool).await?, project(&pool).await?);
        let holder = record(&pool, table, ours).await?;
        let stranger = record(&pool, table, theirs).await?;
        let (first, second) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());

        // Reset: the senders that nobody told go on with the old one.
        give(&db, at, holder, &first).await?;
        give(&db, at, holder, &second).await?;
        assert_taken(at, "reset", give(&db, at, stranger, &first).await);

        // Its project takes it back, on this record or on another.
        give(&db, at, holder, &first).await?;
        give(&db, at, holder, &second).await?;
        let other = record(&pool, table, ours).await?;
        give(&db, at, other, &first).await?;

        // With its record.
        let query = PgRow::from_iter([("_id".to_string(), json!(other))]);
        db.delete_by(descriptor, DeleteBy::new(query, root.clone()))
            .await?;
        assert_taken(at, "deleted", give(&db, at, stranger, &first).await);

        // With its project, which the database deletes the records of.
        sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
            .bind(ours)
            .execute(&pool)
            .await?;
        for key in [&first, &second] {
            assert_taken(at, "project deleted", give(&db, at, stranger, key).await);
        }
    }
    Ok(())
}

/// A form's link that was given up is no other project's however it is written: the database reads
/// an ID in capitals, without its hyphens, in braces and with hyphens in other places.
#[tokio::test]
async fn a_link_given_up_is_the_same_in_every_spelling() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let at = ("Form", "shareKey");
    let holder = record(&pool, at.0, project(&pool).await?).await?;
    let stranger = record(&pool, at.0, project(&pool).await?).await?;
    let link = Uuid::new_v4();
    give(&db, at, holder, &link.to_string()).await?;
    give(&db, at, holder, &Uuid::new_v4().to_string()).await?;

    let digits = link.simple().to_string();
    for spelling in [
        digits.clone(),
        digits.to_uppercase(),
        format!(" {link} "),
        link.braced().to_string(),
        link.urn().to_string(),
    ] {
        assert_taken(at, &spelling, give(&db, at, stranger, &spelling).await);
    }
    // One that the database alone reads is no ID to OneUptime.
    let fours: Vec<&str> = (0..8).map(|four| &digits[four * 4..][..4]).collect();
    let spelling = fours.join("-");
    let read: Uuid = sqlx::query_scalar("SELECT $1::text::uuid")
        .bind(&spelling)
        .fetch_one(&pool)
        .await?;
    assert_eq!(read, link);
    let refusal = give(&db, at, stranger, &spelling).await.err();
    let refusal = refusal.map(|refusal| refusal.to_string());
    let no_id = format!(r#"Invalid ID for "shareKey" in the data: "{spelling}""#);
    assert!(
        refusal
            .as_ref()
            .is_some_and(|refusal| refusal.starts_with(&no_id)),
        "{refusal:?}"
    );
    Ok(())
}

/// A key may be sent typed, as the Dashboard sends an ID. Its value is what is stored, and so what
/// is asked about, whatever else the object holds.
#[tokio::test]
async fn a_typed_key_is_the_one_that_is_stored() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let (ours, theirs) = (project(&pool).await?, project(&pool).await?);
    for at in KEYS {
        let holder = record(&pool, at.0, ours).await?;
        let stranger = record(&pool, at.0, theirs).await?;
        let (given_up, held) = (Uuid::new_v4(), Uuid::new_v4());
        for key in [given_up, held] {
            let typed = json!({ "_type": "ObjectID", "value": key });
            give_value(&db, at, holder, typed).await?;
            assert_eq!(key_of(&db, at, holder).await?, json!(key), "{at:?}");
        }

        let theirs_before = key_of(&db, at, stranger).await?;
        for key in [given_up, held] {
            let mut typed = json!({ "_type": "ObjectID", "value": key });
            assert_taken(
                at,
                "typed",
                give_value(&db, at, stranger, typed.clone()).await,
            );
            for beside in ["_id", "id", "name"] {
                typed[beside] = json!(Uuid::new_v4());
                let written = give_value(&db, at, stranger, typed.clone()).await;
                assert!(written.is_err(), "{at:?}: {typed}");
            }
        }
        assert_eq!(key_of(&db, at, stranger).await?, theirs_before, "{at:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_change_of_the_encryption_secret_gives_no_key_away() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let before = service(&pool, "the-secret-before", None);
    let during = service(&pool, SECRET, Some("the-secret-before"));
    let after = service(&pool, SECRET, None);
    let (ours, theirs) = (project(&pool).await?, project(&pool).await?);
    for at in KEYS {
        let (table, _) = at;
        let holder = record(&pool, table, ours).await?;
        let stranger = record(&pool, table, theirs).await?;
        let (given_up, held) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        give(&before, at, holder, &given_up).await?;
        give(&before, at, holder, &held).await?;

        // The record is still as the secret before made it.
        for key in [&given_up, &held] {
            assert_taken(at, "during", give(&during, at, stranger, key).await);
        }
        give(&during, at, holder, &held).await?;
        // And now as the new one does, which is the only one left.
        for key in [&given_up, &held] {
            assert_taken(at, "after", give(&after, at, stranger, key).await);
        }
        give(&after, at, holder, &given_up).await?;
    }
    Ok(())
}

#[tokio::test]
async fn of_two_writers_at_once_one_gets_the_key() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let (ours, theirs) = (project(&pool).await?, project(&pool).await?);
    for at in KEYS {
        let (table, _) = at;
        // Two of one project, and one of another.
        let records = [
            record(&pool, table, ours).await?,
            record(&pool, table, ours).await?,
            record(&pool, table, theirs).await?,
        ];
        for round in 0..5 {
            let key = Uuid::new_v4().to_string();
            let written = join_all(records.map(|id| give(&db, at, id, &key))).await;
            let mut winners = Vec::new();
            for id in records {
                if key_of(&db, at, id).await? == json!(key) {
                    winners.push(id);
                }
            }
            let [winner] = winners[..] else {
                return Err(format!("{at:?} in round {round}: {winners:?}").into());
            };
            let why = format!("another was first in round {round}");
            for (id, written) in records.into_iter().zip(written) {
                // The last of the records is the other project's.
                let is_of_one_project = (id == records[2]) == (winner == records[2]);
                match written {
                    Ok(()) => assert_eq!(id, winner, "{at:?}: {why}"),
                    refused if is_of_one_project => assert_taken_by(at, winner, &why, refused),
                    refused => assert_taken(at, &why, refused),
                }
            }
        }
    }
    Ok(())
}

/// A record as an older release may have left it, with a key that it checked with nobody: kept
/// encrypted beside its lookup hash, or as it was written, as they were before.
async fn old_record(
    pool: &PgPool,
    (table, column): (&str, &str),
    project: Uuid,
    key: &str,
    is_encrypted: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let mut row = row_of(pool, table, project, id).await?;
    row.insert(column.to_string(), json!(key));
    if is_encrypted {
        row.insert(column.to_string(), json!(ou_crypto::encrypt(key, SECRET)));
        let hash = ou_crypto::legacy_hash_bare(key, SECRET);
        row.insert(format!("{column}Hash"), json!(hash));
    }
    store_record(pool, table, &row).await?;
    Ok(id)
}

/// What an older release allowed stays as it is: nobody's key is changed, and each record may be
/// saved with the key it has. But it is the key of the project of the one made last, which gets what
/// is sent with it, as it did until now.
#[tokio::test]
async fn records_that_share_a_key_already_keep_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let (ours, theirs) = (project(&pool).await?, project(&pool).await?);
    for at in KEYS {
        let (table, _) = at;
        // The database itself lets no two records have these.
        if at == ("Workflow", "incomingEmailSecretKey") || KEPT_AS_THEY_ARE.contains(&at.1) {
            continue;
        }
        let key = Uuid::new_v4().to_string();
        let their_older = old_record(&pool, at, theirs, &key, true).await?;
        let our_older = old_record(&pool, at, ours, &key, true).await?;
        let newest = old_record(&pool, at, ours, &key, true).await?;
        for id in [their_older, our_older, newest] {
            give(&db, at, id, &key).await?;
            assert_eq!(key_of(&db, at, id).await?, json!(key), "{at:?}");
        }
        let (our_other, their_other) = (
            record(&pool, table, ours).await?,
            record(&pool, table, theirs).await?,
        );
        for other in [our_other, their_other] {
            assert_taken(at, "another", give(&db, at, other, &key).await);
        }

        // The newest gives it up. It is its project's other one's now, and then anybody's of that
        // project, whatever the record of the other project holds.
        give(&db, at, newest, &Uuid::new_v4().to_string()).await?;
        assert_taken(at, "theirs", give(&db, at, their_other, &key).await);
        assert_taken_by(at, our_older, "ours", give(&db, at, newest, &key).await);
        give(&db, at, our_older, &Uuid::new_v4().to_string()).await?;
        give(&db, at, our_other, &key).await?;
        assert_taken_by(at, our_other, "twice", give(&db, at, newest, &key).await);
        assert_eq!(key_of(&db, at, their_older).await?, json!(key), "{at:?}");
        // That one is no reason to have it either, once it is given up.
        give(&db, at, their_older, &Uuid::new_v4().to_string()).await?;
        assert_taken(at, "theirs", give(&db, at, their_older, &key).await);
    }
    Ok(())
}

/// The keys that an older release left, which no job has come to yet: as they were written, before
/// keys were encrypted, and in records that are marked as deleted.
#[tokio::test]
async fn a_key_that_an_older_release_left_is_its_records() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let (ours, theirs) = (project(&pool).await?, project(&pool).await?);
    for at in KEYS {
        let key = Uuid::new_v4().to_string();
        let holder = old_record(&pool, at, ours, &key, false).await?;
        let stranger = record(&pool, at.0, theirs).await?;
        assert_taken(at, "held", give(&db, at, stranger, &key).await);
        give(&db, at, holder, &Uuid::new_v4().to_string()).await?;
        assert_taken(at, "given up", give(&db, at, stranger, &key).await);
        give(&db, at, holder, &key).await?;

        // And those of a record that an older release marked as deleted.
        let key = Uuid::new_v4().to_string();
        let is_encrypted = !KEPT_AS_THEY_ARE.contains(&at.1);
        let deleted = old_record(&pool, at, ours, &key, is_encrypted).await?;
        let sql = format!(
            r#"UPDATE {} SET "deletedAt" = now() WHERE "_id" = $1"#,
            quote_pg_ident(at.0)
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(deleted)
            .execute(&pool)
            .await?;
        assert_taken(at, "deleted", give(&db, at, stranger, &key).await);
    }
    Ok(())
}

#[tokio::test]
async fn several_records_are_not_given_one_key() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool, SECRET, None);
    let ours = project(&pool).await?;
    let mut counted = HashMap::new();
    for (table, column) in KEYS {
        for _ in 0..2 {
            record(&pool, table, ours).await?;
        }
        let descriptor = find_table(table).ok_or("no table")?;
        let query = PgRow::from_iter([("projectId".to_string(), json!(ours))]);
        let data = PgRow::from_iter([(column.to_string(), json!(Uuid::new_v4()))]);
        let update = UpdateBy::new(query.clone(), data, InteractionProps::root());
        let refused = db.update_by(descriptor, update).await;
        let message = refused.as_ref().err().map(ToString::to_string);
        let (key, _) = words(column);
        let one_at_a_time =
            format!("One {key} cannot be given to several records. Change one at a time.");
        assert_eq!(message, Some(one_at_a_time), "{table}.{column}");
        let distinct = format!(
            "SELECT count(DISTINCT {column}::text), count({column}) FROM {table}",
            column = quote_pg_ident(column),
            table = quote_pg_ident(table),
        );
        let (distinct, held): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(distinct))
            .fetch_one(&pool)
            .await?;
        assert_eq!(distinct, held, "{table}.{column}");
        counted.insert((table, column), held);

        // Taking the keys of several away is no matter of whose they are.
        if !["secretKey", "shareKey"].contains(&column) {
            let data = PgRow::from_iter([(column.to_string(), Value::Null)]);
            let update = UpdateBy::new(query, data, InteractionProps::root());
            assert!(db.update_by(descriptor, update).await? >= 2);
        }
    }
    assert_eq!(counted[&("Form", "shareKey")], 2);
    Ok(())
}

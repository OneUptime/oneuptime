//! What a person does with one field of a store's record (Node's
//! `Server/Utils/DataSecurity/RecordOfProcessingWriter.ts`, #10375, at `9d77202ce4e`): confirm
//! OneUptime AI's draft, write their own words, or take or leave a change proposed for a
//! confirmed value - one press each.
//!
//! The store's record column is written with the person's own props, so whoever may not change
//! the store is refused there, the change is in the store's audit log and its timeline as theirs,
//! and nothing of OneUptime AI's reaches the record without that press. The drafts beside it
//! (`DataStore.recordDrafts`) are OneUptime's bookkeeping, written once the column is - a refusal
//! leaves both as they were.

use super::record_of_processing::{
    apply_record_field_action, read_record_field_value, read_store_record_drafts, RecordField,
    RecordFieldAction, RecordFieldActionResult, RecordFieldPress,
};
use super::record_reader::{RecordReader, RecordRow, STORE_NOT_FOUND};
use super::store_change_access::STORE_RECORD_CHANGE_REFUSED_MESSAGE;
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// One press on a field of a store's record.
#[derive(Debug, Clone, Copy)]
pub struct FieldPress<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The store.
    pub data_store_id: Uuid,
    /// Who pressed.
    pub props: &'a InteractionProps,
    /// The field.
    pub field: RecordField,
    /// What they pressed.
    pub action: RecordFieldAction,
    /// A person's own words, for Write.
    pub written: Option<&'a Value>,
    /// The draft the person was shown, by when it was drafted.
    pub shown_drafted_at: Option<&'a str>,
    /// Now.
    pub now: DateTime<Utc>,
}

/// `applyFieldAction`: the press, made - the column as the person, the drafts as OneUptime - and
/// the store's row as it reads now (`DataSecurityRecordFieldResult`).
pub async fn apply_field_action(
    reader: &RecordReader<'_>,
    press: &FieldPress<'_>,
) -> Result<RecordRow, DbError> {
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))?;
    // The caller's own read first: a store they may not read is not found.
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(press.data_store_id.to_string()));
    query.insert("projectId".to_string(), json!(press.project_id.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    let visible = reader
        .service
        .find_by(table, query, Some(&select), None, 0, 1, press.props, false)
        .await?;
    if visible.rows.is_empty() {
        return Err(DbError::NotFound(STORE_NOT_FOUND.to_string()));
    }
    let store = sqlx::query(
        r#"SELECT to_jsonb("purpose") AS "purpose", to_jsonb("retention") AS "retention",
                  to_jsonb("legalBasis") AS "legalBasis", "dataSubjects", "recordDrafts"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(press.data_store_id)
    .bind(press.project_id)
    .fetch_optional(reader.pool)
    .await
    .map_err(db)?
    .ok_or_else(|| DbError::NotFound(STORE_NOT_FOUND.to_string()))?;
    let column = |name: &str| -> Result<Option<Value>, DbError> {
        Ok(store
            .try_get::<Option<Value>, _>(name)
            .map_err(db)?
            .filter(|value| !value.is_null()))
    };
    let drafts = read_store_record_drafts(column("recordDrafts")?.as_ref());
    let value = read_record_field_value(press.field, column(press.field.column())?.as_ref());
    let user_id = press.props.user_id.clone();
    let result = apply_record_field_action(&RecordFieldPress {
        field: press.field,
        action: press.action,
        value: &value,
        drafts: &drafts,
        facts: &drafts.facts,
        shown_drafted_at: press.shown_drafted_at,
        written: press.written,
        user_id: user_id.as_deref(),
        now: press.now,
    });
    let (new_value, new_drafts) = match result {
        RecordFieldActionResult::Done { value, drafts } => (value, drafts),
        RecordFieldActionResult::Refused(refusal) => {
            return Err(DbError::BadData(refusal.to_string()))
        }
    };
    // The record itself, as the person: their permission, their audit log entry.
    if let Some(new_value) = new_value {
        let mut data = PgRow::new();
        data.insert(
            press.field.column().to_string(),
            new_value.map_or(Value::Null, |value| value.to_value()),
        );
        let written = reader
            .service
            .update_one_by_id(table, press.data_store_id, data, None, press.props)
            .await?;
        // An update the person's grants do not reach writes nothing: then neither is OneUptime's
        // bookkeeping written, as Node's refusal of the update leaves it.
        if written == 0 {
            return Err(DbError::NotAuthorized(
                STORE_RECORD_CHANGE_REFUSED_MESSAGE.to_string(),
            ));
        }
    }
    let mut drafts_data = PgRow::new();
    drafts_data.insert("recordDrafts".to_string(), new_drafts.to_value());
    reader
        .service
        .update_columns_by_id_without_hooks(table, press.data_store_id, drafts_data)
        .await?;
    reader
        .read_row(
            press.project_id,
            press.props,
            press.data_store_id,
            press.now,
        )
        .await
}

//! Importing values into a watchlist (`SecurityWatchlistItemService.importValues`): a file or a
//! paste of values put on a list the team keeps - added to what it holds, or replacing it - and a
//! read of a list's address, which leaves the list as the file is.
//!
//! The list is read as whoever imports: a list they cannot read is not found. The values a
//! replace removes are deleted as them, through the delete every value goes through. New values
//! are written in batches rather than one create each - an import is thousands of values, each
//! already checked here - and each is in the audit log as a create is, a batch as soon as it is
//! written. Lines that are not values of the list are left out and named in the answer; a list
//! the import would take past its limits is refused whole, and so is a replace with nothing in it
//! (to empty a list, delete its values).

use super::import_file::{
    parse_import, ImportProblem, ImportResult, ImportValue, IMPORT_MAX_CHARACTERS,
};
use crate::security_data_hooks::common::{date_of, date_text, id_of, select, table, text_of};
use crate::security_data_hooks::security_watchlist_item::{
    count_values, messages, normalize_note, recount_watchlist, size_problem, value_key,
};
use chrono::{DateTime, Utc};
use ou_db_pg::{DatabaseRequestType, DbError, DeleteBy, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Rows written per `INSERT` of an import (`IMPORT_INSERT_BATCH_SIZE`).
const IMPORT_INSERT_BATCH_SIZE: usize = 500;
/// The lines an import's answer names, at most (`SECURITY_WATCHLIST_IMPORT_PROBLEMS_SHOWN`).
pub const IMPORT_PROBLEMS_SHOWN: usize = 20;
/// The most rows one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// A list that follows a threat intel feed (`SecurityWatchlistSource.ThreatIntelFeed`).
const SOURCE_FEED: &str = "Threat Intel Feed";
/// A list read from an address (`SecurityWatchlistSource.Url`).
pub const SOURCE_URL: &str = "URL";

/// An import past its size.
pub const IMPORT_TOO_LARGE: &str =
    "An import is at most 4 MB. Split the file, or import it in parts.";
/// A list the importer cannot read, or that is not there.
pub const WATCHLIST_NOT_FOUND: &str = "Watchlist not found.";
/// A replace with nothing to replace the list with.
pub const NOTHING_TO_REPLACE_WITH: &str =
    "The import has no values to replace the list with. To empty a list, delete its values.";

/// How an import treats what the list holds (`SecurityWatchlistImportMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// Add the values the list does not hold yet.
    Add,
    /// Make the list exactly the imported values.
    Replace,
}

impl ImportMode {
    /// `isSecurityWatchlistImportMode`, else adding.
    pub fn of(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("replace") => Self::Replace,
            _ => Self::Add,
        }
    }
}

/// What an import did, for the person who made it (`SecurityWatchlistImportSummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportSummary {
    /// Values added.
    pub added: usize,
    /// Values removed.
    pub removed: usize,
    /// Values the list already held.
    pub unchanged: usize,
    /// Lines that repeated a value of an earlier line.
    pub duplicates: usize,
    /// Lines left out, and why: the first [`IMPORT_PROBLEMS_SHOWN`].
    pub problems: Vec<ImportProblem>,
    /// How many lines were left out.
    pub problem_count: usize,
    /// What the list holds now.
    pub value_count: u64,
}

impl ImportSummary {
    /// The answer the import route gives (`added`, `removed`, ..., `problems`).
    pub fn to_json(&self) -> Value {
        json!({
            "added": self.added,
            "removed": self.removed,
            "unchanged": self.unchanged,
            "duplicates": self.duplicates,
            "problemCount": self.problem_count,
            "valueCount": self.value_count,
            "problems": self
                .problems
                .iter()
                .map(|problem| json!({
                    "line": problem.line,
                    "value": problem.value,
                    "message": problem.message,
                }))
                .collect::<Vec<Value>>(),
        })
    }
}

/// One import.
#[derive(Debug)]
pub struct ImportRequest<'a> {
    /// The list.
    pub watchlist_id: Uuid,
    /// What is imported.
    pub text: &'a str,
    /// Added to the list, or replacing what it holds.
    pub mode: ImportMode,
    /// Who imports: the list is read, and the values a replace removes deleted, as them.
    pub props: &'a InteractionProps,
    /// A read of the list's address: it may write a list read from an address, and the list it
    /// leaves is the file - a value already on the list takes the file's note and moment to leave
    /// too. A person's import leaves a value already on the list as it is.
    pub from_url: bool,
    /// When the import is read.
    pub now: DateTime<Utc>,
    /// The text as already read, when the caller has read it.
    pub parsed: Option<ImportResult>,
}

/// A list, as an import reads it.
struct Watchlist {
    id: Uuid,
    project_id: Uuid,
    entity_type: Option<String>,
    source: Option<String>,
}

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// `assertKeptByHand`: a list that follows a feed takes no value of anyone's, and a list read from
/// an address takes only its reads'.
fn assert_kept_by_hand(watchlist: &Watchlist, from_url: bool) -> Result<(), DbError> {
    match watchlist.source.as_deref() {
        Some(SOURCE_FEED) => Err(bad_data(messages::KEPT_BY_FEED)),
        Some(SOURCE_URL) if !from_url => Err(bad_data(messages::KEPT_BY_URL)),
        _ => Ok(()),
    }
}

/// `readSecurityWatchlistDate` of a stored moment, to the millisecond.
fn stored_millis(row: &PgRow, column: &str) -> Option<i64> {
    row.get(column)
        .filter(|value| !value.is_null())
        .and_then(date_of)
        .map(|at| at.timestamp_millis())
}

/// `readListValues`: the values a list holds, with their ids, oldest first, read as OneUptime.
async fn read_list_values(service: &PgService, list_id: Uuid) -> Result<Vec<PgRow>, DbError> {
    let by_id = Map::from_iter([("_id".to_string(), json!("ASC"))]);
    let mut values: Vec<PgRow> = Vec::new();
    loop {
        let page = service
            .find_by(
                table("SecurityWatchlistItem")?,
                Map::from_iter([(
                    "securityWatchlistId".to_string(),
                    json!(list_id.to_string()),
                )]),
                Some(&select(&["_id", "value", "note", "expiresAt"])),
                Some(&by_id),
                values.len() as u64,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        let read = page.len();
        values.extend(page);
        if read < LIMIT_MAX as usize {
            return Ok(values);
        }
    }
}

/// `findValuesTheFileChanges`: the values a list keeps whose note or moment to leave the file
/// says otherwise, with what the file says.
fn values_the_file_changes<'a>(
    kept: &[&'a PgRow],
    imported: &'a [ImportValue],
) -> Vec<(&'a PgRow, &'a ImportValue)> {
    let mut imported_by_key: HashMap<String, &ImportValue> = HashMap::new();
    for value in imported {
        imported_by_key.insert(value_key(&value.value), value);
    }
    kept.iter()
        .filter_map(|&item| {
            let value =
                imported_by_key.get(&value_key(text_of(item, "value").unwrap_or_default()))?;
            id_of(item, "_id")?;
            let is_note_changed = normalize_note(item.get("note")) != value.note;
            let is_expiry_changed = stored_millis(item, "expiresAt")
                != value.expires_at.map(|at| at.timestamp_millis());
            (is_note_changed || is_expiry_changed).then_some((item, *value))
        })
        .collect()
}

/// `importValues`: see the module.
///
/// # Errors
///
/// A refusal in the words the import page shows (`DbError::BadData`), or what the database said.
pub async fn import_values(
    service: &PgService,
    pool: &PgPool,
    request: ImportRequest<'_>,
) -> Result<ImportSummary, DbError> {
    if request.text.encode_utf16().count() > IMPORT_MAX_CHARACTERS {
        return Err(bad_data(IMPORT_TOO_LARGE));
    }
    let lists = table("SecurityWatchlist")?;
    let items = table("SecurityWatchlistItem")?;
    let row = service
        .find_one_by_id(
            lists,
            request.watchlist_id,
            Some(&select(&[
                "_id",
                "projectId",
                "name",
                "entityType",
                "source",
            ])),
            request.props,
        )
        .await?;
    let watchlist = row
        .as_ref()
        .and_then(|row| {
            Some(Watchlist {
                id: Uuid::parse_str(&id_of(row, "_id")?).ok()?,
                project_id: Uuid::parse_str(&id_of(row, "projectId")?).ok()?,
                entity_type: text_of(row, "entityType").map(str::to_string),
                source: text_of(row, "source").map(str::to_string),
            })
        })
        .ok_or_else(|| bad_data(WATCHLIST_NOT_FOUND))?;
    assert_kept_by_hand(&watchlist, request.from_url)?;
    let parsed = match request.parsed {
        Some(parsed) => parsed,
        None => parse_import(request.text, watchlist.entity_type.as_deref(), request.now),
    };
    if request.mode == ImportMode::Replace && parsed.values.is_empty() {
        return Err(bad_data(NOTHING_TO_REPLACE_WITH));
    }

    let existing = read_list_values(service, watchlist.id).await?;
    let existing_keys: HashSet<String> = existing
        .iter()
        .map(|item| value_key(text_of(item, "value").unwrap_or_default()))
        .collect();
    let imported_keys: HashSet<String> = parsed
        .values
        .iter()
        .map(|value| value_key(&value.value))
        .collect();
    let to_add: Vec<&ImportValue> = parsed
        .values
        .iter()
        .filter(|value| !existing_keys.contains(&value_key(&value.value)))
        .collect();
    let (to_remove, kept): (Vec<&PgRow>, Vec<&PgRow>) = existing.iter().partition(|item| {
        request.mode == ImportMode::Replace
            && !imported_keys.contains(&value_key(text_of(item, "value").unwrap_or_default()))
    });
    // A read of an address leaves the list as the file is: notes and moments to leave included.
    let to_change = if request.from_url {
        values_the_file_changes(&kept, &parsed.values)
    } else {
        Vec::new()
    };

    // The list as the import leaves it, within its limits.
    let counts = count_values(
        kept.iter()
            .map(|item| text_of(item, "value").unwrap_or_default())
            .chain(to_add.iter().map(|value| value.value.as_str())),
        watchlist.entity_type.as_deref(),
    );
    if let Some(problem) = size_problem(counts) {
        return Err(bad_data(problem));
    }

    if !to_remove.is_empty() {
        let ids: Vec<Value> = to_remove
            .iter()
            .filter_map(|item| id_of(item, "_id"))
            .map(Value::String)
            .collect();
        let mut delete = DeleteBy::new(
            Map::from_iter([
                (
                    "projectId".to_string(),
                    json!(watchlist.project_id.to_string()),
                ),
                (
                    "securityWatchlistId".to_string(),
                    json!(watchlist.id.to_string()),
                ),
                (
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": ids }),
                ),
            ]),
            request.props.clone(),
        );
        delete.limit = LIMIT_MAX;
        service.delete_by(items, delete).await?;
    }

    let written = write_values(
        service,
        pool,
        &watchlist,
        &to_change,
        &to_add,
        request.props,
    )
    .await;
    // Whatever was written, the count says so.
    if let Err(error) = recount_watchlist(service, watchlist.id).await {
        tracing::error!(
            error = %error,
            "SecurityWatchlistItemService: could not count the values of watchlist {}:",
            watchlist.id
        );
    }
    written?;

    let value_count = service
        .count_by(
            items,
            Map::from_iter([(
                "securityWatchlistId".to_string(),
                json!(watchlist.id.to_string()),
            )]),
            None,
            &InteractionProps::root(),
            false,
        )
        .await?
        .count;
    Ok(ImportSummary {
        added: to_add.len(),
        removed: to_remove.len(),
        unchanged: parsed.values.len() - to_add.len(),
        duplicates: parsed.duplicates,
        problem_count: parsed.problems.len(),
        problems: parsed
            .problems
            .into_iter()
            .take(IMPORT_PROBLEMS_SHOWN)
            .collect(),
        value_count,
    })
}

/// The values a read of an address changes, then the import's new values.
async fn write_values(
    service: &PgService,
    pool: &PgPool,
    watchlist: &Watchlist,
    to_change: &[(&PgRow, &ImportValue)],
    to_add: &[&ImportValue],
    props: &InteractionProps,
) -> Result<(), DbError> {
    let items = table("SecurityWatchlistItem")?;
    for (item, value) in to_change {
        let Some(id) = id_of(item, "_id").and_then(|id| Uuid::parse_str(&id).ok()) else {
            continue;
        };
        let note = if value.note.is_empty() {
            Value::Null
        } else {
            json!(value.note)
        };
        let expires_at = value
            .expires_at
            .map_or(Value::Null, |at| json!(date_text(at)));
        service
            .update_one_by_id(
                items,
                id,
                Map::from_iter([
                    ("note".to_string(), note),
                    ("expiresAt".to_string(), expires_at),
                ]),
                None,
                props,
            )
            .await?;
    }
    insert_imported_values(service, pool, watchlist, to_add, props).await
}

/// `insertImportedValues`: an import's new values, written in batches, each committed on its own
/// and in the audit log as creates are as soon as it is written - before the next one. A batch
/// that fails fails the import, and the values the batches before it wrote stay on the list.
async fn insert_imported_values(
    service: &PgService,
    pool: &PgPool,
    watchlist: &Watchlist,
    values: &[&ImportValue],
    props: &InteractionProps,
) -> Result<(), DbError> {
    let items = table("SecurityWatchlistItem")?;
    let created_by = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let project = watchlist.project_id.to_string();
    for batch in values.chunks(IMPORT_INSERT_BATCH_SIZE) {
        let ids: Vec<Uuid> = batch.iter().map(|_| Uuid::new_v4()).collect();
        let mut insert: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value", "note", "expiresAt", "createdByUserId", "createdAt", "updatedAt") "#,
        );
        insert.push_values(batch.iter().zip(&ids), |mut row, (value, id)| {
            row.push_bind(*id)
                .push_bind(1_i32)
                .push_bind(watchlist.project_id)
                .push_bind(watchlist.id)
                .push_bind(value.value.clone())
                .push_bind((!value.note.is_empty()).then(|| value.note.clone()))
                .push_bind(value.expires_at)
                .push_bind(created_by)
                .push("NOW()")
                .push("NOW()");
        });
        insert
            .build()
            .execute(pool)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        // Each value in the audit log, as a value added by hand would be.
        for id in &ids {
            service
                .record_in_audit_log(
                    items,
                    DatabaseRequestType::Create,
                    &id.to_string(),
                    Some(&project),
                    props,
                )
                .await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_is_replace_only_when_it_says_so() {
        assert_eq!(ImportMode::of(Some(&json!("replace"))), ImportMode::Replace);
        assert_eq!(ImportMode::of(Some(&json!("add"))), ImportMode::Add);
        assert_eq!(ImportMode::of(Some(&json!("Replace"))), ImportMode::Add);
        assert_eq!(ImportMode::of(None), ImportMode::Add);
    }

    #[test]
    fn a_summary_answers_in_the_routes_words() {
        let summary = ImportSummary {
            added: 2,
            removed: 1,
            unchanged: 3,
            duplicates: 1,
            problems: vec![ImportProblem {
                line: 4,
                value: "x".to_string(),
                message: messages::NOT_AN_ADDRESS,
            }],
            problem_count: 1,
            value_count: 5,
        };
        assert_eq!(
            summary.to_json(),
            json!({
                "added": 2, "removed": 1, "unchanged": 3, "duplicates": 1,
                "problemCount": 1, "valueCount": 5,
                "problems": [{ "line": 4, "value": "x", "message": messages::NOT_AN_ADDRESS }],
            })
        );
    }
}

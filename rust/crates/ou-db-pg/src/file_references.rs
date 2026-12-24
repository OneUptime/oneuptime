//! Which files a record may point at (Node's `FileOwnership`).
//!
//! A File is addressed by its id, and many records point at one: a status page's logo, the
//! attachments of a note, a person's profile picture. Each is then served, so a record may
//! point only at a file of its own owner: a project's record at a file uploaded in that
//! project, a person at one they uploaded. A record outside any project - a global probe's
//! icon, which only server admins write - has no project to hold its files to.
//!
//! Every write that points such a column at a file the record does not hold already is
//! checked, OneUptime's own included. A file of another owner, one with none and one that is
//! not there get the same answer, so a write tells nobody whether another project's file is
//! there.

use std::collections::{BTreeMap, BTreeSet};

use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::metadata::find_table;
use crate::project_references::{resolve_reference_id, resolve_reference_ids};
use crate::props::DbError;
use crate::relation_id;
use crate::service::{ListChanges, PgRow};

mod readable_files;

pub(crate) use readable_files::keep_readable_files;

/// A column of a table that points at files (`FileReferenceColumn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileColumn {
    /// The relation - `logoFile`, `attachments` - which forms write.
    relation: &'static str,
    /// The ID column of a single file (`logoFileId`); none for a list of files.
    id_column: Option<&'static str>,
    /// A list of files rather than one.
    is_list: bool,
    /// The column in words, for the refusal: "logo", "attachments".
    name: String,
}

impl FileColumn {
    /// The refusal, the same whether the file is missing or not the record's.
    fn not_found(&self) -> DbError {
        let name = &self.name;
        DbError::BadData(if self.is_list {
            format!("One of the {name} could not be found. Upload it again.")
        } else {
            format!("The {name}'s file could not be found. Upload the {name} again.")
        })
    }

    /// The files `data` points the column at; none when it leaves it alone or clears it. One
    /// written both ways yields both, so each is checked.
    fn written(&self, data: &PgRow, changes: Option<&ListChanges>) -> BTreeSet<String> {
        let relation = data.get(self.relation);
        let mut ids = if self.is_list {
            let mut ids = relation.map(resolve_reference_ids).unwrap_or_default();
            let added = changes
                .and_then(|changes| changes.get(self.relation))
                .map(|change| change.add.iter().map(ToString::to_string));
            ids.extend(added.into_iter().flatten());
            ids
        } else {
            let id = self.id_column.and_then(|column| data.get(column));
            [id, relation]
                .into_iter()
                .flatten()
                .filter_map(resolve_reference_id)
                .collect()
        };
        ids.iter_mut().for_each(|id| *id = normalized(id));
        ids.into_iter().filter(|id| !id.is_empty()).collect()
    }
}

/// Every column of `table` that points at files.
pub(crate) fn file_columns(table: &PgTableDescriptor) -> Vec<FileColumn> {
    table
        .relations()
        .iter()
        .filter(|relation| relation.target_table == "File")
        .map(|relation| {
            let is_list = relation.relation_type == "many-to-many";
            let title = relation
                .title
                .map(str::trim)
                .filter(|title| !title.is_empty());
            FileColumn {
                relation: relation.property_name,
                id_column: relation
                    .many_to_one_relation_column
                    .or(relation.join_column)
                    .filter(|_| !is_list),
                is_list,
                name: title.map_or_else(|| words_of(relation.property_name), str::to_lowercase),
            }
        })
        .collect()
}

/// "profilePictureFile" in words: "profile picture".
fn words_of(column: &str) -> String {
    let column = column.strip_suffix("File").unwrap_or(column);
    let mut words = String::with_capacity(column.len() + 4);
    let mut follows_small = false;
    for character in column.chars() {
        if character.is_ascii_uppercase() && follows_small {
            words.push(' ');
        }
        follows_small = character.is_ascii_lowercase() || character.is_ascii_digit();
        words.extend(character.to_lowercase());
    }
    words
}

/// Ids are compared in lower case: PostgreSQL writes a uuid so, a request need not.
fn normalized(id: &str) -> String {
    id.trim().to_lowercase()
}

/// Whose files a record may point at (`FileReferenceOwner`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum FileOwner {
    Project(String),
    /// A person; none for one who is not there yet.
    User(Option<String>),
    /// A record nothing can vouch for: every file is refused.
    Nobody,
}

impl FileOwner {
    /// The owner of `row`'s files; none for a record of a project's table in no project.
    fn of(table: &PgTableDescriptor, row: &PgRow) -> Option<Self> {
        let id = |column: &str| {
            row.get(column)
                .and_then(relation_id::read)
                .map(|id| normalized(&id))
                .filter(|id| !id.is_empty())
        };
        match table.tenant_column {
            Some(tenant_column) => id(tenant_column).map(Self::Project),
            None if table.table_name == "User" => Some(Self::User(id("_id"))),
            None => Some(Self::Nobody),
        }
    }

    fn owns(&self, file: &FileOwners) -> bool {
        match self {
            Self::Project(project) => file.project.as_deref() == Some(project),
            Self::User(Some(user)) => file.uploaded_by.as_deref() == Some(user),
            Self::User(None) | Self::Nobody => false,
        }
    }
}

/// Who a file belongs to, as its upload recorded it, and whether it is there for everybody.
#[derive(Debug, Default)]
struct FileOwners {
    project: Option<String>,
    uploaded_by: Option<String>,
    is_public: bool,
}

/// Files a write points one column at, for a record of this owner.
struct FileCheck<'a> {
    owner: FileOwner,
    column: &'a FileColumn,
    files: BTreeSet<String>,
}

/// What reads rows as OneUptime, whatever the caller may read.
pub(crate) trait RootReader {
    /// The rows of `table` with these ids.
    fn rows_by_id(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        select: Map<String, Value>,
    ) -> impl std::future::Future<Output = Result<Vec<PgRow>, DbError>> + Send;
}

/// Refuses a create that points a column at a file of another owner
/// (`assertFileReferencesOwnedOnCreate`), asked of the record as it will be saved.
pub(crate) async fn check_create(
    reader: &(impl RootReader + Sync),
    table: &'static PgTableDescriptor,
    data: &PgRow,
) -> Result<(), DbError> {
    let columns = file_columns(table);
    let mut checks = Vec::new();
    for column in &columns {
        let files = column.written(data, None);
        if files.is_empty() {
            continue;
        }
        let Some(owner) = FileOwner::of(table, data) else {
            return Ok(());
        };
        checks.push(FileCheck {
            owner,
            column,
            files,
        });
    }
    assert_owned(reader, checks).await
}

/// Refuses an update of the rows `ids` that points a column at a file of another owner than a
/// row's (`getFileReferenceChecksOnUpdate`). A file a row points at already may stay.
pub(crate) async fn check_update(
    reader: &(impl RootReader + Sync),
    table: &'static PgTableDescriptor,
    ids: &[Uuid],
    data: &PgRow,
    changes: Option<&ListChanges>,
) -> Result<(), DbError> {
    let columns = file_columns(table);
    let written: Vec<(&FileColumn, BTreeSet<String>)> = columns
        .iter()
        .map(|column| (column, column.written(data, changes)))
        .filter(|(_, files)| !files.is_empty())
        .collect();
    if written.is_empty() || ids.is_empty() {
        return Ok(());
    }
    let mut select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    if let Some(tenant_column) = table.tenant_column {
        select.insert(tenant_column.to_string(), Value::Bool(true));
    }
    for (column, _) in &written {
        match column.id_column {
            Some(id_column) => select.insert(id_column.to_string(), Value::Bool(true)),
            None => select.insert(column.relation.to_string(), json!({ "_id": true })),
        };
    }
    let mut checks = Vec::new();
    for row in reader.rows_by_id(table, ids, select).await? {
        let Some(owner) = FileOwner::of(table, &row) else {
            continue;
        };
        for (column, files) in &written {
            let held = column.written(&row, None);
            let added: BTreeSet<String> = files.difference(&held).cloned().collect();
            if !added.is_empty() {
                checks.push(FileCheck {
                    owner: owner.clone(),
                    column,
                    files: added,
                });
            }
        }
    }
    assert_owned(reader, checks).await
}

/// Whose each of the files `ids` is, by its id: read at once, without the bytes. A file that is
/// not there is left out.
async fn owners_of(
    reader: &(impl RootReader + Sync),
    ids: BTreeSet<Uuid>,
) -> Result<BTreeMap<String, FileOwners>, DbError> {
    let mut owners = BTreeMap::new();
    if ids.is_empty() {
        return Ok(owners);
    }
    let table =
        find_table("File").ok_or_else(|| DbError::Database("Unknown table: File".to_string()))?;
    let select = ["_id", "projectId", "createdByUserId", "isPublic"]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
    let ids: Vec<Uuid> = ids.into_iter().collect();
    for file in reader.rows_by_id(table, &ids, select).await? {
        let id = |column: &str| {
            file.get(column)
                .and_then(relation_id::read)
                .map(|id| normalized(&id))
        };
        if let Some(file_id) = id("_id") {
            let owner = FileOwners {
                project: id("projectId"),
                uploaded_by: id("createdByUserId"),
                is_public: file.get("isPublic") == Some(&Value::Bool(true)),
            };
            owners.insert(file_id, owner);
        }
    }
    Ok(owners)
}

/// Refuses the write unless every file it points at is its record's owner's
/// (`FileOwnership.assertOwned`). The owners of every file are read at once.
async fn assert_owned(
    reader: &(impl RootReader + Sync),
    checks: Vec<FileCheck<'_>>,
) -> Result<(), DbError> {
    let ids = checks
        .iter()
        .flat_map(|check| &check.files)
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let owners = owners_of(reader, ids).await?;
    for check in &checks {
        let is_owned = |file: &String| owners.get(file).is_some_and(|file| check.owner.owns(file));
        if !check.files.iter().all(is_owned) {
            return Err(check.column.not_found());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    #[test]
    fn every_column_that_points_at_files_is_named_as_its_form_names_it() -> TestResult {
        let names =
            |table: &str| -> Result<Vec<(String, bool)>, Box<dyn std::error::Error + Send + Sync>> {
                let table = find_table(table).ok_or("no such table")?;
                Ok(file_columns(table)
                    .into_iter()
                    .map(|column| (column.name, column.is_list))
                    .collect())
            };
        let mut status_page = names("StatusPage")?;
        status_page.sort();
        assert_eq!(
            status_page,
            [
                ("cover image".to_string(), false),
                ("dark theme logo".to_string(), false),
                ("favicon".to_string(), false),
                ("logo".to_string(), false),
            ]
        );
        assert_eq!(
            names("IncidentInternalNote")?,
            [("attachments".to_string(), true)]
        );
        assert_eq!(names("User")?, [("profile picture".to_string(), false)]);
        assert!(names("Monitor")?.is_empty());
        assert_eq!(words_of("coverImageFile"), "cover image");
        assert_eq!(words_of("logo"), "logo");
        Ok(())
    }

    #[test]
    fn a_file_is_read_in_every_shape_a_write_names_it() {
        let single = FileColumn {
            relation: "logoFile",
            id_column: Some("logoFileId"),
            is_list: false,
            name: "logo".to_string(),
        };
        let data = |value: Value| value.as_object().cloned().unwrap_or_default();
        let written = |column: &FileColumn, value: Value| -> Vec<String> {
            column.written(&data(value), None).into_iter().collect()
        };
        assert_eq!(
            written(
                &single,
                json!({ "logoFileId": " ABC ", "logoFile": { "_id": "def" } })
            ),
            ["abc", "def"]
        );
        assert_eq!(
            written(
                &single,
                json!({ "logoFileId": { "_type": "ObjectID", "value": "ABC" } })
            ),
            ["abc"]
        );
        assert!(written(&single, json!({ "logoFileId": null, "name": "x" })).is_empty());
        let list = FileColumn {
            relation: "attachments",
            id_column: None,
            is_list: true,
            name: "attachments".to_string(),
        };
        assert_eq!(
            written(
                &list,
                json!({ "attachments": [{ "_id": "B" }, "a", { "_id": "b" }] })
            ),
            ["a", "b"]
        );
        assert!(written(&list, json!({ "attachments": [] })).is_empty());
    }
}

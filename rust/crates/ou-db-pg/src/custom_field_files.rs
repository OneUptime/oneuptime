//! The files in File and Multiple files custom fields, as the server keeps them (Node's
//! `CustomFieldFiles`).
//!
//! A record's `customFields` hold no bytes of a file. A File field holds an uploaded file as
//! `{ "fileId", "name", "fileType", "size" }`, a Multiple files field a list of them. All four are
//! read from the file whenever a write sets the field, whatever the write says of its name or its
//! type, so whoever shows the value need not read the file.
//!
//! Every create, and every update that writes `customFields`, comes through here, one without
//! hooks and one of OneUptime's own too. A file the record does not hold already has to be one of
//! the record's project, of a size and a kind that a field takes, and to hold what its type says
//! ([`ou_wire::file_content`]). A file of another project and one that is not there get the same
//! answer, so a write tells nobody whether another project's file is there.
//!
//! A caller's write with a file that does not fit is refused. OneUptime's own writes copy what was
//! taken before, a monitor's values to its incidents and a template's to what is made from it: a
//! file that does not fit is left out of them, and the log says why. An incident is declared
//! with a file less rather than not at all.
//!
//! A file that a write takes out of a field is deleted once nothing holds it
//! ([`PgService::delete_files_let_go`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::slice;

use ou_schema_ir::PgTableDescriptor;
use ou_wire::file_content::{is_file_content_of_type, CUSTOM_FIELD_FILE_MIME_TYPES, HEAD_LENGTH};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::hooks::{CreateBy, UpdateBy};
use crate::metadata::{custom_field_definition_table, CUSTOM_FIELDS_COLUMN};
use crate::props::{DbError, InteractionProps};
use crate::query::quote_table_ident;
use crate::relation_id;
use crate::service::{PgRow, PgService};

const MEGABYTE: u64 = 1024 * 1024;

/// The largest file a field takes, which is the largest there is
/// (`CUSTOM_FIELD_FILE_MAX_SIZE_IN_BYTES`).
const FILE_MAX_SIZE: u64 = 10 * MEGABYTE;

/// The most files a Multiple files field holds (`CUSTOM_FIELD_MAX_FILES`).
pub const CUSTOM_FIELD_MAX_FILES: usize = 10;

/// The most they come to together (`CUSTOM_FIELD_FILES_MAX_TOTAL_SIZE_IN_BYTES`).
const FILES_MAX_TOTAL_SIZE: u64 = 50 * MEGABYTE;

const SEVERAL_PROJECTS: &str = "This write changes records of several projects whose file custom fields differ. Write the records of one project at a time.";

/// The files that records of each project let go of.
pub(crate) type FilesLetGo = HashMap<Uuid, HashSet<Uuid>>;

/// Whether the value of a custom field says nothing (`isCustomFieldValueEmpty`).
pub fn is_custom_field_value_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(entries) => entries.is_empty(),
        _ => false,
    }
}

/// The file that `entry`, the value of a field or an entry of its list, names: by its id, as
/// `{ "fileId": <id> }`, or as the uploaded file with its `_id` or `id`
/// (`readCustomFieldFileReference`).
pub fn read_file_id(entry: &Value) -> Option<Uuid> {
    let id_of = |value: &Value| Uuid::try_parse(relation_id::read(value)?.trim()).ok();
    entry.get("fileId").and_then(id_of).or_else(|| id_of(entry))
}

/// The files that a record lets go of whose custom fields were `before` and become `after`,
/// whatever field held them.
pub fn files_let_go(before: Option<&Value>, after: Option<&Value>) -> HashSet<Uuid> {
    let mut files = files_of(before.and_then(Value::as_object));
    let kept = files_of(after.and_then(Value::as_object));
    files.retain(|file| !kept.contains(file));
    files
}

/// Of `files`, each as a field stores it, those that one Multiple files field has room for.
pub fn files_with_room(files: Vec<Value>) -> Vec<Value> {
    let mut total = 0;
    let has_room = |file: &Value| {
        let with_it = total + size_of(file);
        if with_it > FILES_MAX_TOTAL_SIZE {
            return false;
        }
        total = with_it;
        true
    };
    files
        .into_iter()
        .filter(has_room)
        .take(CUSTOM_FIELD_MAX_FILES)
        .collect()
}

/// How many bytes the file has that a field stores as `file`.
fn size_of(file: &Value) -> u64 {
    file.get("size").and_then(Value::as_u64).unwrap_or_default()
}

/// `bytes` in megabytes, to the next tenth: what is more than 50 MB never reads as 50 MB.
fn in_megabytes(bytes: u64) -> String {
    let tenths = (bytes * 10).div_ceil(MEGABYTE);
    match tenths % 10 {
        0 => format!("{} MB", tenths / 10),
        tenth => format!("{}.{tenth} MB", tenths / 10),
    }
}

/// The entries of a value: those of a list, or the value itself.
fn entries_of(value: &Value) -> &[Value] {
    match value {
        Value::Array(entries) => entries,
        one => slice::from_ref(one),
    }
}

/// The files a stored value holds: each entry with a file's id and its name, as every file is
/// stored (`readCustomFieldFiles`).
fn files_held(value: &Value) -> impl Iterator<Item = Uuid> + '_ {
    entries_of(value)
        .iter()
        .filter(|entry| entry.get("name").is_some_and(Value::is_string))
        .filter_map(|entry| read_file_id(entry.get("fileId")?))
}

/// The files that the custom fields `fields` hold.
fn files_of(fields: Option<&Map<String, Value>>) -> HashSet<Uuid> {
    let values = fields.into_iter().flat_map(Map::values);
    values.flat_map(files_held).collect()
}

/// What a write does with a file that does not fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Misfit {
    /// It is refused.
    Refused,
    /// It leaves the file out.
    LeftOut,
}

impl Misfit {
    fn in_a_write_of(props: &InteractionProps) -> Self {
        if props.is_root {
            Self::LeftOut
        } else {
            Self::Refused
        }
    }

    /// Refuses the write for `reason`, or says in the log why it leaves something out.
    fn settle(self, table: &str, reason: String) -> Result<(), DbError> {
        match self {
            Self::Refused => Err(DbError::BadData(reason)),
            Self::LeftOut => {
                tracing::warn!(
                    table,
                    %reason,
                    "A record is written without what does not fit one of its file custom fields"
                );
                Ok(())
            }
        }
    }
}

/// How many files a field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    /// File.
    One,
    /// Multiple files.
    Several,
}

impl Holds {
    /// The files that `value` names for the field `name`, each once and no more than fit, and
    /// what is wrong with the value, if anything is.
    fn files_named(self, name: &str, value: &Value) -> (Vec<Uuid>, Option<String>) {
        let entries = entries_of(value);
        let mut seen = HashSet::new();
        let mut files: Vec<Uuid> = entries.iter().filter_map(read_file_id).collect();
        let readable = files.len();
        files.retain(|file| seen.insert(*file));
        let wrong = match self {
            Self::One if value.is_array() || files.is_empty() => Some(format!(
                r#""{name}" holds one file: send the file's id, or {{ "fileId": "<id>" }}."#
            )),
            Self::One => None,
            Self::Several if readable < entries.len() => Some(format!(
                r#""{name}" holds a list of files: send a list of file ids, or of {{ "fileId": "<id>" }}."#
            )),
            Self::Several if files.len() < readable => {
                Some(format!(r#""{name}" lists the same file more than once."#))
            }
            Self::Several if files.len() > CUSTOM_FIELD_MAX_FILES => Some(format!(
                r#""{name}" holds at most {CUSTOM_FIELD_MAX_FILES} files, but was sent {}."#,
                files.len()
            )),
            Self::Several => None,
        };
        files.truncate(match self {
            Self::One => 1,
            Self::Several => CUSTOM_FIELD_MAX_FILES,
        });
        (files, wrong)
    }
}

/// A record as it is before a write: its project, and the custom fields it has.
#[derive(Debug, Default)]
struct RowBefore {
    project_id: Option<Uuid>,
    custom_fields: Map<String, Value>,
}

impl RowBefore {
    /// Whether its field `name` holds `file`.
    fn holds(&self, name: &str, file: Uuid) -> bool {
        let value = self.custom_fields.get(name);
        value.is_some_and(|value| files_held(value).any(|held| held == file))
    }
}

/// The project of `row`, a record of `table`.
fn project_of(table: &PgTableDescriptor, row: &PgRow) -> Option<Uuid> {
    let id = relation_id::read(row.get(table.tenant_column?)?)?;
    Uuid::try_parse(id.trim()).ok()
}

/// An uploaded file, as its checks read it.
#[derive(Debug, Clone)]
struct UploadedFile {
    id: Uuid,
    name: String,
    file_type: String,
    project_id: Option<Uuid>,
    size: u64,
    /// How it begins.
    head: Vec<u8>,
}

impl UploadedFile {
    fn shown_name(&self) -> String {
        if self.name.is_empty() {
            self.id.to_string()
        } else {
            self.name.clone()
        }
    }

    /// The file as a field stores it.
    fn stored(&self) -> Value {
        json!({
            "fileId": self.id.to_string(),
            "name": self.shown_name(),
            "fileType": self.file_type,
            "size": self.size,
        })
    }
}

/// Why the field `field` of a record of `project_id` does not take `file`, if it does not.
fn why_not_taken(
    field: &str,
    file: Option<&UploadedFile>,
    project_id: Option<Uuid>,
) -> Option<String> {
    let Some(file) = file.filter(|file| project_id.is_some() && file.project_id == project_id)
    else {
        return Some(format!(
            r#"One of the files for "{field}" could not be found. Upload it again."#
        ));
    };
    let name = file.shown_name();
    let file_type = file.file_type.trim().to_lowercase();
    if file.size > FILE_MAX_SIZE {
        return Some(format!(
            r#""{name}" is larger than {}, the most a file in "{field}" can be."#,
            in_megabytes(FILE_MAX_SIZE)
        ));
    }
    if !CUSTOM_FIELD_FILE_MIME_TYPES.contains(&file_type.as_str()) {
        return Some(format!(
            r#""{field}" does not take files like "{name}". It takes documents, spreadsheets, presentations, pictures, text, ZIP archives and packet captures."#
        ));
    }
    let size = usize::try_from(file.size).unwrap_or(usize::MAX);
    if !is_file_content_of_type(&file_type, &file.head, size) {
        return Some(format!(
            r#""{name}" does not hold what its type says. Upload the file as it was saved, not renamed."#
        ));
    }
    None
}

/// A write of custom fields: what it does with a file that does not fit, and the records it
/// writes, as they are before it.
struct FilesOfWrite<'a> {
    table: &'a str,
    misfit: Misfit,
    rows: &'a [RowBefore],
}

impl FilesOfWrite<'_> {
    /// `fields`, the custom fields that each record is given, with what each of `file_fields`
    /// stores of the files that they name. One without a file is not stored at all.
    async fn stored(
        &self,
        pool: &PgPool,
        fields: &Map<String, Value>,
        file_fields: &BTreeMap<String, Holds>,
    ) -> Result<Map<String, Value>, DbError> {
        let mut stored = fields.clone();
        let mut named = Vec::new();
        for (name, holds) in file_fields {
            let Some(value) = fields.get(name) else {
                continue;
            };
            if is_custom_field_value_empty(value) {
                stored.remove(name);
                continue;
            }
            let (files, wrong) = holds.files_named(name, value);
            if let Some(wrong) = wrong {
                self.misfit.settle(self.table, wrong)?;
            }
            named.push((name, *holds, files));
        }
        let ids: Vec<Uuid> = named
            .iter()
            .flat_map(|(_, _, files)| files)
            .copied()
            .collect();
        let uploaded = uploaded_files(pool, &ids).await?;
        for (name, holds, files) in named {
            match self.value_of(name, holds, &files, &uploaded)? {
                Some(value) => stored.insert(name.clone(), value),
                None => stored.remove(name),
            };
        }
        Ok(stored)
    }

    /// What the field `name` stores of `files`, given those that are `uploaded`; none without a
    /// file.
    fn value_of(
        &self,
        name: &str,
        holds: Holds,
        files: &[Uuid],
        uploaded: &HashMap<Uuid, UploadedFile>,
    ) -> Result<Option<Value>, DbError> {
        let mut stored = Vec::with_capacity(files.len());
        for &id in files {
            let file = uploaded.get(&id);
            // Nothing of a file changes once it is uploaded, so one that a record holds is not
            // checked again.
            let mut added_to = self.rows.iter().filter(|row| !row.holds(name, id));
            if let Some(reason) = added_to.find_map(|row| why_not_taken(name, file, row.project_id))
            {
                self.misfit.settle(self.table, reason)?;
                continue;
            }
            // One that is gone, or never was the project's, is no file to hold.
            let is_theirs = |file: &&UploadedFile| {
                self.rows
                    .iter()
                    .all(|row| row.project_id == file.project_id)
            };
            stored.extend(file.filter(is_theirs).map(UploadedFile::stored));
        }
        if holds == Holds::One {
            return Ok(stored.pop());
        }
        let total: u64 = stored.iter().map(size_of).sum();
        if total > FILES_MAX_TOTAL_SIZE {
            let reason = format!(
                r#""{name}" holds at most {} of files, and these come to {}."#,
                in_megabytes(FILES_MAX_TOTAL_SIZE),
                in_megabytes(total)
            );
            self.misfit.settle(self.table, reason)?;
            stored = files_with_room(stored);
        }
        Ok((!stored.is_empty()).then_some(Value::Array(stored)))
    }
}

/// The fields of the project of `rows` that hold files, as the table `definitions` has them. A
/// write gives every record the same values, so where it `names_files`, a field has to hold files
/// for all of them or for none.
async fn file_fields(
    pool: &PgPool,
    definitions: &str,
    rows: &[RowBefore],
    names_files: bool,
) -> Result<BTreeMap<String, Holds>, DbError> {
    let projects: BTreeSet<Uuid> = rows.iter().filter_map(|row| row.project_id).collect();
    let sql = format!(
        r#"SELECT "projectId", "name", "customFieldType" = 'MultipleFiles' FROM {}
           WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL
             AND "customFieldType" IN ('File', 'MultipleFiles')"#,
        quote_table_ident(definitions)?
    );
    let found: Vec<(Uuid, String, bool)> = sqlx::query_as(AssertSqlSafe(sql))
        .bind(Vec::from_iter(projects.iter().copied()))
        .fetch_all(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    let mut by_project: BTreeMap<Uuid, BTreeMap<String, Holds>> = projects
        .into_iter()
        .map(|id| (id, BTreeMap::new()))
        .collect();
    for (project_id, name, holds_several) in found {
        let holds = if holds_several {
            Holds::Several
        } else {
            Holds::One
        };
        by_project
            .entry(project_id)
            .or_default()
            .insert(name, holds);
    }
    let mut of_projects = by_project.into_values();
    let fields = of_projects.next().unwrap_or_default();
    if names_files && of_projects.any(|others| others != fields) {
        return Err(DbError::BadData(SEVERAL_PROJECTS.to_string()));
    }
    Ok(fields)
}

/// A file as [`uploaded_files`] reads it.
type FileRow = (Uuid, String, String, Option<Uuid>, i64, Vec<u8>);

/// Those of the files `ids` that are there.
async fn uploaded_files(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, UploadedFile>, DbError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<FileRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "fileType", "projectId", octet_length("file")::bigint,
                  substring("file" FROM 1 FOR $2)
           FROM "File" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .bind(i32::try_from(HEAD_LENGTH).unwrap_or(i32::MAX))
    .fetch_all(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    let files = rows
        .into_iter()
        .map(|(id, name, file_type, project_id, size, head)| {
            let file = UploadedFile {
                id,
                name,
                file_type,
                project_id,
                size: u64::try_from(size).unwrap_or_default(),
                head,
            };
            (id, file)
        });
    Ok(files.collect())
}

impl PgService {
    /// Has a new record of `table` store each file that its custom fields name as the file says
    /// it is, or refuses it.
    pub(crate) async fn store_files_of_create(
        &self,
        table: &PgTableDescriptor,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        let CreateBy { data, props, .. } = create_by;
        let row = RowBefore {
            project_id: project_of(table, data),
            custom_fields: Map::new(),
        };
        let fields = data.get(CUSTOM_FIELDS_COLUMN).and_then(Value::as_object);
        let misfit = Misfit::in_a_write_of(props);
        let (stored, _) = self.files_of_write(table, fields, &[row], misfit).await?;
        if let Some(stored) = stored {
            data.insert(CUSTOM_FIELDS_COLUMN.to_string(), Value::Object(stored));
        }
        Ok(())
    }

    /// The same for an update of records of `table`, which is held to the records read for it.
    /// Returns the files that they let go of.
    pub(crate) async fn store_files_of_update(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
    ) -> Result<FilesLetGo, DbError> {
        let holds_files = custom_field_definition_table(table).is_some()
            && update_by.data.contains_key(CUSTOM_FIELDS_COLUMN)
            && self.primary_pool().is_some();
        let (Some(tenant), true) = (table.tenant_column, holds_files) else {
            return Ok(FilesLetGo::new());
        };
        let select = Map::from_iter([
            (tenant.to_string(), json!(true)),
            (CUSTOM_FIELDS_COLUMN.to_string(), json!(true)),
        ]);
        let rows: Vec<RowBefore> = self
            .find_rows_and_hold_update_to_them(table, update_by, &select)
            .await?
            .into_iter()
            .map(|mut row| RowBefore {
                project_id: project_of(table, &row),
                custom_fields: match row.remove(CUSTOM_FIELDS_COLUMN) {
                    Some(Value::Object(fields)) => fields,
                    _ => Map::new(),
                },
            })
            .collect();
        let UpdateBy { data, props, .. } = update_by;
        let fields = data.get(CUSTOM_FIELDS_COLUMN).and_then(Value::as_object);
        let misfit = Misfit::in_a_write_of(props);
        let (stored, let_go) = self.files_of_write(table, fields, &rows, misfit).await?;
        if let Some(stored) = stored {
            data.insert(CUSTOM_FIELDS_COLUMN.to_string(), Value::Object(stored));
        }
        Ok(let_go)
    }

    /// `fields`, which OneUptime copies from a monitor or a template into the custom fields of a
    /// record of `table` in `project_id`, as the record stores them, without a file that does not
    /// fit: whoever writes the record did not send it, and is not refused for it.
    pub async fn copied_custom_fields(
        &self,
        table: &PgTableDescriptor,
        project_id: Uuid,
        fields: Map<String, Value>,
    ) -> Result<Map<String, Value>, DbError> {
        let row = RowBefore {
            project_id: Some(project_id),
            custom_fields: Map::new(),
        };
        let (stored, _) = self
            .files_of_write(table, Some(&fields), &[row], Misfit::LeftOut)
            .await?;
        Ok(stored.unwrap_or(fields))
    }

    /// What a write that gives each of `rows` the custom fields `fields` stores of them, and the
    /// files that the rows let go of. Nothing is read, and nothing changes, when the write names
    /// no file and no row holds one.
    async fn files_of_write(
        &self,
        table: &PgTableDescriptor,
        fields: Option<&Map<String, Value>>,
        rows: &[RowBefore],
        misfit: Misfit,
    ) -> Result<(Option<Map<String, Value>>, FilesLetGo), DbError> {
        let nothing = Ok((None, FilesLetGo::new()));
        let definitions = custom_field_definition_table(table);
        // Without a database, as in a unit test, there are no files.
        let (Some(definitions), Some(pool)) = (definitions, self.primary_pool()) else {
            return nothing;
        };
        let names_files = fields
            .into_iter()
            .flat_map(Map::values)
            .flat_map(entries_of)
            .any(|entry| read_file_id(entry).is_some());
        let held: Vec<HashSet<Uuid>> = rows
            .iter()
            .map(|row| files_of(Some(&row.custom_fields)))
            .collect();
        if !names_files && held.iter().all(HashSet::is_empty) {
            return nothing;
        }
        let stored = match fields {
            Some(fields) => {
                let file_fields = file_fields(pool, definitions, rows, names_files).await?;
                let write = FilesOfWrite {
                    table: table.table_name,
                    misfit,
                    rows,
                };
                Some(write.stored(pool, fields, &file_fields).await?)
            }
            None => None,
        };
        let kept = files_of(stored.as_ref());
        let mut let_go = FilesLetGo::new();
        for (row, mut held) in rows.iter().zip(held) {
            held.retain(|file| !kept.contains(file));
            if let Some(project_id) = row.project_id.filter(|_| !held.is_empty()) {
                let_go.entry(project_id).or_default().extend(held);
            }
        }
        Ok((stored, let_go))
    }
}

#[cfg(test)]
mod tests;

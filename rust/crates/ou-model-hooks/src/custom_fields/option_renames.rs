//! Renamed options of a dropdown field (`CustomFieldOptionEditHooks.ts`).
//!
//! A record keeps the text of the option it was given, so a new list of options alone does not say
//! whether one was renamed or taken out. A save says it beside its columns, in its
//! `miscDataProps`: `{"renamedDropdownOptions": [{"from": "Facility A", "to": "Facility Alpha"}]}`.
//! Each of these texts then becomes the option everywhere the field's values are kept, in the
//! transaction that saves the field. Without them, what is kept stays as it is.
//!
//! A field that copies a monitor's field has to offer every option of it. It gets the same
//! renames, and the options that it lacks.

use super::dropdown_options::{self, DropdownOption};
use super::saved_views::CHIP_PREFIX;
use super::{id_in, name_of, CustomFieldKind, MONITOR_FIELDS};
use crate::js;
use crate::wave4_defaults_and_checks::{fields_that_copy, quote_str};
use async_trait::async_trait;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, HookContext, PgRow, UpdateBy};
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgConnection};
use std::collections::HashSet;
use uuid::Uuid;

/// Where a save says which options it renames.
const RENAMES: &str = "renamedDropdownOptions";

/// The most options that one save renames.
const MAX_RENAMES: usize = 500;

/// Why the options were not saved when what follows them could not be written.
const NOT_FOLLOWED: &str = "The field still has its old options: the records and the fields that use them could not be changed with it. Nothing was changed. Please try again.";

fn is_dropdown(field_type: Option<&str>) -> bool {
    matches!(field_type, Some("Dropdown" | "MultiSelectDropdown"))
}

/// The renames of one save: each text that records may hold, and the option it becomes.
#[derive(Debug, Default)]
pub(super) struct OptionRenames(Vec<(String, String)>);

impl OptionRenames {
    /// The renames that a write carries, without those that leave a text as it is.
    pub(super) fn read(misc: &Map<String, Value>) -> Result<Self, DbError> {
        let refused = |why: String| Err(DbError::BadData(why));
        let sent = match misc.get(RENAMES) {
            None | Some(Value::Null) => return Ok(Self::default()),
            Some(Value::Array(sent)) => sent,
            Some(_) => {
                return refused(format!(
                    r#"{RENAMES} must be a list of {{ "from", "to" }} pairs."#
                ))
            }
        };
        if sent.len() > MAX_RENAMES {
            return refused(format!(
                "One save can rename at most {MAX_RENAMES} options."
            ));
        }
        let mut renames = Vec::with_capacity(sent.len());
        let mut renamed = HashSet::with_capacity(sent.len());
        for rename in sent {
            let text = |key: &str| rename.get(key).and_then(Value::as_str).map(js::trim);
            let (Some(from), Some(to)) = (text("from"), text("to")) else {
                return refused(format!(
                    r#"Each entry of {RENAMES} must be {{ "from": <the value records hold>, "to": <the option it becomes> }}, both text."#
                ));
            };
            if from.is_empty() || to.is_empty() {
                return refused("An option cannot be renamed from or to empty text.".to_string());
            }
            if from == to {
                continue;
            }
            if !renamed.insert(from) {
                return refused(format!(
                    "{} is renamed more than once. A value can become only one option.",
                    quote_str(from)
                ));
            }
            renames.push((from.to_string(), to.to_string()));
        }
        Ok(Self(renames))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Refuses the renames where they cannot be made: a write of several fields, a field that has
    /// no options, a text that is not one of them once the field is saved.
    pub(super) async fn check(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let columns = ["customFieldType", "dropdownOptions"];
        let select = columns
            .iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let fields = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        if fields.len() > 1 {
            return Err(DbError::BadData("Options can be renamed on one custom field at a time. Update a single field to rename its options.".to_string()));
        }
        let Some(field) = fields.first() else {
            return Ok(());
        };
        let sent = |column: &str| update_by.data.get(column);
        let stored = |column: &str| field.get(column).and_then(Value::as_str);
        let field_type = sent("customFieldType").and_then(Value::as_str);
        let options = match sent("dropdownOptions") {
            Some(options) => options.as_str(),
            None => stored("dropdownOptions"),
        };
        match self.problem(field_type.or(stored("customFieldType")), options) {
            Some(problem) => Err(DbError::BadData(problem)),
            None => Ok(()),
        }
    }

    /// Why the renames cannot be made on a field of this type that has these options.
    fn problem(&self, field_type: Option<&str>, options: Option<&str>) -> Option<String> {
        if !is_dropdown(field_type) {
            return Some("Only a dropdown field has options to rename.".to_string());
        }
        let offered: HashSet<String> = dropdown_options::values(options).into_iter().collect();
        let wrong: Vec<String> = self
            .0
            .iter()
            .filter(|(_, to)| !offered.contains(to))
            .map(|(_, to)| quote_str(to))
            .collect();
        let are = match wrong.len() {
            0 => return None,
            1 => "is not one of",
            _ => "are not among",
        };
        Some(format!(
            "{} {are} the field's options. A value can only be renamed to an option the field offers.",
            wrong[..wrong.len().min(10)].join(", ")
        ))
    }

    /// The renames to options that the field offers, as the statements take them.
    fn to_options(&self, offered: &[DropdownOption]) -> Map<String, Value> {
        let offered: HashSet<&str> = offered.iter().map(|option| option.value.as_str()).collect();
        self.0
            .iter()
            .filter(|(_, to)| offered.contains(to.as_str()))
            .map(|(from, to)| (from.clone(), Value::from(to.as_str())))
            .collect()
    }
}

/// What follows the options of a field of this kind once they are saved.
#[derive(Debug)]
pub(super) struct FollowOptions {
    pub(super) kind: &'static CustomFieldKind,
    pub(super) renames: OptionRenames,
}

#[async_trait]
impl WritesWithRecord for FollowOptions {
    fn columns(&self) -> &'static [&'static str] {
        &[
            "_id",
            "projectId",
            "name",
            "customFieldType",
            "dropdownOptions",
        ]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let text = |column: &str| after.get(column).and_then(Value::as_str);
        let (Some(id), Some(project_id), Some(name)) = (
            id_in(after, "_id"),
            id_in(after, "projectId"),
            name_of(after),
        ) else {
            return Ok(());
        };
        if !is_dropdown(text("customFieldType")) {
            return Ok(());
        }
        let field = Field {
            kind: self.kind,
            id,
            project_id,
            name,
        };
        let offered = dropdown_options::read(text("dropdownOptions"));
        self.follow(connection, field, &offered).await.map_err(|error| {
            tracing::error!(%error, fields = self.kind.fields, "what follows a dropdown field's options was not written");
            DbError::ServiceUnavailable(NOT_FOLLOWED.to_string())
        })
    }
}

impl FollowOptions {
    async fn follow(
        &self,
        connection: &mut PgConnection,
        field: Field<'_>,
        offered: &[DropdownOption],
    ) -> Result<(), sqlx::Error> {
        let renames = self.renames.to_options(offered);
        // The fields that copy it are held before any record is, as a save of one of them does it.
        let copies = if self.kind.fields == MONITOR_FIELDS {
            fields_that_copy(connection, field.project_id, field.name).await?
        } else {
            Vec::new()
        };
        field.rename_options(connection, &renames).await?;
        for copy in copies {
            let options = dropdown_options::read(copy.dropdown_options.as_deref());
            if let Some(options) = renamed_list(&options, &renames, offered) {
                let update = format!(
                    r#"UPDATE "{}" SET "dropdownOptions" = $2 WHERE "_id" = $1"#,
                    copy.kind.fields
                );
                sqlx::query(AssertSqlSafe(update))
                    .bind(copy.id)
                    .bind(dropdown_options::listed(&options))
                    .execute(&mut *connection)
                    .await?;
            }
            let copy = Field {
                kind: copy.kind,
                id: copy.id,
                project_id: field.project_id,
                name: &copy.name,
            };
            copy.rename_options(connection, &renames).await?;
        }
        Ok(())
    }
}

/// `options` with the renames made and those of `offered` added that it lacks; nothing when it
/// stays as it is. An option that becomes one before it is gone.
fn renamed_list(
    options: &[DropdownOption],
    renames: &Map<String, Value>,
    offered: &[DropdownOption],
) -> Option<Vec<DropdownOption>> {
    let mut changed = false;
    let mut listed = HashSet::new();
    let mut list = Vec::with_capacity(options.len());
    for option in options {
        let renamed = renames.get(&option.value).and_then(Value::as_str);
        changed |= renamed.is_some();
        let value = renamed.unwrap_or(&option.value);
        if listed.insert(value) {
            list.push(DropdownOption {
                value: value.to_string(),
                color: option.color.clone(),
            });
        }
    }
    for option in offered {
        if listed.insert(&option.value) {
            changed = true;
            list.push(option.clone());
        }
    }
    changed.then_some(list)
}

/// A saved field, and where its values are kept.
#[derive(Debug, Clone, Copy)]
struct Field<'a> {
    kind: &'static CustomFieldKind,
    id: Uuid,
    project_id: Uuid,
    name: &'a str,
}

impl Field<'_> {
    /// Renames the options wherever the field's values are kept: on its records and their
    /// templates, in the saved views that filter by it, and in the forms that ask for it.
    async fn rename_options(
        &self,
        connection: &mut PgConnection,
        renames: &Map<String, Value>,
    ) -> Result<(), sqlx::Error> {
        if renames.is_empty() {
            return Ok(());
        }
        let of_project = r#""projectId" = $3"#;
        for table in self.kind.values {
            let values = Place {
                table,
                column: "customFields",
                keys: &[self.name],
                rows: of_project,
                id: self.project_id,
            };
            values.rename(connection, renames).await?;
        }
        let of_lists = format!(
            r#"{of_project} AND "tableId" IN ('{}')"#,
            self.kind.lists.join("', '")
        );
        let chip = format!("{CHIP_PREFIX}{}", self.name);
        for (column, keys) in [
            ("facets", ["facetSelections", chip.as_str()]),
            ("query", ["customFields", self.name]),
        ] {
            let filter = Place {
                table: "TableView",
                column,
                keys: &keys,
                rows: &of_lists,
                id: self.project_id,
            };
            filter.rename(connection, renames).await?;
        }
        self.rename_in_forms(connection, renames).await
    }

    /// Renames the options in the forms that ask for the field.
    async fn rename_in_forms(
        &self,
        connection: &mut PgConnection,
        renames: &Map<String, Value>,
    ) -> Result<(), sqlx::Error> {
        let field_id = self.id.to_string();
        let forms: Vec<(Uuid, Value, Option<Value>)> = sqlx::query_as(
            r#"SELECT "_id", "fields", "templates" FROM "Form"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "fields"::text ILIKE '%' || $2 || '%'
               FOR NO KEY UPDATE"#,
        )
        .bind(self.project_id)
        .bind(&field_id)
        .fetch_all(&mut *connection)
        .await?;
        for (form, questions, templates) in &forms {
            for (column, keys) in answers_in_form(&field_id, questions, templates.as_ref()) {
                let answer = Place {
                    table: "Form",
                    column,
                    keys: &keys.each_ref().map(String::as_str),
                    rows: r#""_id" = $3"#,
                    id: *form,
                };
                answer.rename(connection, renames).await?;
            }
        }
        Ok(())
    }
}

/// Where a form keeps answers to its questions for the field `field_id`: a column, and the keys
/// that lead there. Its templates give some, and a question that is asked for one answer only
/// keeps that one.
fn answers_in_form(
    field_id: &str,
    questions: &Value,
    templates: Option<&Value>,
) -> Vec<(&'static str, [String; 3])> {
    let place = |at: usize, inner: &str, key: &str| [at.to_string(), inner.into(), key.into()];
    let questions = questions.as_array().map_or(&[][..], Vec::as_slice);
    let templates = templates.and_then(Value::as_array);
    let is_the_field = |question: &&Value| {
        question["source"] == "TargetCustomField"
            && question["customFieldId"]
                .as_str()
                .is_some_and(|id| id.trim().eq_ignore_ascii_case(field_id))
    };
    let asked: HashSet<&str> = questions
        .iter()
        .filter(is_the_field)
        .filter_map(|question| question["id"].as_str())
        .collect();
    let mut places = Vec::new();
    for (at, question) in questions.iter().enumerate() {
        let depends_on = question["visibleWhen"]["fieldId"].as_str();
        if depends_on.is_some_and(|id| asked.contains(id)) {
            places.push(("fields", place(at, "visibleWhen", "value")));
        }
    }
    for (at, template) in templates.into_iter().flatten().enumerate() {
        for id in template["answers"]
            .as_object()
            .into_iter()
            .flat_map(Map::keys)
        {
            if asked.contains(id.as_str()) {
                places.push(("templates", place(at, "answers", id)));
            }
        }
    }
    places
}

/// Where a value is kept: in a JSON column of the rows that `rows` says for `id` (`$3`), under
/// `keys`.
struct Place<'a> {
    table: &'a str,
    column: &'a str,
    keys: &'a [&'a str],
    rows: &'a str,
    id: Uuid,
}

impl Place<'_> {
    /// Makes the renames, all at once, in what is kept here: a text, a number or a yes or no that
    /// reads as a renamed option, or a list of them, which then has each entry once. Everything
    /// else in the row stays as it is, and the row does not count as changed by anyone.
    async fn rename(
        &self,
        connection: &mut PgConnection,
        renames: &Map<String, Value>,
    ) -> Result<(), sqlx::Error> {
        let Self { table, column, .. } = self;
        let kept = format!(r#"("{column}" #> $2::text[])"#);
        // The option that an entry becomes, or null for one that is not renamed.
        let option = r#"CASE WHEN jsonb_typeof("entry") IN ('string', 'number', 'boolean')
            THEN $1::jsonb -> ("entry" #>> '{}') END"#;
        let update = format!(
            r#"UPDATE "{table}" SET "{column}" = jsonb_set("{column}", $2::text[],
                 CASE WHEN jsonb_typeof({kept}) = 'array' THEN (
                   SELECT jsonb_agg("entry" ORDER BY "position") FROM (
                     SELECT COALESCE({option}, "entry") AS "entry", MIN("position") AS "position"
                     FROM jsonb_array_elements({kept}) WITH ORDINALITY AS "held" ("entry", "position")
                     GROUP BY 1
                   ) AS "renamed"
                 ) ELSE $1::jsonb -> ({kept} #>> '{{}}') END)
               WHERE {rows}
                 AND jsonb_typeof("{column}" #> ($2::text[])[:cardinality($2::text[]) - 1]) = 'object'
                 AND EXISTS (
                   SELECT 1 FROM jsonb_array_elements(CASE jsonb_typeof({kept})
                     WHEN 'array' THEN {kept} ELSE jsonb_build_array({kept}) END) AS "held" ("entry")
                   WHERE {option} IS NOT NULL
                 )"#,
            rows = self.rows
        );
        sqlx::query(AssertSqlSafe(update))
            .bind(Json(renames))
            .bind(self.keys)
            .bind(self.id)
            .execute(connection)
            .await
            .map(|_| ())
    }
}

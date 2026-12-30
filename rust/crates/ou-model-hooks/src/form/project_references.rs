//! A form names its project's own records (`FormService.validateProjectReferences`): in its
//! settings the severity, the monitors, the owners and more of what it creates, in its questions
//! the records they offer and the custom fields they fill in. Any other is left out as somebody
//! submits the form, and without a word: nobody owns the incident, and nobody is paged.
//!
//! What a form held before stays as it is changed: a record deleted since keeps nobody from
//! saving the rest of the form.

use super::schema::{
    find_target_field, target_settings_defs, FormTargetType, SettingDef, SettingKind,
};
use super::validate_fields::normalize_uuid_value;
use crate::project_records;
use ou_db_pg::{
    unavailable_references, validate_references_belong_to_project, DbError, PgService,
    ProjectScopedReference,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// What a refusal calls what was sent.
const SUBJECT: Option<&str> = Some("form");

/// A form's settings and questions, as they were sent or as they are stored.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct FormParts<'a> {
    pub(super) settings: Option<&'a Value>,
    pub(super) questions: Option<&'a Value>,
}

/// Refuses what `written` names that is not the project's, and that the form does not hold yet.
pub(super) async fn check_records_named(
    service: &PgService,
    project_id: &str,
    target: FormTargetType,
    written: FormParts<'_>,
    held: FormParts<'_>,
) -> Result<(), DbError> {
    check_settings(service, project_id, target, written.settings, held.settings).await?;
    let written = Questions::of(target, written.questions);
    let held = Questions::of(target, held.questions);
    check_custom_fields(service, project_id, target, &written, &held).await?;
    check_records_offered(service, project_id, &written, &held).await
}

/// The settings that name records: each with the table and the ids of its records.
fn records_set(
    target: FormTargetType,
    settings: Option<&Value>,
) -> Vec<(&'static SettingDef, &'static str, Vec<String>)> {
    let named = |setting: &'static SettingDef| {
        let value = settings?.get(setting.key)?;
        let (table, ids) = match (setting.kind, value) {
            (SettingKind::Id(table), id) => (table, std::slice::from_ref(id)),
            (SettingKind::Ids(table), Value::Array(ids)) => (table, ids.as_slice()),
            _ => return None,
        };
        let ids: Vec<String> = ids.iter().filter_map(normalize_uuid_value).collect();
        (!ids.is_empty()).then_some((setting, table, ids))
    };
    target_settings_defs(target)
        .iter()
        .filter_map(named)
        .collect()
}

async fn check_settings(
    service: &PgService,
    project_id: &str,
    target: FormTargetType,
    written: Option<&Value>,
    held: Option<&Value>,
) -> Result<(), DbError> {
    let held: HashSet<(&str, String)> = records_set(target, held)
        .into_iter()
        .flat_map(|(_, table, ids)| ids.into_iter().map(move |id| (table, id)))
        .collect();
    for (setting, table, ids) in records_set(target, written) {
        let references: Vec<ProjectScopedReference> = ids
            .into_iter()
            .map(|id| ProjectScopedReference {
                model_name: setting.title.to_string(),
                must_exist: !held.contains(&(table, id.clone())),
                id,
                target: table,
            })
            .collect();
        if table == "User" {
            // Somebody who left the project since stays in the form that names them.
            let added: Vec<_> = references.into_iter().filter(|r| r.must_exist).collect();
            let strangers = unavailable_references(service, Some(project_id), &added, SUBJECT);
            if !strangers.await?.is_empty() {
                return Err(DbError::BadData(format!(
                    "{}: every owner must be a member of this project.",
                    setting.title
                )));
            }
            continue;
        }
        validate_references_belong_to_project(service, Some(project_id), &references, SUBJECT)
            .await?;
    }
    Ok(())
}

/// What the questions of a form name.
struct Questions {
    /// The custom fields they fill in.
    custom_fields: Vec<String>,
    /// The records they offer, by table.
    offered: BTreeMap<&'static str, HashSet<String>>,
}

impl Questions {
    fn of(target: FormTargetType, questions: Option<&Value>) -> Self {
        let mut named = Self {
            custom_fields: Vec::new(),
            offered: BTreeMap::new(),
        };
        for question in questions.and_then(Value::as_array).into_iter().flatten() {
            let text = |key: &str| question.get(key).and_then(Value::as_str);
            match text("source") {
                Some("TargetCustomField") => {
                    let id = question.get("customFieldId").and_then(normalize_uuid_value);
                    named.custom_fields.extend(id);
                }
                Some("TargetField") => {
                    let field = text("targetField").and_then(|key| find_target_field(target, key));
                    let ids = question.get("allowedOptionIds").and_then(Value::as_array);
                    if let (Some(table), Some(ids)) = (field.and_then(|field| field.offers), ids) {
                        let ids = ids.iter().filter_map(normalize_uuid_value);
                        named.offered.entry(table).or_default().extend(ids);
                    }
                }
                _ => {}
            }
        }
        named
    }
}

async fn check_custom_fields(
    service: &PgService,
    project_id: &str,
    target: FormTargetType,
    written: &Questions,
    held: &Questions,
) -> Result<(), DbError> {
    let held: HashSet<&String> = held.custom_fields.iter().collect();
    let is_added = |id: &&String| !held.contains(id);
    let added: Vec<String> = written
        .custom_fields
        .iter()
        .filter(is_added)
        .cloned()
        .collect();
    let table = format!("{}CustomField", target.target_table_name());
    let found = project_records::records(service, project_id, &table, &added).await?;
    match added.iter().find(|id| !found.contains(*id)) {
        None => Ok(()),
        Some(id) => Err(DbError::BadData(format!(
            "A question is linked to a custom field this project does not have ({id})."
        ))),
    }
}

async fn check_records_offered(
    service: &PgService,
    project_id: &str,
    written: &Questions,
    held: &Questions,
) -> Result<(), DbError> {
    let held: HashSet<&String> = held.offered.values().flatten().collect();
    for (table, ids) in &written.offered {
        let added: Vec<String> = ids
            .iter()
            .filter(|id| !held.contains(id))
            .cloned()
            .collect();
        // An archived severity or label is offered to nobody; monitors and pages are, archived
        // or not.
        let found = match *table {
            "Monitor" | "StatusPage" => {
                project_records::records(service, project_id, table, &added).await?
            }
            _ => project_records::records_in_use(service, project_id, table, &added).await?,
        };
        if added.iter().any(|id| !found.contains(id)) {
            return Err(DbError::BadData(
                "A question offers a record that does not belong to this project. Choose from the project's own.".to_string(),
            ));
        }
    }
    Ok(())
}

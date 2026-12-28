//! An incident template's own record (`IncidentTemplateService`): the owners its create form
//! picks, asked about before it is saved and added once it is; its custom field settings,
//! refused unless they are settings; and the status pages it is limited to, which its writer
//! must be able to read. And the read of one that an incident is declared from.
//!
//! That the records it names are its project's is checked beneath these hooks, by the check
//! of the references each Node service checks itself (`ou_model_hooks::service_references`).

use super::records::{add_owners, status_page_ids, TEMPLATE_KEYS, TEMPLATE_LISTS};
use super::{columns, id_of, object, table, LIMIT_PER_PROJECT};
use async_trait::async_trait;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    refusal_message, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_model_hooks::js;
use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A template's owners' tables.
const TEMPLATE_OWNERS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "IncidentTemplateOwnerUser",
    owner_team_table: "IncidentTemplateOwnerTeam",
    record_column: "incidentTemplateId",
};

/// The most rows Node reads in one go (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// The most fields a template's custom field settings list: one per field a project can hold
/// (`CUSTOM_FIELD_CREATE_SETTINGS_MAX_ENTRIES`).
const MAX_SETTINGS: usize = 10_000;

/// How many of the settings' problems a refusal lists (`MAX_LISTED_PROBLEMS`).
const MAX_LISTED_PROBLEMS: usize = 5;

/// How much of a key or a setting a refusal quotes back (`MAX_QUOTED_LENGTH`).
const MAX_QUOTED_LENGTH: usize = 80;

/// The longest key a template reaches a custom field by (`CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH`).
const MAX_KEY_LENGTH: usize = 64;

/// The settings a template may give a field (`CustomFieldCreateSetting`).
const SETTINGS: [&str; 4] = ["Default", "Required", "Optional", "Hidden"];

/// What a writer who limits a `subject` ("incident template", "incident") to status pages they
/// cannot read is told (`StatusPageReadAccess.getRefusalMessage`).
pub fn unreadable_status_pages_message(subject: &str) -> String {
    format!("You do not have access to some of the status pages you picked, so this {subject} cannot be limited to them. Picking status pages needs a role that can read them, such as Status Page Viewer (it can be limited to pages with certain labels).")
}

/// Registers the incident template's hooks.
pub(super) fn register(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    registry.register("IncidentTemplate", Arc::new(IncidentTemplateHooks))
}

/// `IncidentTemplateService`.
#[derive(Debug)]
struct IncidentTemplateHooks;

#[async_trait]
impl ModelHooks for IncidentTemplateHooks {
    /// `IncidentTemplateService.onBeforeCreate`.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // The owners picked in the form are asked about now, before anything is saved.
        let (data, misc) = (&create_by.data, &create_by.misc_data_props);
        check_owners_picked_on_create(ctx, TEMPLATE_OWNERS, data, misc, &create_by.props).await?;
        check_custom_field_settings(create_by.data.get("customFieldSettings"))?;
        // Whether it is limited to status pages follows its list, whatever the write said.
        let pages = status_page_ids(create_by.data.get("statusPages"));
        let is_scoped = json!(!pages.is_empty());
        create_by
            .data
            .insert("isScopedToStatusPages".to_string(), is_scoped);
        // Its pages are picked for everyone who declares from it, so picking them needs the
        // read an incident's pages need.
        check_status_pages_readable(ctx, &pages, &create_by.props).await?;
        Ok(OnCreate::new(create_by))
    }

    /// `IncidentTemplateService.onBeforeUpdate`.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // The flag follows a write to the list and nothing else: a value sent is dropped.
        let data = &mut update_by.data;
        data.remove("isScopedToStatusPages");
        if let Some(pages) = data.get("statusPages") {
            let is_scoped = json!(!status_page_ids(Some(pages)).is_empty());
            data.insert("isScopedToStatusPages".to_string(), is_scoped);
        }
        check_custom_field_settings(update_by.data.get("customFieldSettings"))?;
        check_added_status_pages_readable(ctx, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }

    /// `IncidentTemplateService.onCreateSuccess`: the owners its create form picked, added for
    /// its creator. Nobody is told they were made an owner of a template.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let create_by = &on_create.create_by;
        let (template, project) = (id_of(&created, "_id"), id_of(&created, "projectId"));
        let misc = &create_by.misc_data_props;
        add_owners(
            ctx,
            TEMPLATE_OWNERS,
            &template,
            &project,
            misc,
            &create_by.props,
            None,
        )
        .await?;
        Ok(created)
    }
}

/// The incident template a create declares its incident from, with what it fills in. A file of its
/// custom fields that does not fit is left out: whoever declares the incident did not send it.
///
/// A template that a workflow's step picked comes as a column that OneUptime writes on the step's
/// create. It is read as the step, refused when it is none of the project's, and its owners are
/// handed over with the create (`IncidentService.createFromTemplate`). One that OneUptime names on
/// a create of its own, as for a form, is read as OneUptime, and passed over when the project does
/// not have it.
pub(super) async fn template_to_declare_from(
    ctx: HookContext<'_>,
    create_by: &mut CreateBy,
    project_id: &str,
) -> Result<Option<PgRow>, DbError> {
    // A monitor names the incident of its criteria there, by an id of its own: only an id can
    // name one of the project's templates.
    let named = read_consistent(&create_by.data, &TEMPLATE_KEYS, "Incident Template")?;
    let Some(template_id) = named.filter(|id| Uuid::parse_str(id).is_ok()) else {
        return Ok(None);
    };
    let is_picked_by_step = create_by.server_set_columns.contains_key(TEMPLATE_KEYS[0]);
    let root = InteractionProps::root();
    let reader = if is_picked_by_step {
        &create_by.props
    } else {
        &root
    };
    let mut select = columns(&[
        "initialIncidentStateId",
        "incidentSeverityId",
        "changeMonitorStatusToId",
        "title",
        "description",
        "isScopedToStatusPages",
        "customFields",
    ]);
    for list in TEMPLATE_LISTS {
        select.insert(list.to_string(), json!({"_id": true}));
    }
    let query = object([
        ("_id", json!(template_id)),
        ("projectId", json!(project_id)),
    ]);
    let templates = table("IncidentTemplate")?;
    let found = ctx
        .service
        .find_by(templates, query, Some(&select), None, 0, 1, reader, false)
        .await?;
    let Some(mut template) = found.rows.into_iter().next() else {
        if !is_picked_by_step {
            return Ok(None);
        }
        return Err(DbError::BadData(refusal_message(
            Some("incident"),
            &[format!("Incident Template \"{template_id}\"")],
        )));
    };
    if is_picked_by_step {
        hand_over_owners(ctx, create_by, &template_id, project_id).await?;
    }
    let fields = template.get_mut("customFields");
    if let (Some(Value::Object(fields)), Ok(project)) = (fields, Uuid::parse_str(project_id)) {
        let service = ctx.service;
        let of_template = std::mem::take(fields);
        *fields = service
            .copied_custom_fields(ctx.table, project, of_template)
            .await?;
    }
    Ok(Some(template))
}

/// `IncidentService.handOverTemplateOwners`: the owners of the template an incident is declared
/// from, added to those its create hands over, and read as who declares it.
async fn hand_over_owners(
    ctx: HookContext<'_>,
    create_by: &mut CreateBy,
    template_id: &str,
    project_id: &str,
) -> Result<(), DbError> {
    let of_template = object([
        (TEMPLATE_OWNERS.record_column, json!(template_id)),
        ("projectId", json!(project_id)),
    ]);
    for (owner_table, column, key) in [
        (TEMPLATE_OWNERS.owner_user_table, "userId", "ownerUsers"),
        (TEMPLATE_OWNERS.owner_team_table, "teamId", "ownerTeams"),
    ] {
        let found = ctx
            .service
            .find_by(
                table(owner_table)?,
                of_template.clone(),
                Some(&columns(&[column])),
                None,
                0,
                LIMIT_PER_PROJECT,
                &create_by.props,
                false,
            )
            .await?;
        if found.rows.is_empty() {
            continue;
        }
        let handed_over = create_by
            .misc_data_props
            .entry(key)
            .or_insert_with(|| json!([]));
        if let Value::Array(owners) = handed_over {
            owners.extend(found.rows.iter().map(|owner| json!(id_of(owner, column))));
        }
    }
    Ok(())
}

/// `IncidentTemplateService.assertValidCustomFieldSettings`: a template's custom field
/// settings are refused, OneUptime's own writes' too, unless they are settings; ones that are
/// are stored as sent.
fn check_custom_field_settings(value: Option<&Value>) -> Result<(), DbError> {
    match custom_field_settings_problem(value) {
        Some(problem) => Err(DbError::BadData(problem)),
        None => Ok(()),
    }
}

/// Node's `validateCustomFieldCreateSettings`: why `value` cannot be a template's custom field
/// settings - an object keyed by its fields' template variable keys, each `Required`,
/// `Optional`, `Hidden` or `Default` - or `None` when it can. Nothing clears them. Up to five
/// problems are listed, in the order the keys sort.
fn custom_field_settings_problem(value: Option<&Value>) -> Option<String> {
    let entries = match value? {
        Value::Null => return None,
        Value::Object(entries) => entries,
        other => {
            return Some(format!(
                "Custom Field Settings must be an object that maps each incident custom field's template variable key to Required, Optional, Hidden or Default, such as {{\"impact\": \"Required\"}}, but was sent {}.",
                quote(other)
            ));
        }
    };
    if entries.len() > MAX_SETTINGS {
        return Some(format!(
            "Custom Field Settings can list at most {MAX_SETTINGS} fields, but lists {}.",
            entries.len()
        ));
    }
    let problems: Vec<String> = entries
        .iter()
        .filter_map(|(key, setting)| {
            if !is_variable_key(key) {
                Some(format!(
                    "{} is not an incident custom field's template variable key. Keys are lowercase letters and digits joined by single underscores, such as \"affected_location\".",
                    quote_text(key)
                ))
            } else if !setting.as_str().is_some_and(|text| SETTINGS.contains(&text)) {
                Some(format!(
                    "The setting for {} must be Required, Optional, Hidden or Default, but was sent {}.",
                    quote_text(key),
                    quote(setting)
                ))
            } else {
                None
            }
        })
        .collect();
    if problems.is_empty() {
        return None;
    }
    let listed = problems
        .iter()
        .take(MAX_LISTED_PROBLEMS)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    Some(match problems.len().saturating_sub(MAX_LISTED_PROBLEMS) {
        0 => listed,
        1 => format!("{listed} 1 more entry is not valid either."),
        more => format!("{listed} {more} more entries are not valid either."),
    })
}

/// Node's `isValidCustomFieldVariableKey`: lowercase letters and digits joined by single
/// underscores, at most 64 of them - a key every template's placeholders can name.
fn is_variable_key(key: &str) -> bool {
    key.len() <= MAX_KEY_LENGTH
        && key.split('_').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

/// Node's `quote`: a key or a setting quoted back, as JSON writes it unless it is text.
fn quote(value: &Value) -> String {
    match value {
        Value::String(text) => quote_text(text),
        other => quote_text(&json_text(other)),
    }
}

/// `text` in quotes, cut short past 80 characters.
fn quote_text(text: &str) -> String {
    if js::length(text) > MAX_QUOTED_LENGTH {
        format!("\"{}...\"", js::slice(text, MAX_QUOTED_LENGTH))
    } else {
        format!("\"{text}\"")
    }
}

/// `JSON.stringify(value)`: its numbers as JavaScript writes them.
fn json_text(value: &Value) -> String {
    match value {
        Value::Number(_) => js::to_string(value),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(json_text).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(entries) => {
            let entries: Vec<String> = entries
                .iter()
                .map(|(key, item)| format!("{}:{}", Value::String(key.clone()), json_text(item)))
                .collect();
            format!("{{{}}}", entries.join(","))
        }
        other => other.to_string(),
    }
}

/// `IncidentTemplateService.assertCallerCanReadAddedStatusPages`: the status pages an update
/// adds to the templates it writes must be ones its writer can read; the pages a template holds
/// already are not asked about. The templates are the ones the update writes, read as
/// OneUptime, and the update is held to them.
async fn check_added_status_pages_readable(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let requested = match update_by.data.get("statusPages") {
        Some(pages) if !update_by.props.is_root => status_page_ids(Some(pages)),
        _ => return Ok(()),
    };
    if requested.is_empty() {
        return Ok(());
    }
    let select = object([("_id", json!(true)), ("statusPages", json!({"_id": true}))]);
    let templates = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let mut added: Vec<String> = Vec::new();
    for template in &templates {
        let held = status_page_ids(template.get("statusPages"));
        for page in &requested {
            if !held.contains(page) && !added.contains(page) {
                added.push(page.clone());
            }
        }
    }
    check_status_pages_readable(ctx, &added, &update_by.props).await
}

/// `StatusPageReadAccess.assertCallerCanPickStatusPages`: refused unless the writer can read
/// every status page of `pages`. OneUptime's own writes pick any.
async fn check_status_pages_readable(
    ctx: HookContext<'_>,
    pages: &[String],
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || pages.is_empty() {
        return Ok(());
    }
    let readable = readable_status_pages(ctx, pages, props).await?;
    if pages.iter().any(|page| !readable.contains(page)) {
        return Err(DbError::NotAuthorized(unreadable_status_pages_message(
            "incident template",
        )));
    }
    Ok(())
}

/// `StatusPageReadAccess.getReadableStatusPageIds`: which of `pages` the writer can read; none
/// when they may read no status page at all.
pub(super) async fn readable_status_pages(
    ctx: HookContext<'_>,
    pages: &[String],
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    let query = object([("_id", json!({"_type": "Includes", "value": pages}))]);
    let select = columns(&["_id"]);
    let status_pages = table("StatusPage")?;
    let found = ctx
        .service
        .find_by(
            status_pages,
            query,
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            props,
            false,
        )
        .await;
    match found {
        Err(DbError::NotAuthorized(_)) => Ok(Vec::new()),
        found => Ok(found?.rows.iter().map(|page| id_of(page, "_id")).collect()),
    }
}

/// `IncidentService.getStatusPageIdsOfTemplatesReadableByCaller`: the status pages the
/// templates of `project_id` that `props` can read are limited to, each once. The templates
/// are read as the caller - none when they may read no template - and their pages as
/// OneUptime.
pub(super) async fn status_pages_of_readable_templates(
    ctx: HookContext<'_>,
    project_id: &str,
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    let templates = table("IncidentTemplate")?;
    let of_project = object([("projectId", json!(project_id))]);
    let readable = ctx
        .service
        .find_by(
            templates,
            of_project,
            Some(&columns(&["_id"])),
            None,
            0,
            LIMIT_MAX,
            props,
            false,
        )
        .await;
    // A caller who may read no template, or whose plan has none, picks no page through one.
    let Ok(readable) = readable else {
        return Ok(Vec::new());
    };
    let ids: Vec<String> = readable
        .rows
        .iter()
        .map(|template| id_of(template, "_id"))
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = object([
        ("_id", json!({"_type": "Includes", "value": ids})),
        ("projectId", json!(project_id)),
    ]);
    let select = object([("_id", json!(true)), ("statusPages", json!({"_id": true}))]);
    let root = InteractionProps::root();
    let found = ctx
        .service
        .find_by(
            templates,
            query,
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            &root,
            false,
        )
        .await?;
    let pages: Vec<Value> = found
        .rows
        .iter()
        .filter_map(|template| template.get("statusPages").and_then(Value::as_array))
        .flatten()
        .cloned()
        .collect();
    Ok(status_page_ids(Some(&Value::Array(pages))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node's `validateCustomFieldCreateSettings` tests: what the API accepts.
    #[test]
    fn settings_are_an_object_of_template_variable_keys() {
        assert_eq!(custom_field_settings_problem(None), None);
        assert_eq!(custom_field_settings_problem(Some(&Value::Null)), None);
        assert_eq!(custom_field_settings_problem(Some(&json!({}))), None);
        let every = json!({
            "impact": "Required",
            "affected_location": "Optional",
            "additional_information": "Hidden",
            "customer": "Default",
            "2fa_status": "Required",
            "severity_2": "Optional",
        });
        assert_eq!(custom_field_settings_problem(Some(&every)), None);
        let longest = "a".repeat(MAX_KEY_LENGTH);
        let settings = json!({ longest: "Required" });
        assert_eq!(custom_field_settings_problem(Some(&settings)), None);
        for key in ["constructor", "hasownproperty", "prototype", "valueof"] {
            let settings = json!({ key: "Hidden" });
            assert_eq!(
                custom_field_settings_problem(Some(&settings)),
                None,
                "{key}"
            );
        }
    }

    #[test]
    fn a_key_must_be_a_template_variable_key() {
        let too_long = "a".repeat(MAX_KEY_LENGTH + 1);
        for key in [
            too_long.as_str(),
            "Impact",
            "affected location",
            "affected-location",
            "_impact",
            "impact_",
            "impact__level",
            "incident.customFields.impact",
            "{{incident.customFields.impact}}",
            "customFields.impact",
            "{{customFields.impact}}",
            "",
            "__proto__",
            "ímpact",
            "影响",
        ] {
            let settings = json!({ key: "Required" });
            let problem = custom_field_settings_problem(Some(&settings)).unwrap_or_default();
            assert!(problem.contains(&quote_text(key)), "{key}: {problem}");
            assert!(
                problem.contains("is not an incident custom field's template variable key"),
                "{key}: {problem}"
            );
            assert!(
                problem.contains("\"affected_location\""),
                "{key}: {problem}"
            );
        }
    }

    #[test]
    fn a_setting_is_required_optional_hidden_or_default() {
        for setting in [
            json!("required"),
            json!("REQUIRED"),
            json!(" Required"),
            json!("Mandatory"),
            json!("Not Asked"),
            json!(""),
            json!(null),
            json!(true),
            json!(1),
            json!({}),
            json!(["Required"]),
        ] {
            let settings = json!({ "impact": setting });
            let problem = custom_field_settings_problem(Some(&settings)).unwrap_or_default();
            assert!(problem.contains("The setting for \"impact\""), "{problem}");
            assert!(
                problem.contains("must be Required, Optional, Hidden or Default"),
                "{problem}"
            );
            assert!(problem.contains("but was sent \""), "{problem}");
        }
        let settings = json!({ "impact": 1.0, "region": {"eu": [true, null, 2.5]} });
        assert_eq!(
            custom_field_settings_problem(Some(&settings)).as_deref(),
            Some(
                "The setting for \"impact\" must be Required, Optional, Hidden or Default, but was sent \"1\". The setting for \"region\" must be Required, Optional, Hidden or Default, but was sent \"{\"eu\":[true,null,2.5]}\"."
            )
        );
    }

    #[test]
    fn anything_but_an_object_is_refused_whole() {
        for value in [
            json!(["impact"]),
            json!([]),
            json!("{\"impact\":\"Required\"}"),
            json!("Required"),
            json!(5),
            json!(true),
            json!(false),
        ] {
            let problem = custom_field_settings_problem(Some(&value)).unwrap_or_default();
            assert!(
                problem.starts_with("Custom Field Settings must be an object that maps each incident custom field's template variable key to Required, Optional, Hidden or Default"),
                "{problem}"
            );
            assert!(problem.contains("{\"impact\": \"Required\"}"), "{problem}");
        }
        assert_eq!(
            custom_field_settings_problem(Some(&json!(["impact"]))).as_deref(),
            Some(
                "Custom Field Settings must be an object that maps each incident custom field's template variable key to Required, Optional, Hidden or Default, such as {\"impact\": \"Required\"}, but was sent \"[\"impact\"]\"."
            )
        );
    }

    #[test]
    fn every_problem_is_reported_at_once_up_to_five() {
        let problems = |count: usize| {
            let settings: serde_json::Map<String, Value> = ('a'..='z')
                .take(count)
                .enumerate()
                .map(|(at, key)| (key.to_string(), json!(format!("x{}", at + 1))))
                .collect();
            custom_field_settings_problem(Some(&Value::Object(settings))).unwrap_or_default()
        };
        let five = problems(5);
        for value in ["x1", "x2", "x3", "x4", "x5"] {
            assert!(five.contains(&format!("\"{value}\"")), "{five}");
        }
        assert!(!five.contains("not valid either"), "{five}");
        let six = problems(6);
        assert!(!six.contains("\"x6\""), "{six}");
        assert!(six.ends_with(" 1 more entry is not valid either."), "{six}");
        assert!(problems(7).ends_with(" 2 more entries are not valid either."));

        let settings = json!({"impact": "Required", "customer": "Sometimes"});
        let problem = custom_field_settings_problem(Some(&settings)).unwrap_or_default();
        assert!(problem.contains("\"customer\""), "{problem}");
        assert!(!problem.contains("\"impact\""), "{problem}");
    }

    #[test]
    fn a_pasted_essay_is_quoted_back_cut_short() {
        let settings = json!({ "impact": "x".repeat(500) });
        let problem = custom_field_settings_problem(Some(&settings)).unwrap_or_default();
        assert!(
            problem.contains(&format!("\"{}...\"", "x".repeat(80))),
            "{problem}"
        );
        assert!(!problem.contains(&"x".repeat(81)), "{problem}");
    }

    #[test]
    fn one_entry_per_field_a_project_can_hold_and_no_more() {
        let mut full: serde_json::Map<String, Value> = (0..MAX_SETTINGS)
            .map(|at| (format!("field_{at}"), json!("Optional")))
            .collect();
        let settings = Value::Object(full.clone());
        assert_eq!(custom_field_settings_problem(Some(&settings)), None);
        full.insert(format!("field_{MAX_SETTINGS}"), json!("Optional"));
        assert_eq!(
            custom_field_settings_problem(Some(&Value::Object(full))).as_deref(),
            Some("Custom Field Settings can list at most 10000 fields, but lists 10001.")
        );
    }
}

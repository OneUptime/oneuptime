//! Hooks for `StatusPageSubscriberNotificationTemplate` and
//! `StatusPageSubscriberNotificationTemplateStatusPage` (Node's
//! `StatusPageSubscriberNotificationTemplateService`,
//! `StatusPageSubscriberNotificationTemplateStatusPageService` and
//! `SubscriberTemplateIncidentRecordAccess`).
//!
//! A custom subscriber notification template can place values from the team's incident records -
//! `{{incidentLabels}}` and any `{{incident.customFields.<key>}}` (or the older
//! `{{customFields.<key>}}`) - which the status page does not show, marked for subscribers or not.
//! Templates are written by the status page roles, which cannot read incidents, and the same roles
//! can add a Slack, Teams or webhook subscriber pointing at an address of their own. So a template
//! may place them only if whoever writes it may read them directly, for every incident of the
//! project: incidents, the column the value comes from (`Incident.customFields` or
//! `Incident.labels`) and, for custom fields, the field definitions - a grant limited to labels or
//! to owned incidents does not count, and a block on any of them refuses.
//!
//! - A template's create is checked for every such placeholder its body and subject hold.
//! - Its update for those it adds - a placeholder it held already was allowed when written, and a
//!   custom field written the other way is no addition - and for every one it will hold when the
//!   update points it somewhere else (another channel or event type).
//! - A link of a template to a status page, and a link moved to another template or page, for
//!   every one the template holds.
//!
//! OneUptime itself and master admins are not checked.

use async_trait::async_trait;
use ou_config::js::is_whitespace as is_js_space;
use ou_config::{TextRoom, MAX_FILLED_MB};
use ou_db_pg::metadata::{find_column, find_relation};
use ou_db_pg::relation_id::{is_present, read_consistent};
use ou_db_pg::{
    effective_column_permissions, effective_relation_permissions, operational_wildcard_for,
    CreateBy, DatabaseRequestType, DbError, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnUpdate, RbacEngine, UpdateBy,
};
use ou_schema_ir::{find_pg_table, permission_title, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// The templates' table.
pub const TEMPLATE_TABLE: &str = "StatusPageSubscriberNotificationTemplate";

/// The table linking templates to status pages.
pub const TEMPLATE_STATUS_PAGE_TABLE: &str = "StatusPageSubscriberNotificationTemplateStatusPage";

/// The placeholders that read the team's incident records beside the custom fields
/// (`INCIDENT_RECORD_VARIABLE_NAMES`).
pub const INCIDENT_RECORD_VARIABLE_NAMES: [&str; 1] = ["incidentLabels"];

/// Where a custom field's key sits among the template variables
/// (`CUSTOM_FIELD_TEMPLATE_VARIABLE_PREFIX`).
pub const CUSTOM_FIELD_TEMPLATE_VARIABLE_PREFIX: &str = "incident.customFields.";

/// The prefix custom field variables had before they were named after the incident
/// (`LEGACY_CUSTOM_FIELD_TEMPLATE_VARIABLE_PREFIX`).
pub const LEGACY_CUSTOM_FIELD_TEMPLATE_VARIABLE_PREFIX: &str = "customFields.";

/// The two names of a link's template, its id column first (`TEMPLATE_KEYS`).
const TEMPLATE_KEYS: [&str; 2] = [
    "statusPageSubscriberNotificationTemplateId",
    "statusPageSubscriberNotificationTemplate",
];

/// The two names of a link's status page (`STATUS_PAGE_KEYS`).
const STATUS_PAGE_KEYS: [&str; 2] = ["statusPageId", "statusPage"];

/// The key a custom field variable reaches, written either way, or `None` for a name that is no
/// custom field variable (`getCustomFieldVariableKeyFromTemplateVariableName`).
pub fn custom_field_key(name: &str) -> Option<&str> {
    [
        CUSTOM_FIELD_TEMPLATE_VARIABLE_PREFIX,
        LEGACY_CUSTOM_FIELD_TEMPLATE_VARIABLE_PREFIX,
    ]
    .iter()
    .find_map(|prefix| name.strip_prefix(prefix))
}

/// Whether a placeholder reads an incident custom field, by either prefix
/// (`isCustomFieldTemplateVariableName`).
pub fn is_custom_field_variable(name: &str) -> bool {
    custom_field_key(name).is_some()
}

/// A custom field variable written the older way, in the documented form, so the two spellings
/// of one field compare equal; any other name as it is
/// (`normalizeCustomFieldTemplateVariableName`).
pub fn normalize_custom_field_variable(name: &str) -> String {
    match custom_field_key(name) {
        Some(key) => format!("{CUSTOM_FIELD_TEMPLATE_VARIABLE_PREFIX}{key}"),
        None => name.to_string(),
    }
}

/// Whether `ch` is a character of a placeholder's name (`[\w.]`, as JavaScript reads `\w`).
fn is_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '.'
}

/// The placeholder whose `{{` starts `text`, with how long it is: `{{`, white space, a name,
/// white space, `}}` (`{{\s*([\w.]+)\s*}}`).
fn placeholder_at(text: &str) -> Option<(&str, usize)> {
    let rest = text.strip_prefix("{{")?;
    let after_space = rest.trim_start_matches(is_js_space);
    let name_end = after_space
        .char_indices()
        .find(|(_, ch)| !is_name_char(*ch))
        .map_or(after_space.len(), |(at, _)| at);
    if name_end == 0 {
        return None;
    }
    let name = &after_space[..name_end];
    let tail = after_space[name_end..].trim_start_matches(is_js_space);
    let closed = tail.strip_prefix("}}")?;
    Some((name, text.len() - closed.len()))
}

/// The names of the placeholders the templates hold, each once
/// (`SubscriberNotificationTemplateCompiler.getPlaceholderNames`): exactly those the compiler
/// fills, white space inside the braces allowed. Empty templates are skipped.
pub fn placeholder_names(texts: &[Option<&str>]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for text in texts.iter().flatten() {
        let mut at = 0;
        while let Some(found) = text[at..].find("{{") {
            let start = at + found;
            match placeholder_at(&text[start..]) {
                Some((name, length)) => {
                    names.insert(name.to_string());
                    at = start + length;
                }
                None => at = start + 1,
            }
        }
    }
    names
}

/// `template` with each placeholder [`placeholder_names`] reads replaced by what `render` answers
/// for its name, and left as written when it answers none
/// (`SubscriberNotificationTemplateCompiler.fillPlaceholders`). One pass, so a placeholder inside
/// a value is not filled. The senders fill the templates with this, so a template sends only what
/// [`assert_can_place`] was asked about when it was saved. A placeholder also stays when its value
/// would add more to the text than [`MAX_FILLED_MB`] leaves.
pub fn fill_placeholders(template: &str, render: impl Fn(&str) -> Option<String>) -> String {
    let room = TextRoom::of_megabytes(MAX_FILLED_MB);
    let mut filled = String::with_capacity(template.len());
    let mut at = 0;
    while let Some(found) = template[at..].find("{{") {
        let start = at + found;
        match placeholder_at(&template[start..]) {
            Some((name, length)) => {
                let end = start + length;
                filled.push_str(&template[at..start]);
                match render(name).filter(|value| room.take(value.len()).is_ok()) {
                    Some(value) => filled.push_str(&value),
                    None => filled.push_str(&template[start..end]),
                }
                at = end;
            }
            None => {
                filled.push_str(&template[at..=start]);
                at = start + 1;
            }
        }
    }
    filled.push_str(&template[at..]);
    if let Err(too_long) = room.check() {
        tracing::warn!(
            "Values were left out of a message to a status page's subscribers: with them it would be {too_long}"
        );
    }
    filled
}

/// The placeholders the texts hold that read the team's incident records, each once, sorted
/// (`SubscriberNotificationTemplateVariables.getIncidentRecordPlaceholders`).
pub fn incident_record_placeholders(texts: &[Option<&str>]) -> Vec<String> {
    placeholder_names(texts)
        .into_iter()
        .filter(|name| {
            INCIDENT_RECORD_VARIABLE_NAMES.contains(&name.as_str())
                || is_custom_field_variable(name)
        })
        .collect()
}

/// What a placement needs the writer to read (`AccessRequirement`).
struct Requirement {
    description: &'static str,
    permissions: Vec<&'static str>,
    wildcard: Option<&'static str>,
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_pg_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// A table's read, as the table check reads it: its list and its wildcard
/// (`getTableReadRequirement`).
fn table_read(description: &'static str, table: &'static PgTableDescriptor) -> Requirement {
    Requirement {
        description,
        permissions: RbacEngine::table_permissions(table, DatabaseRequestType::Read).to_vec(),
        wildcard: operational_wildcard_for(table, DatabaseRequestType::Read),
    }
}

/// A column's read, as the select check reads it: the column's own list, and the table's
/// wildcard when the column lets in everyone the table does (`getColumnReadRequirement`).
fn column_read(
    description: &'static str,
    table: &'static PgTableDescriptor,
    column: &str,
) -> Result<Requirement, DbError> {
    let permissions = if let Some(descriptor) = find_column(table, column) {
        effective_column_permissions(table, descriptor, DatabaseRequestType::Read)
    } else if let Some(relation) = find_relation(table, column) {
        effective_relation_permissions(table, relation, DatabaseRequestType::Read)
    } else {
        return Err(DbError::Database(format!(
            "{} has no column {column}.",
            table.table_name
        )));
    };
    let table_permissions = RbacEngine::table_permissions(table, DatabaseRequestType::Read);
    let covers_table = !table_permissions.is_empty()
        && table_permissions
            .iter()
            .all(|permission| permissions.contains(permission));
    let wildcard = covers_table
        .then(|| operational_wildcard_for(table, DatabaseRequestType::Read))
        .flatten();
    Ok(Requirement {
        description,
        permissions,
        wildcard,
    })
}

/// What these placeholders need (`getRequirements`): reading incidents, and the column each
/// reads - `Incident.labels` for `{{incidentLabels}}`; `Incident.customFields` and the field
/// definitions for a custom field, written either way.
fn requirements(placeholders: &[String]) -> Result<Vec<Requirement>, DbError> {
    let incidents = table("Incident")?;
    let mut requirements = vec![table_read("read incidents", incidents)];
    if placeholders
        .iter()
        .any(|name| is_custom_field_variable(name))
    {
        requirements.push(column_read(
            "read incident custom field values",
            incidents,
            "customFields",
        )?);
        requirements.push(table_read(
            "read incident custom fields",
            table("IncidentCustomField")?,
        ));
    }
    if placeholders
        .iter()
        .any(|name| !is_custom_field_variable(name))
    {
        requirements.push(column_read("read incident labels", incidents, "labels")?);
    }
    Ok(requirements)
}

/// Whether `props` holds one of `permissions`, or `wildcard`, for every incident of the project
/// (`CallerPermission.holdsAnyOf` with `projectWideOnly` and `labelledBlocksRefuse`): an allow
/// row reaching the whole project - not limited to labels or to owned records - and no block,
/// labelled or not, on any of them.
fn holds_for_every_incident(
    props: &InteractionProps,
    permissions: &[&str],
    wildcard: Option<&str>,
) -> bool {
    if permissions.is_empty() {
        return false;
    }
    let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
    // Every block refuses, with labels or without.
    let refuses = |permission: &str| {
        held.blocked.contains(permission) || held.blocked_for_some_labels.contains(permission)
    };
    if permissions.iter().any(|permission| refuses(permission)) {
        return false;
    }
    permissions
        .iter()
        .any(|permission| held.allowed_project_wide.contains(*permission))
        || wildcard.is_some_and(|wildcard| {
            held.allowed_project_wide.contains(wildcard) && !refuses(wildcard)
        })
}

/// Refuses a write that places `placeholders` unless `props` may read what they read, for every
/// incident of the project (`SubscriberTemplateIncidentRecordAccess.assertCanPlace`). Nothing for
/// none, nor for OneUptime and master admins.
pub fn assert_can_place(placeholders: &[String], props: &InteractionProps) -> Result<(), DbError> {
    if placeholders.is_empty() || props.is_root || props.is_master_admin {
        return Ok(());
    }
    for requirement in requirements(placeholders)? {
        if holds_for_every_incident(props, &requirement.permissions, requirement.wildcard) {
            continue;
        }
        let placed = placeholders
            .iter()
            .map(|name| format!("{{{{{name}}}}}"))
            .collect::<Vec<_>>()
            .join(", ");
        let titles = requirement
            .permissions
            .iter()
            .chain(requirement.wildcard.iter())
            .map(|permission| permission_title(permission).unwrap_or(permission))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(DbError::NotAuthorized(format!(
            "Placing {placed} in a subscriber notification template needs permission to {} for every incident in the project: these values come from your team's incident records, which the status page does not show. You need one of these permissions, not limited to some labels or to incidents you own: {titles}.",
            requirement.description
        )));
    }
    Ok(())
}

/// The text `data` holds in `column`, when it is text.
fn text_in<'a>(data: &'a Map<String, Value>, column: &str) -> Option<&'a str> {
    data.get(column).and_then(Value::as_str)
}

/// The incident record placeholders an update of templates must be allowed to place, across
/// every template it changes (`getIncidentRecordPlaceholdersToCheck`): those it writes into a
/// body or subject that the template did not hold before, and, when it changes where the
/// template is sent (its channel or event type), every one the template will hold once written.
/// The templates are read as OneUptime, from those the update writes, with the update held to
/// them.
async fn placeholders_to_check(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<Vec<String>, DbError> {
    if update_by.props.is_root || update_by.props.is_master_admin {
        return Ok(Vec::new());
    }
    let data = &update_by.data;
    let writes_body = data.contains_key("templateBody");
    let writes_subject = data.contains_key("emailSubject");
    let writes_target = data.contains_key("eventType") || data.contains_key("notificationMethod");
    if !writes_body && !writes_subject && !writes_target {
        return Ok(Vec::new());
    }
    // Anything but text places nothing: the column check refuses it anyway.
    let written_body = text_in(data, "templateBody").map(str::to_string);
    let written_subject = text_in(data, "emailSubject").map(str::to_string);
    let written_event_type = data.get("eventType").cloned();
    let written_method = data.get("notificationMethod").cloned();
    let written =
        incident_record_placeholders(&[written_body.as_deref(), written_subject.as_deref()]);
    if written.is_empty() && !writes_target {
        return Ok(Vec::new());
    }
    let select = Map::from_iter(
        [
            "templateBody",
            "emailSubject",
            "eventType",
            "notificationMethod",
        ]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true))),
    );
    let templates = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let mut added: BTreeSet<String> = BTreeSet::new();
    for template in &templates {
        let held_body = text_in(template, "templateBody");
        let held_subject = text_in(template, "emailSubject");
        // Only a real change: the edit form sends the channel and event type back as they were.
        let changes = |written: &Option<Value>, column: &str| {
            written
                .as_ref()
                .is_some_and(|written| Some(written) != template.get(column))
        };
        if changes(&written_event_type, "eventType")
            || changes(&written_method, "notificationMethod")
        {
            // Everything the template will hold goes to the new target.
            let body = if writes_body {
                written_body.as_deref()
            } else {
                held_body
            };
            let subject = if writes_subject {
                written_subject.as_deref()
            } else {
                held_subject
            };
            added.extend(incident_record_placeholders(&[body, subject]));
            continue;
        }
        // The same field written the other way is not an addition.
        let held: BTreeSet<String> = incident_record_placeholders(&[held_body, held_subject])
            .iter()
            .map(|name| normalize_custom_field_variable(name))
            .collect();
        added.extend(
            written
                .iter()
                .filter(|name| !held.contains(&normalize_custom_field_variable(name)))
                .cloned(),
        );
    }
    Ok(added.into_iter().collect())
}

/// The incident record placeholders the templates `template_ids` hold, in `project` when there
/// is one: what linking them to a status page places there (`getIncidentRecordPlaceholdersHeld`).
/// Read as OneUptime.
async fn placeholders_held(
    ctx: HookContext<'_>,
    template_ids: &[String],
    project: Option<String>,
) -> Result<Vec<String>, DbError> {
    if template_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": template_ids }),
    )]);
    if let Some(project) = project {
        query.insert("projectId".to_string(), Value::String(project));
    }
    let select = Map::from_iter(
        ["templateBody", "emailSubject"]
            .into_iter()
            .map(|column| (column.to_string(), Value::Bool(true))),
    );
    let templates = ctx
        .service
        .find_by(
            table(TEMPLATE_TABLE)?,
            query,
            Some(&select),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let mut held = BTreeSet::new();
    for template in &templates.rows {
        held.extend(incident_record_placeholders(&[
            text_in(template, "templateBody"),
            text_in(template, "emailSubject"),
        ]));
    }
    Ok(held.into_iter().collect())
}

/// The hooks of `StatusPageSubscriberNotificationTemplate`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubscriberTemplateHooks;

#[async_trait]
impl ModelHooks for SubscriberTemplateHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let placeholders = incident_record_placeholders(&[
            text_in(&create_by.data, "templateBody"),
            text_in(&create_by.data, "emailSubject"),
        ]);
        assert_can_place(&placeholders, &create_by.props)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let placeholders = placeholders_to_check(ctx, &mut update_by).await?;
        assert_can_place(&placeholders, &update_by.props)?;
        Ok(OnUpdate::new(update_by))
    }
}

/// The hooks of `StatusPageSubscriberNotificationTemplateStatusPage`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubscriberTemplateStatusPageHooks;

#[async_trait]
impl ModelHooks for SubscriberTemplateStatusPageHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let props = &create_by.props;
        if !props.is_root && !props.is_master_admin {
            // The template, under either of its names (the two must agree).
            let template = read_consistent(
                &create_by.data,
                &TEMPLATE_KEYS,
                "Subscriber Notification Template",
            )?;
            let project = props.normalized_tenant_id().or_else(|| {
                create_by
                    .data
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
            });
            let held =
                placeholders_held(ctx, &template.into_iter().collect::<Vec<_>>(), project).await?;
            assert_can_place(&held, props)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root || update_by.props.is_master_admin {
            return Ok(OnUpdate::new(update_by));
        }
        // The template and the page, each under either of its names.
        let written_template = read_consistent(
            &update_by.data,
            &TEMPLATE_KEYS,
            "Subscriber Notification Template",
        )?;
        let writes_status_page = is_present(&update_by.data, &STATUS_PAGE_KEYS);
        if written_template.is_none() && !writes_status_page {
            return Ok(OnUpdate::new(update_by));
        }
        let template_ids: Vec<String> = match written_template {
            Some(template) => vec![template],
            None => {
                // Moved to another page: the templates the links already point at.
                let select = Map::from_iter([(TEMPLATE_KEYS[0].to_string(), Value::Bool(true))]);
                ctx.service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?
                    .iter()
                    .filter_map(|link| {
                        link.get(TEMPLATE_KEYS[0])
                            .and_then(ou_db_pg::relation_id::read)
                    })
                    .collect()
            }
        };
        let held =
            placeholders_held(ctx, &template_ids, update_by.props.normalized_tenant_id()).await?;
        assert_can_place(&held, &update_by.props)?;
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Texts as a template may hold them: what Node's compiler fills, and what it leaves as
    /// written - names with a space, a hyphen or a letter of another script, nothing between the
    /// braces, braces that do not close.
    const TEXTS: [(&str, &str); 9] = [
        ("Hi {{incidentTitle}}", "Hi <incidentTitle>"),
        ("{{ incidentLabels\t}}!", "<incidentLabels>!"),
        ("{{{incidentLabels}}}", "{<incidentLabels>}"),
        (
            "{{incident.customFields.on_call}} é",
            "<incident.customFields.on_call> é",
        ),
        ("{{customFields.On Call}}", "{{customFields.On Call}}"),
        ("{{customFields.on-call}}", "{{customFields.on-call}}"),
        ("{{customFields.é}} {{note}}", "{{customFields.é}} <note>"),
        ("{{}} {{ }} {{note}", "{{}} {{ }} {{note}"),
        ("{{ {{note}} }}", "{{ <note> }}"),
    ];

    #[test]
    fn what_a_template_takes_of_its_values_has_a_limit() {
        let long = "x".repeat(1024 * 1024);
        let filled = |times: usize| {
            let filled = fill_placeholders(&"{{note}}".repeat(times), |_| Some(long.clone()));
            (filled.len() / long.len(), filled.ends_with("x{{note}}"))
        };
        assert_eq!(filled(16), (16, false));
        assert_eq!(filled(17), (16, true));
    }

    #[test]
    fn a_template_is_filled_where_its_placeholders_are_read() {
        for (text, filled) in TEXTS {
            let asked = RefCell::new(BTreeSet::new());
            assert_eq!(
                fill_placeholders(text, |name| {
                    asked.borrow_mut().insert(name.to_string());
                    Some(format!("<{name}>"))
                }),
                filled
            );
            // What the check reads is what is filled, no more and no less.
            assert_eq!(
                placeholder_names(&[Some(text)]),
                asked.into_inner(),
                "{text}"
            );
        }
    }

    #[test]
    fn a_placeholder_is_left_as_written_without_a_value_and_values_are_not_filled() {
        assert_eq!(
            fill_placeholders("{{ a }} {{b}}", |name| (name == "b")
                .then(|| "{{a}} $&".to_string())),
            "{{ a }} {{a}} $&"
        );
    }

    #[test]
    fn the_two_names_of_a_custom_field_are_one_placeholder() {
        assert_eq!(
            incident_record_placeholders(&[
                Some("{{customFields.impact}} {{incidentTitle}} {{incidentLabels}}"),
                None,
            ]),
            ["customFields.impact", "incidentLabels"]
        );
        assert_eq!(
            normalize_custom_field_variable("customFields.impact"),
            "incident.customFields.impact"
        );
        assert!(!is_custom_field_variable("incident.customField.impact"));
    }
}

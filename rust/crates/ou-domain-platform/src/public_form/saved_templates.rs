//! The templates a form is saved with (`FormService.assertValidTemplateAnswers`). A template
//! fills in only what a submission may answer, and asks a question its own way only where the
//! form can do without it: each is held to the questions as visitors will be asked them, with
//! the options they offer. What a template held before is not judged again, as every change
//! saves the whole list.

use super::builder::{build_public_form, read_form_templates};
use super::submission::pg_load_form_build_inputs;
use super::validation::{clean_scalar_answer, find_option, validate_one_answer};
use super::{BuiltPublicForm, ParsedFormTemplate, PublicFormField, PublicFormFieldOption};
use crate::state::FormRecord;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, UpdateBy,
};
use ou_model_hooks::form::{describe_form_template, FormTargetType};
use serde_json::{Map, Value};
use std::sync::Arc;

/// `MAX_LISTED_TEMPLATE_PROBLEMS`.
const MOST_PROBLEMS_LISTED: usize = 8;

/// A form as it will be once a write is through.
struct SavedForm<'a> {
    project_id: Option<String>,
    target: Option<&'a Value>,
    questions: Option<&'a Value>,
    templates: Option<&'a Value>,
    held_templates: Option<&'a Value>,
}

impl SavedForm<'_> {
    async fn check_templates(self, ctx: HookContext<'_>) -> Result<(), DbError> {
        let templates = read_form_templates(self.templates);
        let (false, Some(project_id), Some(pool)) = (
            templates.is_empty(),
            self.project_id,
            ctx.service.primary_pool(),
        ) else {
            return Ok(());
        };
        let target = self.target.and_then(Value::as_str);
        let target = target.and_then(FormTargetType::parse);
        let target = target.unwrap_or(FormTargetType::Incident);
        let form = FormRecord {
            project_id,
            target_type: target.as_str().to_string(),
            fields: self
                .questions
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            templates: self.templates.cloned(),
            ..FormRecord::default()
        };
        let inputs = pg_load_form_build_inputs(Some(pool), &form, None)
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;
        let asked = build_public_form(&form, &inputs, false);
        let held = read_form_templates(self.held_templates);

        let mut problems: Vec<String> = Vec::new();
        for (index, template) in templates.iter().enumerate() {
            let held = held.iter().find(|held| held.id == template.id);
            let name = describe_form_template(index, Some(&template.name));
            problems.extend(problems_of(template, &name, held, &asked, target));
        }
        if problems.is_empty() {
            return Ok(());
        }
        let more = problems.len().saturating_sub(MOST_PROBLEMS_LISTED);
        problems.truncate(MOST_PROBLEMS_LISTED);
        let mut refusal = problems.join(" ");
        if more > 0 {
            let problems = if more == 1 { "problem" } else { "problems" };
            refusal.push_str(&format!(" And {more} more {problems}."));
        }
        Err(DbError::BadData(refusal))
    }
}

/// What a template says that the form cannot do, of what it did not say before.
fn problems_of(
    template: &ParsedFormTemplate,
    name: &str,
    held: Option<&ParsedFormTemplate>,
    form: &BuiltPublicForm,
    target: FormTargetType,
) -> Vec<String> {
    let question = |id: &String| form.all_fields.iter().find(|question| question.id == *id);
    let mut problems = Vec::new();
    for (id, answer) in &template.answers {
        let before = held.and_then(|held| held.answers.get(id));
        if before == Some(answer) {
            continue;
        }
        let Some(question) = question(id) else {
            problems.push(format!(
                "{name} answers a question the form does not ask ({id})."
            ));
            continue;
        };
        if question.is_file_field {
            problems.push(format!(
                "{name}: {} takes files, which whoever fills the form in chooses. A template cannot answer it.",
                question.label
            ));
            continue;
        }
        let mut errors = Vec::new();
        validate_one_answer(&to_answer(question, before), answer, &mut errors);
        if !errors.is_empty() {
            problems.push(format!("{name}: {}", errors.join(" ")));
        }
    }
    for (id, setting) in &template.field_settings {
        if held.and_then(|held| held.field_settings.get(id)) == Some(setting) {
            continue;
        }
        let Some(question) = question(id) else {
            problems.push(format!(
                "{name} has a setting for a question the form does not ask ({id})."
            ));
            continue;
        };
        if form.locked_field_ids.contains(id) && setting != "Required" {
            let asked = if setting == "Hidden" {
                "hidden"
            } else {
                "optional"
            };
            problems.push(format!(
                "{name}: {} cannot be {asked}: {} cannot be created without it.",
                question.label,
                target.noun_with_article()
            ));
        }
    }
    problems
}

/// The question as a template may answer it: not required, and with every choice the template's
/// answer held `before`, one deleted since among them (`withHeldChoices`).
fn to_answer(question: &PublicFormField, before: Option<&Value>) -> PublicFormField {
    let mut question = question.clone();
    question.is_required = false;
    if question.field_type == "MultiSelectDropdown" {
        let held = before.and_then(Value::as_array).into_iter().flatten();
        for value in held.filter_map(Value::as_str).map(clean_scalar_answer) {
            if !value.is_empty() && find_option(&question, &Value::from(value.as_str())).is_none() {
                question
                    .options
                    .get_or_insert_default()
                    .push(PublicFormFieldOption {
                        label: value.clone(),
                        value,
                        color: None,
                    });
            }
        }
    }
    question
}

#[derive(Debug, Default)]
struct FormTemplateHooks;

#[async_trait]
impl ModelHooks for FormTemplateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let form = SavedForm {
            project_id: create_by
                .props
                .normalized_tenant_id()
                .or_else(|| data.get("projectId").and_then(relation_id::read)),
            target: data.get("targetType"),
            questions: data.get("fields"),
            templates: data.get("templates"),
            held_templates: None,
        };
        form.check_templates(ctx).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if read_form_templates(update_by.data.get("templates")).is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let select = ["_id", "projectId", "targetType", "fields", "templates"];
        let select = select.map(|column| (column.to_string(), Value::Bool(true)));
        let forms = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &Map::from_iter(select))
            .await?;
        let props = &update_by.props;
        let held_to = (!props.is_root && !props.is_master_admin)
            .then(|| props.normalized_tenant_id())
            .flatten();
        for form in &forms {
            let written = |column: &str| update_by.data.get(column).or_else(|| form.get(column));
            let form = SavedForm {
                project_id: held_to
                    .clone()
                    .or_else(|| form.get("projectId").and_then(relation_id::read)),
                target: written("targetType"),
                questions: written("fields"),
                templates: update_by.data.get("templates"),
                held_templates: form.get("templates"),
            };
            form.check_templates(ctx).await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers what a form's templates are held to as it is saved, after the form's own checks.
pub fn register_form_template_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register_additional("Form", Arc::new(FormTemplateHooks))
}

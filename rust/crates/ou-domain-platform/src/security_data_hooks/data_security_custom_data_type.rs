//! `DataSecurityCustomDataTypeService`'s create and update hooks (Node's
//! `DataSecurityCustomDataTypeService.ts` at `9d77202ce4e`): a project's own data types. Each
//! is checked as it is saved the way the scanner will read it - a category and sensitivity it
//! can carry, a checksum the scanner knows, and a pattern that compiles, runs in linear time
//! and matches no empty text ([`check_scrub_rule_custom_regex`]), or no pattern at all, with
//! field names to be found by. A change rescans nothing by itself, but the stores' sensitivity
//! is evaluated again with it.

use super::common::{id_of, select, SecurityDataHookDeps};
use super::data_rows::project_ids_of;
use super::data_security_jobs::{queue_data_security_evaluation, queue_data_security_evaluations};
use super::data_security_residency_rule::is_data_category;
use super::linear_pattern::{
    check_scrub_rule_custom_regex, describe_pattern_problem_reason, PatternCheck,
};
use crate::data_observability::js::js_trim;
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

/// The most keywords and field names one type carries (`MAX_CUSTOM_DATA_TYPE_WORDS`).
pub const MAX_CUSTOM_DATA_TYPE_WORDS: usize = 50;

/// The sensitivities a data type may carry (`ALL_DATA_SENSITIVITIES`).
pub const DATA_SENSITIVITIES: [&str; 4] = ["Restricted", "Confidential", "Internal", "Public"];

/// The checksums the scanner knows (`ALL_CUSTOM_DATA_TYPE_VALIDATORS`).
pub const CUSTOM_DATA_TYPE_VALIDATORS: [&str; 4] = ["None", "Luhn", "Mod97", "Verhoeff"];

/// `describeProblem`: what stops a pattern from being saved, for the person who wrote it.
pub fn describe_problem(check: &PatternCheck) -> String {
    match check {
        PatternCheck::Missing => {
            "Enter a pattern, or field names the data type is found by.".to_string()
        }
        PatternCheck::Invalid(reason) => {
            let reason = if reason.is_empty() {
                "it does not compile"
            } else {
                reason
            };
            format!("The pattern is not a valid regular expression: {reason}.")
        }
        PatternCheck::CannotRun(reason) => {
            // Each reason is a sentence of its own, full stop included.
            format!("This pattern {}", describe_pattern_problem_reason(*reason))
        }
        PatternCheck::MatchesEmptyText => "The pattern matches empty text, so it would match everywhere. Make every part of it match at least one character.".to_string(),
    }
}

/// `readWords`: none, or a list of words - each trimmed and lower-cased, the empty ones left
/// out - of at most [`MAX_CUSTOM_DATA_TYPE_WORDS`], each once.
pub fn read_words(value: Option<&Value>, what: &str) -> Result<Vec<String>, DbError> {
    let words = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(words)) if words.iter().all(Value::is_string) => words,
        Some(_) => return Err(DbError::BadData(format!("{what} must be a list of words."))),
    };
    let words: Vec<String> = words
        .iter()
        .filter_map(Value::as_str)
        .map(|word| js_trim(word).to_lowercase())
        .filter(|word| !word.is_empty())
        .collect();
    if words.len() > MAX_CUSTOM_DATA_TYPE_WORDS {
        return Err(DbError::BadData(format!(
            "{what} can hold at most {MAX_CUSTOM_DATA_TYPE_WORDS} entries."
        )));
    }
    let mut seen = HashSet::new();
    Ok(words
        .into_iter()
        .filter(|word| seen.insert(word.clone()))
        .collect())
}

fn strings(values: Vec<String>) -> Value {
    Value::Array(values.into_iter().map(Value::String).collect())
}

/// `validate`: a data type's name, category, sensitivity, checksum, keywords and field names,
/// those a create always sets and an update sets when it writes them; its name, keywords and
/// field names stored tidied.
fn validate(data: &mut PgRow, is_create: bool) -> Result<(), DbError> {
    if is_create || data.contains_key("name") {
        let name = data
            .get("name")
            .and_then(Value::as_str)
            .map(js_trim)
            .unwrap_or_default()
            .to_string();
        if name.is_empty() {
            return Err(DbError::BadData("Give the data type a name.".to_string()));
        }
        data.insert("name".to_string(), Value::String(name));
    }
    if (is_create || data.contains_key("category"))
        && !data.get("category").is_some_and(is_data_category)
    {
        return Err(DbError::BadData(
            "Choose the data type's category.".to_string(),
        ));
    }
    let is_sensitivity = |value: &Value| {
        value
            .as_str()
            .is_some_and(|sensitivity| DATA_SENSITIVITIES.contains(&sensitivity))
    };
    if (is_create || data.contains_key("sensitivity"))
        && !data.get("sensitivity").is_some_and(is_sensitivity)
    {
        return Err(DbError::BadData(
            "Choose a sensitivity: Restricted, Confidential, Internal or Public.".to_string(),
        ));
    }
    let is_validator = |value: &Value| {
        value
            .as_str()
            .is_some_and(|validator| CUSTOM_DATA_TYPE_VALIDATORS.contains(&validator))
    };
    if data
        .get("validator")
        .is_some_and(|value| !is_validator(value))
    {
        return Err(DbError::BadData(
            "Choose a checksum: None, Luhn, Mod97 or Verhoeff.".to_string(),
        ));
    }
    if data.contains_key("keywords") {
        let keywords = read_words(data.get("keywords"), "Keywords")?;
        data.insert("keywords".to_string(), strings(keywords));
    }
    if data.contains_key("nameHints") {
        let hints = read_words(data.get("nameHints"), "Field names")?;
        data.insert("nameHints".to_string(), strings(hints));
    }
    Ok(())
}

/// `checkPattern` (`checkCustomDataType`): a type with no pattern is allowed only when it has
/// field names to be found by; any other is checked as a scrub rule's custom pattern is.
fn check_pattern(pattern: Option<&Value>, name_hints: Option<&Value>) -> Result<(), DbError> {
    let pattern = pattern.and_then(Value::as_str);
    let has_pattern = pattern.is_some_and(|pattern| !js_trim(pattern).is_empty());
    let has_hints = name_hints
        .and_then(Value::as_array)
        .is_some_and(|hints| !hints.is_empty());
    if !has_pattern && has_hints {
        return Ok(());
    }
    match check_scrub_rule_custom_regex(pattern) {
        Some(check) => Err(DbError::BadData(describe_problem(&check))),
        None => Ok(()),
    }
}

/// The projects the rows an update writes are in, read before it.
struct ProjectsOfRows(Vec<String>);

/// `DataSecurityCustomDataTypeService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataSecurityCustomDataTypeHooks {
    deps: SecurityDataHookDeps,
}

impl DataSecurityCustomDataTypeHooks {
    /// The hooks, queueing evaluations on the worker queue in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for DataSecurityCustomDataTypeHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate(&mut create_by.data, true)?;
        check_pattern(
            create_by.data.get("pattern"),
            create_by.data.get("nameHints"),
        )?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) = id_of(&created, "projectId") {
            queue_data_security_evaluation(self.deps.postgres.as_ref(), &project_id).await;
        }
        Ok(created)
    }

    /// The fields an update writes checked; its pattern, field names or checksum changed,
    /// each type it writes checked with them over what it holds.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate(&mut update_by.data, false)?;
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "projectId", "pattern", "nameHints", "validator"]),
            )
            .await?;
        let data = &update_by.data;
        if ["pattern", "nameHints", "validator"]
            .iter()
            .any(|field| data.contains_key(*field))
        {
            for row in &rows {
                let field = |name: &str| data.get(name).or_else(|| row.get(name));
                check_pattern(field("pattern"), field("nameHints"))?;
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ProjectsOfRows(project_ids_of(&rows))),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(ProjectsOfRows(project_ids)) = on_update.carry_forward.take::<ProjectsOfRows>()
        {
            queue_data_security_evaluations(
                self.deps.postgres.as_ref(),
                project_ids.iter().map(String::as_str),
            )
            .await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_data_hooks::linear_pattern::PatternProblemReason;
    use serde_json::{json, Map};

    fn refusal(result: Result<(), DbError>) -> String {
        match result {
            Err(DbError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_problem_reads_as_the_dashboard_shows_it() {
        assert_eq!(
            describe_problem(&PatternCheck::Invalid(String::new())),
            "The pattern is not a valid regular expression: it does not compile."
        );
        assert_eq!(
            describe_problem(&PatternCheck::Invalid("Unterminated group".to_string())),
            "The pattern is not a valid regular expression: Unterminated group."
        );
        assert_eq!(
            describe_problem(&PatternCheck::CannotRun(PatternProblemReason::TooLarge)),
            "This pattern is too large to run. Shorten it, or repeat its parts fewer times."
        );
    }

    #[test]
    fn words_are_tidied_and_held_to_fifty() {
        assert_eq!(
            read_words(
                Some(&json!([" Employee ", "employee", "", "ID"])),
                "Keywords"
            )
            .ok(),
            Some(vec!["employee".to_string(), "id".to_string()])
        );
        assert_eq!(read_words(None, "Keywords").ok(), Some(Vec::new()));
        assert!(matches!(
            read_words(Some(&json!(["a", 1])), "Field names"),
            Err(DbError::BadData(message)) if message == "Field names must be a list of words."
        ));
        let many: Vec<Value> = (0..51).map(|i| json!(format!("w{i}"))).collect();
        assert!(matches!(
            read_words(Some(&Value::Array(many)), "Keywords"),
            Err(DbError::BadData(message)) if message == "Keywords can hold at most 50 entries."
        ));
    }

    #[test]
    fn a_type_names_what_the_scanner_can_carry() {
        let valid = json!({"name": " Employee ID ", "category": "Contact and identity", "sensitivity": "Internal", "validator": "Luhn"});
        let mut data: Map<String, Value> = valid.as_object().cloned().unwrap_or_default();
        assert!(validate(&mut data, true).is_ok());
        assert_eq!(data["name"], json!("Employee ID"));
        for (field, value, expected) in [
            ("name", json!(" "), "Give the data type a name."),
            (
                "category",
                json!("Medical"),
                "Choose the data type's category.",
            ),
            (
                "sensitivity",
                json!("Secret"),
                "Choose a sensitivity: Restricted, Confidential, Internal or Public.",
            ),
            (
                "validator",
                json!("Crc32"),
                "Choose a checksum: None, Luhn, Mod97 or Verhoeff.",
            ),
        ] {
            let mut data: Map<String, Value> = valid.as_object().cloned().unwrap_or_default();
            data.insert(field.to_string(), value);
            assert_eq!(refusal(validate(&mut data, true)), expected, "{field}");
        }
        // An update is checked on what it writes.
        assert!(validate(&mut Map::new(), false).is_ok());
    }

    #[test]
    fn a_type_without_a_pattern_is_found_by_its_field_names() {
        assert!(check_pattern(None, Some(&json!(["employee_id"]))).is_ok());
        assert_eq!(
            refusal(check_pattern(None, Some(&json!([])))),
            "Enter a pattern, or field names the data type is found by."
        );
        assert_eq!(
            refusal(check_pattern(Some(&json!("\\d*")), None)),
            "The pattern matches empty text, so it would match everywhere. Make every part of it match at least one character."
        );
        assert!(check_pattern(Some(&json!("EMP-\\d{6}")), None).is_ok());
    }
}

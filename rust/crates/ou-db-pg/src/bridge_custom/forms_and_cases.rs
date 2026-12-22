//! Historical TypeORM migration handlers for incident custom field variable
//! keys, legacy incident forms, and security case legacy value references.

use crate::schema_migrations::MigrationAttemptError;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Row, Transaction};
use std::collections::{BTreeSet, HashMap, HashSet};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

const CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH: usize = 64;
const CUSTOM_FIELD_VARIABLE_KEY_FALLBACK: &str = "field";
const CUSTOM_FIELD_BACKFILL_BATCH_SIZE: usize = 500;
const FORM_FIELD_LABEL_MAX_LENGTH: usize = 200;
const FORM_FIELD_HELP_TEXT_MAX_LENGTH: usize = 1000;

// ============================================================================
// 4. AddIncidentCustomFieldCreateAndNotificationSettings1795800000000
// ============================================================================

fn transliterate_special_letter(ch: char) -> Option<&'static str> {
    match ch {
        'ß' | 'ẞ' => Some("ss"),
        'æ' | 'Æ' => Some("ae"),
        'œ' | 'Œ' => Some("oe"),
        'ø' | 'Ø' => Some("o"),
        'đ' | 'Đ' | 'ð' | 'Ð' => Some("d"),
        'þ' | 'Þ' => Some("th"),
        'ł' | 'Ł' => Some("l"),
        'ı' => Some("i"),
        'ħ' | 'Ħ' => Some("h"),
        'ŧ' | 'Ŧ' => Some("t"),
        'ŋ' | 'Ŋ' => Some("ng"),
        'ĸ' => Some("k"),
        _ => None,
    }
}

pub(crate) fn transliterate_to_ascii(text: &str) -> String {
    let mut expanded = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(rep) = transliterate_special_letter(ch) {
            expanded.push_str(rep);
        } else {
            expanded.push(ch);
        }
    }
    expanded
        .nfkd()
        .filter(|ch| !is_combining_mark(*ch))
        .collect()
}

fn trim_key_to_length(key: &str, max_len: usize) -> String {
    let cut: String = key.chars().take(max_len).collect();
    cut.trim_end_matches('_').to_string()
}

pub(crate) fn make_custom_field_variable_key_base(name: &str) -> String {
    let ascii = transliterate_to_ascii(name);
    let mut words = String::with_capacity(ascii.len());
    let mut prev_sep = true;
    for ch in ascii.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            words.push(lower);
            prev_sep = false;
        } else if !prev_sep {
            words.push('_');
            prev_sep = true;
        }
    }
    let words = words.trim_matches('_');
    let trimmed = trim_key_to_length(words, CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH);
    if trimmed.is_empty() {
        CUSTOM_FIELD_VARIABLE_KEY_FALLBACK.to_string()
    } else {
        trimmed
    }
}

pub(crate) fn generate_custom_field_variable_key(name: &str, taken: &HashSet<String>) -> String {
    let base = make_custom_field_variable_key_base(name);
    if !taken.contains(&base) {
        return base;
    }
    for suffix in 2..=(taken.len() + 2) {
        let ending = format!("_{suffix}");
        let max_prefix = CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH.saturating_sub(ending.len());
        let candidate = format!("{}{}", trim_key_to_length(&base, max_prefix), ending);
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    format!(
        "{CUSTOM_FIELD_VARIABLE_KEY_FALLBACK}_{}",
        taken.len().saturating_add(2)
    )
}

/// Backfills missing `"IncidentCustomField"."variableKey"` values directly on a
/// live [`sqlx::PgPool`] (used by both the historical schema migration
/// `AddIncidentCustomFieldCreateAndNotificationSettings1795800000000` and the
/// pre-17.0.0 data migration `BackfillIncidentCustomFieldVariableKeys`).
pub async fn backfill_incident_custom_field_variable_keys_on_pool(
    pool: &sqlx::PgPool,
    migration: &str,
) -> Result<(), crate::PgError> {
    let mut tx = pool.begin().await?;
    backfill_incident_custom_field_variable_keys(&mut tx, migration)
        .await
        .map_err(|err| err.error)?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn backfill_incident_custom_field_variable_keys(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let rows: Vec<(Uuid, Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "name", "variableKey"
             FROM "IncidentCustomField"
         ORDER BY "projectId" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let mut taken_by_project: HashMap<Uuid, HashSet<String>> = HashMap::new();
    for (_, project_id, _, variable_key) in &rows {
        let entry = taken_by_project.entry(*project_id).or_default();
        if let Some(key) = variable_key.as_deref().filter(|k| !k.is_empty()) {
            entry.insert(key.to_string());
        }
    }

    let mut assignments: Vec<(Uuid, String)> = Vec::new();
    for (id, project_id, name, variable_key) in rows {
        if variable_key.as_deref().is_some_and(|k| !k.is_empty()) {
            continue;
        }
        let taken = taken_by_project.entry(project_id).or_default();
        let generated = generate_custom_field_variable_key(name.as_deref().unwrap_or(""), taken);
        taken.insert(generated.clone());
        assignments.push((id, generated));
    }

    let update_sql = r#"UPDATE "IncidentCustomField" AS "field"
        SET "variableKey" = "keys"."variableKey"
       FROM UNNEST($1::uuid[], $2::varchar[]) AS "keys"("_id", "variableKey")
      WHERE "field"."_id" = "keys"."_id" AND "field"."variableKey" IS NULL"#;

    for chunk in assignments.chunks(CUSTOM_FIELD_BACKFILL_BATCH_SIZE) {
        let ids: Vec<Uuid> = chunk.iter().map(|(id, _)| *id).collect();
        let keys: Vec<&str> = chunk.iter().map(|(_, k)| k.as_str()).collect();
        sqlx::query(update_sql)
            .bind(&ids)
            .bind(&keys)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, update_sql, err))?;
    }

    Ok(())
}

// ============================================================================
// 5. MigrateIncidentFormsToForms1797400000000
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct LegacyIncidentFormInput {
    pub description_setting: Option<String>,
    pub allow_reporter_to_choose_severity: bool,
    pub incident_severity_id: Option<Uuid>,
    pub incident_template_id: Option<Uuid>,
    pub custom_field_settings: Option<serde_json::Value>,
    pub is_reporter_details_required: Option<bool>,
}

#[derive(Debug, Clone)]
pub(crate) struct LegacyIncidentCustomFieldInput {
    pub id: Uuid,
    pub name: Option<String>,
    pub description: Option<String>,
    pub variable_key: Option<String>,
    pub sort_order: Option<i32>,
}

fn read_custom_field_settings(
    value: Option<&serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let Some(val) = value else {
        return serde_json::Map::new();
    };
    match val {
        serde_json::Value::Object(map) => map.clone(),
        serde_json::Value::String(text) => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|parsed| parsed.as_object().cloned())
            .unwrap_or_default(),
        _ => serde_json::Map::new(),
    }
}

pub(crate) fn convert_legacy_incident_form<F>(
    form: &LegacyIncidentFormInput,
    custom_fields: &[LegacyIncidentCustomFieldInput],
    mut generate_id: F,
) -> (serde_json::Value, serde_json::Value)
where
    F: FnMut() -> String,
{
    let mut fields: Vec<serde_json::Value> = Vec::new();

    // 1. Title — always asked, required.
    fields.push(serde_json::json!({
        "id": generate_id(),
        "source": "TargetField",
        "label": "Title",
        "helpText": "A short summary of what is wrong.",
        "isRequired": true,
        "targetField": "title",
    }));

    // 2. Description — unless Hidden.
    if form.description_setting.as_deref() != Some("Hidden") {
        fields.push(serde_json::json!({
            "id": generate_id(),
            "source": "TargetField",
            "label": "Description",
            "helpText": "What happened, who is affected and what you have tried.",
            "isRequired": form.description_setting.as_deref() == Some("Required"),
            "targetField": "description",
        }));
    }

    // 3. Severity — when reporter could choose one.
    if form.allow_reporter_to_choose_severity {
        fields.push(serde_json::json!({
            "id": generate_id(),
            "source": "TargetField",
            "label": "Severity",
            "isRequired": false,
            "targetField": "incidentSeverityId",
        }));
    }

    // 4. Custom fields listed as Required or Optional, ordered by (sortOrder, _id).
    let settings = read_custom_field_settings(form.custom_field_settings.as_ref());
    let mut asked: Vec<(&LegacyIncidentCustomFieldInput, bool)> = custom_fields
        .iter()
        .filter_map(|cf| {
            let key = cf.variable_key.as_deref()?;
            let name = cf.name.as_deref().filter(|n| !n.is_empty())?;
            let _ = name;
            let setting = settings.get(key)?.as_str()?;
            if setting == "Required" || setting == "Optional" {
                Some((cf, setting == "Required"))
            } else {
                None
            }
        })
        .collect();

    asked.sort_by(|(a, _), (b, _)| {
        let ord_a = a.sort_order.map(i64::from).unwrap_or(i64::MAX);
        let ord_b = b.sort_order.map(i64::from).unwrap_or(i64::MAX);
        ord_a
            .cmp(&ord_b)
            .then_with(|| a.id.to_string().cmp(&b.id.to_string()))
    });

    for (cf, is_required) in asked {
        let label: String = cf
            .name
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(FORM_FIELD_LABEL_MAX_LENGTH)
            .collect();
        let mut obj = serde_json::Map::new();
        obj.insert("id".to_string(), serde_json::Value::String(generate_id()));
        obj.insert(
            "source".to_string(),
            serde_json::Value::String("TargetCustomField".to_string()),
        );
        obj.insert("label".to_string(), serde_json::Value::String(label));
        obj.insert(
            "isRequired".to_string(),
            serde_json::Value::Bool(is_required),
        );
        obj.insert(
            "customFieldId".to_string(),
            serde_json::Value::String(cf.id.to_string().to_lowercase()),
        );
        if let Some(desc) = cf
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            let help: String = desc.chars().take(FORM_FIELD_HELP_TEXT_MAX_LENGTH).collect();
            obj.insert("helpText".to_string(), serde_json::Value::String(help));
        }
        fields.push(serde_json::Value::Object(obj));
    }

    // 5. Submitter Name & Email.
    let reporter_required = form.is_reporter_details_required != Some(false);
    fields.push(serde_json::json!({
        "id": generate_id(),
        "source": "Submitter",
        "label": "Your Name",
        "isRequired": reporter_required,
        "submitterField": "Name",
    }));
    fields.push(serde_json::json!({
        "id": generate_id(),
        "source": "Submitter",
        "label": "Your Email",
        "isRequired": reporter_required,
        "submitterField": "Email",
    }));

    // On Submit targetSettings.
    let mut target_settings = serde_json::Map::new();
    if let Some(sev_id) = form.incident_severity_id {
        target_settings.insert(
            "incidentSeverityId".to_string(),
            serde_json::Value::String(sev_id.to_string().to_lowercase()),
        );
    }
    if let Some(tpl_id) = form.incident_template_id {
        target_settings.insert(
            "incidentTemplateId".to_string(),
            serde_json::Value::String(tpl_id.to_string().to_lowercase()),
        );
    }

    (
        serde_json::Value::Array(fields),
        serde_json::Value::Object(target_settings),
    )
}

pub(crate) async fn convert_legacy_incident_forms(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "createdAt", "updatedAt", "version", "projectId", "name",
                  "description", "isEnabled", "shareKey", "incidentSeverityId",
                  "allowReporterToChooseSeverity", "incidentTemplateId",
                  "descriptionSetting", "customFieldSettings",
                  "isReporterDetailsRequired", "successMessage", "ipWhitelist",
                  "createdByUserId"
             FROM "IncidentForm""#,
    )
    .fetch_all(&mut **tx)
    .await?;

    if rows.is_empty() {
        return Ok(());
    }

    let mut project_ids_set = BTreeSet::new();
    for row in &rows {
        let project_id: Uuid = row.try_get("projectId")?;
        project_ids_set.insert(project_id);
    }
    let project_ids: Vec<Uuid> = project_ids_set.into_iter().collect();

    let cf_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "description", "variableKey", "sortOrder"
             FROM "IncidentCustomField"
            WHERE "projectId" = ANY($1::uuid[])"#,
    )
    .bind(&project_ids)
    .fetch_all(&mut **tx)
    .await?;

    let mut custom_fields_by_project: HashMap<Uuid, Vec<LegacyIncidentCustomFieldInput>> =
        HashMap::new();
    for row in cf_rows {
        let project_id: Uuid = row.try_get("projectId")?;
        custom_fields_by_project
            .entry(project_id)
            .or_default()
            .push(LegacyIncidentCustomFieldInput {
                id: row.try_get("_id")?,
                name: row.try_get("name")?,
                description: row.try_get("description")?,
                variable_key: row.try_get("variableKey")?,
                sort_order: row.try_get("sortOrder")?,
            });
    }

    let insert_sql = r#"INSERT INTO "Form" (
            "_id", "createdAt", "updatedAt", "version", "projectId", "name",
            "description", "isEnabled", "shareKey", "targetType", "fields",
            "targetSettings", "successMessage", "ipWhitelist", "createdByUserId"
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'Incident', $10::jsonb, $11::jsonb, $12, $13, $14)"#;

    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let created_at: DateTime<Utc> = row.try_get("createdAt")?;
        let updated_at: DateTime<Utc> = row.try_get("updatedAt")?;
        let version: i32 = row.try_get("version")?;
        let project_id: Uuid = row.try_get("projectId")?;
        let name: String = row.try_get("name")?;
        let description: Option<String> = row.try_get("description")?;
        let is_enabled: bool = row.try_get("isEnabled")?;
        let share_key: Uuid = row.try_get("shareKey")?;
        let incident_severity_id: Option<Uuid> = row.try_get("incidentSeverityId")?;
        let allow_sev: Option<bool> = row.try_get("allowReporterToChooseSeverity")?;
        let incident_template_id: Option<Uuid> = row.try_get("incidentTemplateId")?;
        let description_setting: Option<String> = row.try_get("descriptionSetting")?;
        let custom_field_settings: Option<serde_json::Value> =
            row.try_get("customFieldSettings")?;
        let is_reporter_details_required: Option<bool> =
            row.try_get("isReporterDetailsRequired")?;
        let success_message: Option<String> = row.try_get("successMessage")?;
        let ip_whitelist: Option<String> = row.try_get("ipWhitelist")?;
        let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId")?;

        let form_input = LegacyIncidentFormInput {
            description_setting,
            allow_reporter_to_choose_severity: allow_sev.unwrap_or(false),
            incident_severity_id,
            incident_template_id,
            custom_field_settings,
            is_reporter_details_required,
        };
        let project_cfs = custom_fields_by_project
            .get(&project_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (fields_json, target_settings_json) =
            convert_legacy_incident_form(&form_input, project_cfs, || Uuid::new_v4().to_string());

        sqlx::query(insert_sql)
            .bind(id)
            .bind(created_at)
            .bind(updated_at)
            .bind(version)
            .bind(project_id)
            .bind(&name)
            .bind(&description)
            .bind(is_enabled)
            .bind(share_key)
            .bind(sqlx::types::Json(&fields_json))
            .bind(sqlx::types::Json(&target_settings_json))
            .bind(&success_message)
            .bind(&ip_whitelist)
            .bind(created_by_user_id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, insert_sql, err))?;
    }

    Ok(())
}

// ============================================================================
// 7. AddSecurityCasePrioritiesAndStatuses1807200000000 — JSON value conversion
// ============================================================================

#[derive(Debug, Clone, Default)]
pub(crate) struct SecurityCaseLegacyValueIds {
    pub priorities: HashMap<String, String>,
    pub statuses: HashMap<String, String>,
}

pub(crate) fn convert_playbook_steps(
    steps: &serde_json::Value,
    ids: &SecurityCaseLegacyValueIds,
) -> (serde_json::Value, bool) {
    let Some(arr) = steps.as_array() else {
        return (steps.clone(), false);
    };
    let mut changed = false;
    let mut out = Vec::with_capacity(arr.len());
    for step in arr {
        let Some(step_obj) = step.as_object() else {
            out.push(step.clone());
            continue;
        };
        let Some(cfg_obj) = step_obj
            .get("config")
            .and_then(serde_json::Value::as_object)
        else {
            out.push(step.clone());
            continue;
        };
        let action = step_obj.get("action").and_then(serde_json::Value::as_str);
        let mut config = cfg_obj.clone();
        let mut step_changed = false;

        if action == Some("Set Case Priority") && config.contains_key("priority") {
            let mapped = config
                .remove("priority")
                .and_then(|v| v.as_str().and_then(|s| ids.priorities.get(s)).cloned());
            if let Some(id) = mapped {
                config.insert("priorityId".to_string(), serde_json::Value::String(id));
            }
            step_changed = true;
        }
        if action == Some("Set Case Status") && config.contains_key("status") {
            let mapped = config
                .remove("status")
                .and_then(|v| v.as_str().and_then(|s| ids.statuses.get(s)).cloned());
            if let Some(id) = mapped {
                config.insert("statusId".to_string(), serde_json::Value::String(id));
            }
            step_changed = true;
        }
        if action == Some("Check Threat Intel") && config.contains_key("raisePriorityTo") {
            let mapped = config
                .remove("raisePriorityTo")
                .and_then(|v| v.as_str().and_then(|s| ids.priorities.get(s)).cloned());
            if let Some(id) = mapped {
                config.insert(
                    "raisePriorityToId".to_string(),
                    serde_json::Value::String(id),
                );
            }
            step_changed = true;
        }

        if step_changed {
            changed = true;
            let mut updated_step = step_obj.clone();
            updated_step.insert("config".to_string(), serde_json::Value::Object(config));
            out.push(serde_json::Value::Object(updated_step));
        } else {
            out.push(step.clone());
        }
    }
    if changed {
        (serde_json::Value::Array(out), true)
    } else {
        (steps.clone(), false)
    }
}

pub(crate) fn convert_notification_rule(
    rule: &serde_json::Value,
    ids: &SecurityCaseLegacyValueIds,
) -> (serde_json::Value, bool) {
    let Some(rule_obj) = rule.as_object() else {
        return (rule.clone(), false);
    };
    let Some(filters) = rule_obj
        .get("filters")
        .and_then(serde_json::Value::as_array)
    else {
        return (rule.clone(), false);
    };
    let mut changed = false;
    let mut out_filters = Vec::with_capacity(filters.len());
    for filter in filters {
        let Some(f_obj) = filter.as_object() else {
            out_filters.push(filter.clone());
            continue;
        };
        let map = match f_obj.get("checkOn").and_then(serde_json::Value::as_str) {
            Some("Security Case Priority") => &ids.priorities,
            Some("Security Case Status") => &ids.statuses,
            _ => {
                out_filters.push(filter.clone());
                continue;
            }
        };
        match f_obj.get("value") {
            Some(serde_json::Value::Array(items)) => {
                changed = true;
                let mapped: Vec<serde_json::Value> = items
                    .iter()
                    .filter_map(|item| item.as_str().and_then(|s| map.get(s)))
                    .map(|id| serde_json::Value::String(id.clone()))
                    .collect();
                let mut updated = f_obj.clone();
                updated.insert("value".to_string(), serde_json::Value::Array(mapped));
                out_filters.push(serde_json::Value::Object(updated));
            }
            Some(serde_json::Value::String(text)) => {
                changed = true;
                let mapped = map.get(text.as_str()).cloned().unwrap_or_default();
                let mut updated = f_obj.clone();
                updated.insert("value".to_string(), serde_json::Value::String(mapped));
                out_filters.push(serde_json::Value::Object(updated));
            }
            _ => out_filters.push(filter.clone()),
        }
    }
    if changed {
        let mut updated = rule_obj.clone();
        updated.insert("filters".to_string(), serde_json::Value::Array(out_filters));
        (serde_json::Value::Object(updated), true)
    } else {
        (rule.clone(), false)
    }
}

pub(crate) fn convert_case_list_view(
    query: Option<&serde_json::Value>,
    sort: Option<&serde_json::Value>,
    ids: &SecurityCaseLegacyValueIds,
) -> (Option<serde_json::Value>, Option<serde_json::Value>, bool) {
    let mut changed = false;
    let mut out_query = query.cloned();
    let mut out_sort = sort.cloned();

    let mappings: [(&str, &str, &HashMap<String, String>); 2] = [
        ("priority", "securityCasePriorityId", &ids.priorities),
        ("status", "securityCaseStatusId", &ids.statuses),
    ];

    if let Some(serde_json::Value::Object(q_obj)) = query {
        let mut next = q_obj.clone();
        for (from, to, map) in &mappings {
            let Some(value) = next.remove(*from) else {
                continue;
            };
            changed = true;
            match value {
                serde_json::Value::String(text) => {
                    if let Some(id) = map.get(&text) {
                        next.insert((*to).to_string(), serde_json::Value::String(id.clone()));
                    }
                }
                serde_json::Value::Object(mut inner) => {
                    if let Some(items) = inner.get("value").and_then(serde_json::Value::as_array) {
                        let mapped: Vec<serde_json::Value> = items
                            .iter()
                            .filter_map(|item| item.as_str().and_then(|s| map.get(s)))
                            .map(|id| serde_json::Value::String(id.clone()))
                            .collect();
                        if !mapped.is_empty() {
                            inner.insert("value".to_string(), serde_json::Value::Array(mapped));
                            next.insert((*to).to_string(), serde_json::Value::Object(inner));
                        }
                    }
                }
                _ => {}
            }
        }
        out_query = Some(serde_json::Value::Object(next));
    }

    if let Some(serde_json::Value::Object(s_obj)) = sort {
        let mut next = s_obj.clone();
        for (from, _, _) in &mappings {
            if next.remove(*from).is_some() {
                changed = true;
            }
        }
        out_sort = Some(serde_json::Value::Object(next));
    }

    (out_query, out_sort, changed)
}

async fn load_project_security_case_ids(
    tx: &mut Transaction<'_, Postgres>,
    cache: &mut HashMap<Uuid, SecurityCaseLegacyValueIds>,
    project_id: Uuid,
) -> Result<SecurityCaseLegacyValueIds, MigrationAttemptError> {
    if let Some(known) = cache.get(&project_id) {
        return Ok(known.clone());
    }

    let mut ids = SecurityCaseLegacyValueIds::default();
    let prio_rows: Vec<(Uuid, bool, bool, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "_id", "isCriticalPriority", "isHighPriority", "isMediumPriority",
                  "isLowPriority", "isInformationalPriority"
             FROM "SecurityCasePriority"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;

    for (id, crit, high, med, low, info) in prio_rows {
        let id_str = id.to_string();
        if crit && !ids.priorities.contains_key("Critical") {
            ids.priorities
                .insert("Critical".to_string(), id_str.clone());
        }
        if high && !ids.priorities.contains_key("High") {
            ids.priorities.insert("High".to_string(), id_str.clone());
        }
        if med && !ids.priorities.contains_key("Medium") {
            ids.priorities.insert("Medium".to_string(), id_str.clone());
        }
        if low && !ids.priorities.contains_key("Low") {
            ids.priorities.insert("Low".to_string(), id_str.clone());
        }
        if info && !ids.priorities.contains_key("Informational") {
            ids.priorities.insert("Informational".to_string(), id_str);
        }
    }

    let status_rows: Vec<(Uuid, bool, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "_id", "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus"
             FROM "SecurityCaseStatus"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;

    for (id, is_new, is_ack, is_cont, is_closed) in status_rows {
        let id_str = id.to_string();
        if is_new && !ids.statuses.contains_key("New") {
            ids.statuses.insert("New".to_string(), id_str.clone());
        }
        if is_ack && !ids.statuses.contains_key("Investigating") {
            ids.statuses
                .insert("Investigating".to_string(), id_str.clone());
        }
        if is_cont && !ids.statuses.contains_key("Contained") {
            ids.statuses.insert("Contained".to_string(), id_str.clone());
        }
        if is_closed && !ids.statuses.contains_key("Closed") {
            ids.statuses.insert("Closed".to_string(), id_str);
        }
    }

    cache.insert(project_id, ids.clone());
    Ok(ids)
}

pub(crate) async fn convert_security_case_value_references(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let mut cache: HashMap<Uuid, SecurityCaseLegacyValueIds> = HashMap::new();

    for table in ["SecurityPlaybook", "SecurityPlaybookRun"] {
        let select_sql = format!(
            r#"SELECT "_id", "projectId", "steps"
                 FROM "{table}"
                WHERE "steps" IS NOT NULL
                  AND ("steps"::text LIKE '%Set Case Priority%'
                    OR "steps"::text LIKE '%Set Case Status%'
                    OR "steps"::text LIKE '%Check Threat Intel%')"#
        );
        let rows: Vec<(Uuid, Uuid, serde_json::Value)> =
            sqlx::query_as(sqlx::AssertSqlSafe(select_sql.as_str()))
                .fetch_all(&mut **tx)
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, &select_sql, err))?;

        let update_sql = format!(r#"UPDATE "{table}" SET "steps" = $1::jsonb WHERE "_id" = $2"#);
        for (id, project_id, steps) in rows {
            let ids = load_project_security_case_ids(tx, &mut cache, project_id).await?;
            let (converted, changed) = convert_playbook_steps(&steps, &ids);
            if changed {
                sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(sqlx::types::Json(&converted))
                    .bind(id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|err| {
                        MigrationAttemptError::of_statement(migration, &update_sql, err)
                    })?;
            }
        }
    }

    let rules: Vec<(Uuid, Uuid, serde_json::Value)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "notificationRule"
             FROM "WorkspaceNotificationRule"
            WHERE "eventType" = 'Security Case' AND "notificationRule" IS NOT NULL"#,
    )
    .fetch_all(&mut **tx)
    .await?;

    let update_rule_sql =
        r#"UPDATE "WorkspaceNotificationRule" SET "notificationRule" = $1::jsonb WHERE "_id" = $2"#;
    for (id, project_id, rule) in rules {
        let ids = load_project_security_case_ids(tx, &mut cache, project_id).await?;
        let (converted, changed) = convert_notification_rule(&rule, &ids);
        if changed {
            sqlx::query(update_rule_sql)
                .bind(sqlx::types::Json(&converted))
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(migration, update_rule_sql, err)
                })?;
        }
    }

    let table_ids = ["security-cases-table"];
    let views: Vec<(
        Uuid,
        Uuid,
        Option<serde_json::Value>,
        Option<serde_json::Value>,
    )> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "query", "sort"
                 FROM "TableView"
                WHERE "tableId" = ANY($1)"#,
    )
    .bind(&table_ids[..])
    .fetch_all(&mut **tx)
    .await?;

    let update_view_sql =
        r#"UPDATE "TableView" SET "query" = $1::jsonb, "sort" = $2::jsonb WHERE "_id" = $3"#;
    for (id, project_id, query, sort) in views {
        let ids = load_project_security_case_ids(tx, &mut cache, project_id).await?;
        let (new_query, new_sort, changed) =
            convert_case_list_view(query.as_ref(), sort.as_ref(), &ids);
        if changed {
            sqlx::query(update_view_sql)
                .bind(sqlx::types::Json(
                    new_query.unwrap_or(serde_json::Value::Null),
                ))
                .bind(sqlx::types::Json(
                    new_sort.unwrap_or(serde_json::Value::Null),
                ))
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(migration, update_view_sql, err)
                })?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_field_variable_keys_transliterate_and_dedupe_like_ts() {
        assert_eq!(
            make_custom_field_variable_key_base("Expected Resolution"),
            "expected_resolution"
        );
        assert_eq!(
            make_custom_field_variable_key_base("  Café — Größe (EU) "),
            "cafe_grosse_eu"
        );
        assert_eq!(
            make_custom_field_variable_key_base("Æther Øresund Þór Łódź"),
            "aether_oresund_thor_lodz"
        );
        assert_eq!(make_custom_field_variable_key_base("!!!"), "field");
        assert_eq!(make_custom_field_variable_key_base("影响"), "field");

        let mut taken = HashSet::new();
        let k1 = generate_custom_field_variable_key("Impact", &taken);
        assert_eq!(k1, "impact");
        taken.insert(k1);
        let k2 = generate_custom_field_variable_key("Impact", &taken);
        assert_eq!(k2, "impact_2");
        taken.insert(k2);
        let k3 = generate_custom_field_variable_key("Impact", &taken);
        assert_eq!(k3, "impact_3");

        // Long names trim cleanly with room for _2 without dangling underscore.
        let long_name = format!("{}_end", "a".repeat(62));
        let mut taken_long = HashSet::new();
        let first_long = generate_custom_field_variable_key(&long_name, &taken_long);
        assert!(first_long.len() <= CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH);
        assert!(!first_long.ends_with('_'));
        taken_long.insert(first_long);
        let second_long = generate_custom_field_variable_key(&long_name, &taken_long);
        assert!(second_long.len() <= CUSTOM_FIELD_VARIABLE_KEY_MAX_LENGTH);
        assert!(second_long.ends_with("_2"));
    }

    #[test]
    fn legacy_incident_form_conversion_preserves_order_and_settings() {
        let sev_id = Uuid::nil();
        let tpl_id = Uuid::from_u128(1);
        let cf1 = Uuid::from_u128(10);
        let cf2 = Uuid::from_u128(20);
        let cf3 = Uuid::from_u128(30);
        let form = LegacyIncidentFormInput {
            description_setting: Some("Required".to_string()),
            allow_reporter_to_choose_severity: true,
            incident_severity_id: Some(sev_id),
            incident_template_id: Some(tpl_id),
            custom_field_settings: Some(serde_json::json!({
                "region": "Required",
                "customer": "Optional",
                "hidden_field": "Hidden"
            })),
            is_reporter_details_required: Some(false),
        };
        let custom_fields = vec![
            LegacyIncidentCustomFieldInput {
                id: cf2,
                name: Some("Customer".to_string()),
                description: Some("  Who is affected  ".to_string()),
                variable_key: Some("customer".to_string()),
                sort_order: None,
            },
            LegacyIncidentCustomFieldInput {
                id: cf1,
                name: Some("Region".to_string()),
                description: None,
                variable_key: Some("region".to_string()),
                sort_order: Some(1),
            },
            LegacyIncidentCustomFieldInput {
                id: cf3,
                name: Some("Hidden".to_string()),
                description: None,
                variable_key: Some("hidden_field".to_string()),
                sort_order: Some(0),
            },
        ];

        let mut seq = 0usize;
        let (fields, target_settings) = convert_legacy_incident_form(&form, &custom_fields, || {
            seq += 1;
            format!("f-{seq}")
        });
        let arr = fields.as_array().cloned().unwrap_or_default();
        assert_eq!(arr.len(), 7);
        assert_eq!(arr[0]["targetField"], "title");
        assert_eq!(arr[0]["isRequired"], true);
        assert_eq!(arr[1]["targetField"], "description");
        assert_eq!(arr[1]["isRequired"], true);
        assert_eq!(arr[2]["targetField"], "incidentSeverityId");
        assert_eq!(arr[2]["isRequired"], false);
        assert_eq!(arr[3]["label"], "Region");
        assert_eq!(arr[3]["isRequired"], true);
        assert_eq!(arr[4]["label"], "Customer");
        assert_eq!(arr[4]["helpText"], "Who is affected");
        assert_eq!(arr[4]["isRequired"], false);
        assert_eq!(arr[5]["submitterField"], "Name");
        assert_eq!(arr[5]["isRequired"], false);
        assert_eq!(arr[6]["submitterField"], "Email");
        assert_eq!(arr[6]["isRequired"], false);
        assert_eq!(target_settings["incidentSeverityId"], sev_id.to_string());
        assert_eq!(target_settings["incidentTemplateId"], tpl_id.to_string());
    }

    #[test]
    fn security_case_json_converters_rewrite_priorities_and_statuses() {
        let mut ids = SecurityCaseLegacyValueIds::default();
        ids.priorities.insert("High".into(), "p-high".into());
        ids.priorities.insert("Critical".into(), "p-crit".into());
        ids.statuses.insert("Contained".into(), "s-cont".into());

        let steps = serde_json::json!([
            {"action": "Set Case Priority", "config": {"priority": "High"}},
            {"action": "Set Case Status", "config": {"status": "Contained", "verdict": "TruePositive"}},
            {"action": "Check Threat Intel", "config": {"raisePriorityTo": "Critical"}}
        ]);
        let (steps_out, changed) = convert_playbook_steps(&steps, &ids);
        assert!(changed);
        assert_eq!(steps_out[0]["config"]["priorityId"], "p-high");
        assert!(steps_out[0]["config"].get("priority").is_none());
        assert_eq!(steps_out[1]["config"]["statusId"], "s-cont");
        assert_eq!(steps_out[1]["config"]["verdict"], "TruePositive");
        assert_eq!(steps_out[2]["config"]["raisePriorityToId"], "p-crit");

        let rule = serde_json::json!({
            "filters": [
                {"checkOn": "Security Case Priority", "value": ["High", "Unknown"]},
                {"checkOn": "Security Case Status", "value": "Contained"}
            ]
        });
        let (rule_out, rule_changed) = convert_notification_rule(&rule, &ids);
        assert!(rule_changed);
        assert_eq!(
            rule_out["filters"][0]["value"],
            serde_json::json!(["p-high"])
        );
        assert_eq!(rule_out["filters"][1]["value"], "s-cont");

        let query = serde_json::json!({
            "priority": "High",
            "status": {"_type": "Includes", "value": ["Contained", "Nope"]}
        });
        let sort = serde_json::json!({"priority": "ASC", "createdAt": "DESC"});
        let (q_out, s_out, v_changed) = convert_case_list_view(Some(&query), Some(&sort), &ids);
        assert!(v_changed);
        assert_eq!(
            q_out.as_ref().and_then(|v| v.get("securityCasePriorityId")),
            Some(&serde_json::json!("p-high"))
        );
        assert_eq!(
            q_out
                .as_ref()
                .and_then(|v| v.get("securityCaseStatusId"))
                .and_then(|v| v.get("value")),
            Some(&serde_json::json!(["s-cont"]))
        );
        assert_eq!(s_out, Some(serde_json::json!({"createdAt": "DESC"})));
    }
}

//! Measurement hooks (`AlertMeasurementService`, `IncidentMeasurementService`,
//! `ScheduledMaintenanceMeasurementService`, `#16629`).
//!
//! Covers all three measurement definition tables:
//! - `on_before_create`: unique key assignment (`MeasurementKeyAssigner`), `metricName`
//!   derivation, anchor/state-order validation (`MeasurementDefinitionValidator`), and
//!   `backfillRequestedAt` stamping.
//! - `on_before_update`: merged anchor/state-order validation whenever a definition column
//!   is written.
//! - `on_update_permitted`: resets `backfillRequestedAt` and clears `backfillCursor*` /
//!   `backfillCompletedAt` only when a definition column's value actually changed (and after
//!   caller column-update permissions have passed, matching Node's `onUpdatePermitted`).
//! - `on_before_delete`: refuses deleting built-in (`isSystemDefined == true`) measurements.

use super::extract_str;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    relation_id, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{Map, Value};
use std::collections::HashSet;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// `MEASUREMENT_KEY_MAX_LENGTH` (`Common/Types/Measurement/MeasurementKey.ts`).
const MEASUREMENT_KEY_MAX_LENGTH: usize = 50;

/// `MEASUREMENT_KEY_FALLBACK` (`Common/Types/Measurement/MeasurementKey.ts`).
const MEASUREMENT_KEY_FALLBACK: &str = "measurement";

/// Anchor type for entering a specific state.
const STATE_ENTERED_ANCHOR: &str = "State Entered";

/// Anchor type for entering a state role.
const STATE_ROLE_ENTERED_ANCHOR: &str = "State Role Entered";

/// Default occurrence when `startStateOccurrence` / `endStateOccurrence` is omitted.
const DEFAULT_OCCURRENCE: &str = "First";

/// Per-table measurement metadata matching the three Node measurement services.
#[derive(Debug, Clone, Copy)]
pub(super) struct MeasurementSpec {
    pub(super) table_name: &'static str,
    pub(super) metric_name_prefix: &'static str,
    pub(super) state_table: &'static str,
    pub(super) start_state_id_col: &'static str,
    pub(super) start_state_rel: &'static str,
    pub(super) end_state_id_col: &'static str,
    pub(super) end_state_rel: &'static str,
    pub(super) start_role_col: &'static str,
    pub(super) end_role_col: &'static str,
    pub(super) timestamp_anchor_sources: &'static [(&'static str, &'static str)],
}

pub(super) const ALERT_MEASUREMENT_SPEC: MeasurementSpec = MeasurementSpec {
    table_name: "AlertMeasurement",
    metric_name_prefix: "oneuptime.alert.measurement.",
    state_table: "AlertState",
    start_state_id_col: "startAlertStateId",
    start_state_rel: "startAlertState",
    end_state_id_col: "endAlertStateId",
    end_state_rel: "endAlertState",
    start_role_col: "startAlertStateRole",
    end_role_col: "endAlertStateRole",
    timestamp_anchor_sources: &[
        ("Impact Started At", "impactStartedAt"),
        ("Timeline Start", "createdAt"),
        ("Created At", "createdAt"),
        ("First Paged At", "firstPagedAt"),
    ],
};

pub(super) const INCIDENT_MEASUREMENT_SPEC: MeasurementSpec = MeasurementSpec {
    table_name: "IncidentMeasurement",
    metric_name_prefix: "oneuptime.incident.measurement.",
    state_table: "IncidentState",
    start_state_id_col: "startIncidentStateId",
    start_state_rel: "startIncidentState",
    end_state_id_col: "endIncidentStateId",
    end_state_rel: "endIncidentState",
    start_role_col: "startIncidentStateRole",
    end_role_col: "endIncidentStateRole",
    timestamp_anchor_sources: &[
        ("Impact Started At", "impactStartedAt"),
        ("Declared At", "declaredAt"),
        ("Timeline Start", "declaredAt"),
        ("Created At", "createdAt"),
        ("Postmortem Posted At", "postmortemPostedAt"),
        ("First Paged At", "firstPagedAt"),
    ],
};

pub(super) const SCHEDULED_MAINTENANCE_MEASUREMENT_SPEC: MeasurementSpec = MeasurementSpec {
    table_name: "ScheduledMaintenanceMeasurement",
    metric_name_prefix: "oneuptime.scheduled-maintenance.measurement.",
    state_table: "ScheduledMaintenanceState",
    start_state_id_col: "startScheduledMaintenanceStateId",
    start_state_rel: "startScheduledMaintenanceState",
    end_state_id_col: "endScheduledMaintenanceStateId",
    end_state_rel: "endScheduledMaintenanceState",
    start_role_col: "startScheduledMaintenanceStateRole",
    end_role_col: "endScheduledMaintenanceStateRole",
    timestamp_anchor_sources: &[
        ("Timeline Start", "createdAt"),
        ("Created At", "createdAt"),
        ("Scheduled Starts At", "startsAt"),
        ("Scheduled Ends At", "endsAt"),
    ],
};

pub(super) const MEASUREMENT_SPECS: &[MeasurementSpec] = &[
    INCIDENT_MEASUREMENT_SPEC,
    ALERT_MEASUREMENT_SPEC,
    SCHEDULED_MAINTENANCE_MEASUREMENT_SPEC,
];

/// Transliterates Latin letters (`KeyFromName.transliterateToAscii`) before key derivation.
fn transliterate_to_ascii(text: &str) -> String {
    let mut mapped = String::with_capacity(text.len());
    for ch in text.chars() {
        let replacement = match ch {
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
        };
        match replacement {
            Some(rep) => mapped.push_str(rep),
            None => mapped.push(ch),
        }
    }
    mapped.nfkd().filter(|ch| !is_combining_mark(*ch)).collect()
}

/// Cuts `key` to `max_len` ASCII bytes without leaving trailing `-` (`trimKeyToLength`).
fn trim_hyphen_key(key: &str, max_len: usize) -> &str {
    let end = key.len().min(max_len);
    key[..end].trim_end_matches('-')
}

/// Derives a base measurement key from `name` (`getMeasurementKeyFromName`).
pub(super) fn make_measurement_key_from_name(name: &str) -> String {
    let ascii = transliterate_to_ascii(name).to_ascii_lowercase();
    let mut out = String::with_capacity(ascii.len());
    let mut prev_sep = true;
    for ch in ascii.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_sep = false;
        } else if !prev_sep {
            out.push('-');
            prev_sep = true;
        }
    }
    let trimmed = trim_hyphen_key(out.trim_matches('-'), MEASUREMENT_KEY_MAX_LENGTH);
    if trimmed.is_empty() {
        MEASUREMENT_KEY_FALLBACK.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Deduplicates a derived measurement key against `existing` using `-2`, `-3`, ...
/// (`generateMeasurementKey` / `makeUniqueKey`).
pub(super) fn generate_unique_measurement_key(name: &str, existing: &HashSet<String>) -> String {
    let base = make_measurement_key_from_name(name);
    if !existing.contains(&base) {
        return base;
    }
    for suffix in 2..=(existing.len() + 2) {
        let ending = format!("-{suffix}");
        let prefix = trim_hyphen_key(
            &base,
            MEASUREMENT_KEY_MAX_LENGTH.saturating_sub(ending.len()),
        );
        let candidate = format!("{prefix}{ending}");
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    base
}

/// Validates a user-supplied measurement key (`MeasurementDefinitionValidator.validateKey`).
pub(super) fn validate_measurement_key(key: &str) -> Result<(), DbError> {
    if key.is_empty() {
        return Err(DbError::BadData(
            "A measurement needs a key. Use lowercase letters, numbers and hyphens, for example: time-to-detect"
                .to_string(),
        ));
    }
    let bytes = key.as_bytes();
    let valid_len = (1..=MEASUREMENT_KEY_MAX_LENGTH).contains(&bytes.len());
    let valid_first = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    let valid_rest = bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !(valid_len && valid_first && valid_rest) {
        return Err(DbError::BadData(format!(
            "\"{key}\" is not a valid measurement key. Keys start with a lowercase letter or number, contain only lowercase letters, numbers and hyphens, and are at most 50 characters. For example: time-to-detect"
        )));
    }
    Ok(())
}

struct AnchorInput<'a> {
    start_anchor_type: Option<&'a str>,
    end_anchor_type: Option<&'a str>,
    start_state_id: Option<&'a str>,
    end_state_id: Option<&'a str>,
    start_state_role: Option<&'a str>,
    end_state_role: Option<&'a str>,
    start_occurrence: Option<&'a str>,
    end_occurrence: Option<&'a str>,
}

fn resolve_anchor_source<'a>(
    anchor_type: Option<&'a str>,
    timestamp_sources: &'static [(&'static str, &'static str)],
) -> &'a str {
    let Some(anchor) = anchor_type else {
        return "";
    };
    timestamp_sources
        .iter()
        .find_map(|(k, v)| (*k == anchor).then_some(*v))
        .unwrap_or(anchor)
}

fn validate_anchor_pair(spec: &MeasurementSpec, input: &AnchorInput<'_>) -> Result<(), DbError> {
    let start_anchor = input.start_anchor_type.filter(|s| !s.is_empty());
    let end_anchor = input.end_anchor_type.filter(|s| !s.is_empty());

    if start_anchor.is_none() {
        return Err(DbError::BadData(
            "A measurement needs a starting point.".to_string(),
        ));
    }
    if end_anchor.is_none() {
        return Err(DbError::BadData(
            "A measurement needs an ending point.".to_string(),
        ));
    }
    if start_anchor == Some(STATE_ENTERED_ANCHOR) && input.start_state_id.is_none() {
        return Err(DbError::BadData(
            "Pick the state this measurement starts from.".to_string(),
        ));
    }
    if end_anchor == Some(STATE_ENTERED_ANCHOR) && input.end_state_id.is_none() {
        return Err(DbError::BadData(
            "Pick the state this measurement ends at.".to_string(),
        ));
    }
    if start_anchor == Some(STATE_ROLE_ENTERED_ANCHOR)
        && input.start_state_role.filter(|s| !s.is_empty()).is_none()
    {
        return Err(DbError::BadData(
            "Pick the kind of state this measurement starts from.".to_string(),
        ));
    }
    if end_anchor == Some(STATE_ROLE_ENTERED_ANCHOR)
        && input.end_state_role.filter(|s| !s.is_empty()).is_none()
    {
        return Err(DbError::BadData(
            "Pick the kind of state this measurement ends at.".to_string(),
        ));
    }

    let start_source = resolve_anchor_source(start_anchor, spec.timestamp_anchor_sources);
    let end_source = resolve_anchor_source(end_anchor, spec.timestamp_anchor_sources);
    if start_source != end_source {
        return Ok(());
    }

    let start_occ = input
        .start_occurrence
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_OCCURRENCE);
    let end_occ = input
        .end_occurrence
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_OCCURRENCE);

    const IDENTICAL_MESSAGE: &str = "This measurement starts and ends at the same point, so it would always be zero. Pick two different points.";

    if start_anchor == Some(STATE_ENTERED_ANCHOR) {
        let same_state = match (input.start_state_id, input.end_state_id) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, None) => true,
            _ => false,
        };
        if same_state && start_occ == end_occ {
            return Err(DbError::BadData(IDENTICAL_MESSAGE.to_string()));
        }
        return Ok(());
    }

    if start_anchor == Some(STATE_ROLE_ENTERED_ANCHOR) {
        if input.start_state_role == input.end_state_role && start_occ == end_occ {
            return Err(DbError::BadData(IDENTICAL_MESSAGE.to_string()));
        }
        return Ok(());
    }

    Err(DbError::BadData(IDENTICAL_MESSAGE.to_string()))
}

fn validate_state_order(
    start_state: Option<(&str, i64)>,
    end_state: Option<(&str, i64)>,
) -> Result<(), DbError> {
    let (Some((start_name, start_order)), Some((end_name, end_order))) = (start_state, end_state)
    else {
        return Ok(());
    };
    if end_order > start_order {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "\"{end_name}\" comes before \"{start_name}\" in this project's state order, so this measurement could never complete. Swap the two, or pick a later ending state."
    )))
}

fn normalize_definition_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn state_id_for_update(
    update: &PgRow,
    stored: &PgRow,
    id_col: &str,
    rel_col: &str,
) -> Result<Option<String>, DbError> {
    if !update.contains_key(id_col) && !update.contains_key(rel_col) {
        return Ok(stored.get(id_col).and_then(relation_id::read));
    }
    relation_id::read_consistent(update, &[id_col, rel_col], "State")
}

impl MeasurementSpec {
    fn touches_definition(&self, data: &PgRow) -> bool {
        [
            "startAnchorType",
            "endAnchorType",
            self.start_state_id_col,
            self.end_state_id_col,
            self.start_state_rel,
            self.end_state_rel,
            self.start_role_col,
            self.end_role_col,
            "startStateOccurrence",
            "endStateOccurrence",
            "isEnabled",
            "unit",
        ]
        .iter()
        .any(|key| data.contains_key(*key))
    }

    fn definition_select(&self) -> Map<String, Value> {
        let mut select = Map::new();
        for key in [
            "projectId",
            "startAnchorType",
            "endAnchorType",
            self.start_state_id_col,
            self.end_state_id_col,
            self.start_role_col,
            self.end_role_col,
            "startStateOccurrence",
            "endStateOccurrence",
            "isEnabled",
            "unit",
        ] {
            select.insert(key.to_string(), Value::Bool(true));
        }
        select
    }

    fn is_definition_changed(&self, update: &PgRow, stored: &PgRow) -> Result<bool, DbError> {
        for column in [
            "startAnchorType",
            "endAnchorType",
            self.start_role_col,
            self.end_role_col,
            "startStateOccurrence",
            "endStateOccurrence",
            "isEnabled",
            "unit",
        ] {
            if update.contains_key(column)
                && normalize_definition_value(update.get(column))
                    != normalize_definition_value(stored.get(column))
            {
                return Ok(true);
            }
        }
        for (id_col, rel_col) in [
            (self.start_state_id_col, self.start_state_rel),
            (self.end_state_id_col, self.end_state_rel),
        ] {
            if !update.contains_key(id_col) && !update.contains_key(rel_col) {
                continue;
            }
            let updated_id = state_id_for_update(update, stored, id_col, rel_col)?
                .unwrap_or_default()
                .to_ascii_lowercase();
            let stored_id = stored
                .get(id_col)
                .and_then(relation_id::read)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if updated_id != stored_id {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MeasurementHooks {
    pub(super) spec: MeasurementSpec,
}

impl MeasurementHooks {
    async fn keys_in_project(
        &self,
        ctx: HookContext<'_>,
        project_id: Option<&str>,
    ) -> Result<HashSet<String>, DbError> {
        let Some(project_id) = project_id.filter(|s| !s.is_empty()) else {
            return Ok(HashSet::new());
        };
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let query = Map::from_iter([(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        )]);
        let select = Map::from_iter([("key".to_string(), Value::Bool(true))]);
        let found = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root,
                false,
            )
            .await?;
        Ok(found
            .rows
            .iter()
            .filter_map(|row| extract_str(row.get("key")))
            .filter(|key| !key.is_empty())
            .collect())
    }

    async fn validate_anchors_with_states(
        &self,
        ctx: HookContext<'_>,
        project_id: Option<&str>,
        input: &AnchorInput<'_>,
    ) -> Result<(), DbError> {
        validate_anchor_pair(&self.spec, input)?;

        if input.start_anchor_type != Some(STATE_ENTERED_ANCHOR)
            || input.end_anchor_type != Some(STATE_ENTERED_ANCHOR)
        {
            return Ok(());
        }
        let (Some(start_id), Some(end_id)) = (input.start_state_id, input.end_state_id) else {
            return Ok(());
        };
        let (Some(project_id), Some(state_table)) = (project_id, find_table(self.spec.state_table))
        else {
            return Ok(());
        };

        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let query = Map::from_iter([(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        )]);
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        select.insert("order".to_string(), Value::Bool(true));
        let found = ctx
            .service
            .find_by(
                state_table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root,
                false,
            )
            .await?;

        let find_state = |target_id: &str| -> Option<(String, i64)> {
            found.rows.iter().find_map(|row| {
                let row_id = row.get("_id").and_then(relation_id::read)?;
                if !row_id.eq_ignore_ascii_case(target_id) {
                    return None;
                }
                let order = row.get("order").and_then(Value::as_i64)?;
                let name = extract_str(row.get("name")).unwrap_or_default();
                Some((name, order))
            })
        };

        let start_state = find_state(start_id);
        let end_state = find_state(end_id);
        validate_state_order(
            start_state.as_ref().map(|(n, o)| (n.as_str(), *o)),
            end_state.as_ref().map(|(n, o)| (n.as_str(), *o)),
        )
    }
}

#[async_trait]
impl ModelHooks for MeasurementHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());

        let requested_key = create_by
            .data
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default();

        let assigned_key = if requested_key.trim().is_empty() {
            let name = extract_str(create_by.data.get("name")).unwrap_or_default();
            let existing = self.keys_in_project(ctx, project_id.as_deref()).await?;
            generate_unique_measurement_key(&name, &existing)
        } else {
            validate_measurement_key(requested_key)?;
            let existing = self.keys_in_project(ctx, project_id.as_deref()).await?;
            if existing.contains(requested_key) {
                return Err(DbError::BadData(format!(
                    "Another measurement in this project already has the key \"{requested_key}\". Pick a different key, or leave the key out and one is made from the name."
                )));
            }
            requested_key.to_string()
        };

        create_by
            .data
            .insert("key".to_string(), Value::String(assigned_key.clone()));
        create_by.data.insert(
            "metricName".to_string(),
            Value::String(format!("{}{assigned_key}", self.spec.metric_name_prefix)),
        );

        let start_state_id = relation_id::read_consistent(
            &create_by.data,
            &[self.spec.start_state_id_col, self.spec.start_state_rel],
            "State",
        )?;
        let end_state_id = relation_id::read_consistent(
            &create_by.data,
            &[self.spec.end_state_id_col, self.spec.end_state_rel],
            "State",
        )?;

        let start_anchor = extract_str(create_by.data.get("startAnchorType"));
        let end_anchor = extract_str(create_by.data.get("endAnchorType"));
        let start_role = extract_str(create_by.data.get(self.spec.start_role_col));
        let end_role = extract_str(create_by.data.get(self.spec.end_role_col));
        let start_occ = extract_str(create_by.data.get("startStateOccurrence"));
        let end_occ = extract_str(create_by.data.get("endStateOccurrence"));

        let anchor_input = AnchorInput {
            start_anchor_type: start_anchor.as_deref(),
            end_anchor_type: end_anchor.as_deref(),
            start_state_id: start_state_id.as_deref(),
            end_state_id: end_state_id.as_deref(),
            start_state_role: start_role.as_deref(),
            end_state_role: end_role.as_deref(),
            start_occurrence: start_occ.as_deref(),
            end_occurrence: end_occ.as_deref(),
        };
        self.validate_anchors_with_states(ctx, project_id.as_deref(), &anchor_input)
            .await?;

        create_by.data.insert(
            "backfillRequestedAt".to_string(),
            Value::String(Utc::now().to_rfc3339()),
        );
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !self.spec.touches_definition(&update_by.data) {
            return Ok(OnUpdate::new(update_by));
        }

        let select = self.spec.definition_select();
        let existing_rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        for existing in &existing_rows {
            let mut merged = existing.clone();
            for (k, v) in &update_by.data {
                merged.insert(k.clone(), v.clone());
            }

            let project_id = existing.get("projectId").and_then(relation_id::read);
            let start_state_id = state_id_for_update(
                &update_by.data,
                existing,
                self.spec.start_state_id_col,
                self.spec.start_state_rel,
            )?;
            let end_state_id = state_id_for_update(
                &update_by.data,
                existing,
                self.spec.end_state_id_col,
                self.spec.end_state_rel,
            )?;

            let start_anchor = extract_str(merged.get("startAnchorType"));
            let end_anchor = extract_str(merged.get("endAnchorType"));
            let start_role = extract_str(merged.get(self.spec.start_role_col));
            let end_role = extract_str(merged.get(self.spec.end_role_col));
            let start_occ = extract_str(merged.get("startStateOccurrence"));
            let end_occ = extract_str(merged.get("endStateOccurrence"));

            let anchor_input = AnchorInput {
                start_anchor_type: start_anchor.as_deref(),
                end_anchor_type: end_anchor.as_deref(),
                start_state_id: start_state_id.as_deref(),
                end_state_id: end_state_id.as_deref(),
                start_state_role: start_role.as_deref(),
                end_state_role: end_role.as_deref(),
                start_occurrence: start_occ.as_deref(),
                end_occurrence: end_occ.as_deref(),
            };
            self.validate_anchors_with_states(ctx, project_id.as_deref(), &anchor_input)
                .await?;
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if !self.spec.touches_definition(&update_by.data) {
            return Ok(());
        }

        let select = self.spec.definition_select();
        let existing_rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;

        let mut changes_definition = false;
        for existing in &existing_rows {
            if self.spec.is_definition_changed(&update_by.data, existing)? {
                changes_definition = true;
                break;
            }
        }

        if !changes_definition {
            return Ok(());
        }

        update_by.data.insert(
            "backfillRequestedAt".to_string(),
            Value::String(Utc::now().to_rfc3339()),
        );
        update_by
            .data
            .insert("backfillCursorCreatedAt".to_string(), Value::Null);
        update_by
            .data
            .insert("backfillCursorId".to_string(), Value::Null);
        update_by
            .data
            .insert("backfillCompletedAt".to_string(), Value::Null);
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("isSystemDefined".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        for row in &rows {
            if row.get("isSystemDefined").and_then(Value::as_bool) == Some(true) {
                let name = extract_str(row.get("name")).unwrap_or_default();
                return Err(DbError::BadData(format!(
                    "\"{name}\" is a built-in measurement and cannot be deleted. Disable it instead."
                )));
            }
        }

        Ok(OnDelete::new(delete_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_generation_transliterates_and_deduplicates() {
        assert_eq!(
            make_measurement_key_from_name("  Café — Größe (EU)"),
            "cafe-grosse-eu"
        );
        assert_eq!(make_measurement_key_from_name("!!!"), "measurement");

        let existing =
            HashSet::from(["time-to-detect".to_string(), "time-to-detect-2".to_string()]);
        assert_eq!(
            generate_unique_measurement_key("Time to Detect", &existing),
            "time-to-detect-3"
        );
    }

    #[test]
    fn measurement_key_validation_matches_node_rules() {
        assert!(validate_measurement_key("time-to-detect").is_ok());
        assert!(validate_measurement_key("a").is_ok());
        assert!(validate_measurement_key("").is_err());
        assert!(validate_measurement_key("-bad").is_err());
        assert!(validate_measurement_key("Upper").is_err());
        assert!(validate_measurement_key(&"a".repeat(51)).is_err());
    }

    #[test]
    fn anchor_validator_rejects_aliased_timestamps_and_reversed_states() {
        let aliased = AnchorInput {
            start_anchor_type: Some("Created At"),
            end_anchor_type: Some("Timeline Start"),
            start_state_id: None,
            end_state_id: None,
            start_state_role: None,
            end_state_role: None,
            start_occurrence: None,
            end_occurrence: None,
        };
        assert!(validate_anchor_pair(&ALERT_MEASUREMENT_SPEC, &aliased).is_err());
        // On IncidentMeasurement, Timeline Start maps to declaredAt (distinct from createdAt).
        assert!(validate_anchor_pair(&INCIDENT_MEASUREMENT_SPEC, &aliased).is_ok());

        assert!(validate_state_order(Some(("Resolved", 3)), Some(("Acknowledged", 2))).is_err());
        assert!(validate_state_order(Some(("Acknowledged", 2)), Some(("Resolved", 3))).is_ok());
    }
}

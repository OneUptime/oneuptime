//! The checks Node's services ran when a network rule, a hidden map node or a site's status
//! history was written (`NetworkDeviceLabelRuleService`, `NetworkDeviceOwnerRuleService`,
//! `NetworkDeviceNamingRuleService`, `NetworkSiteAssignmentRuleService`,
//! `NetworkTopologySuppressionService`, `NetworkSiteStatusTimelineService`), as model hooks: a rule that could never match a
//! device is refused while the person is still on its form, and a site's uptime keeps the
//! history it is worked out from.
//!
//! [`register_network_rule_hooks`] registers them; the label and owner rules' own hooks run
//! after the hooks every label and owner rule inherits (`ou_model_hooks::label_and_owner_rules`).

pub mod criteria;
pub mod naming;
pub mod patterns;
pub mod scan_targets;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::relation_id;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// Days of a status timeline every row of which a delete keeps (`KEPT_STATUS_HISTORY_DAYS`).
pub const KEPT_STATUS_HISTORY_DAYS: i64 = 90;

/// `NETWORK_SITE_STATUS_EVENT_KEPT_MESSAGE`: said like a monitor's refusals.
pub const NETWORK_SITE_STATUS_EVENT_KEPT_MESSAGE: &str = "A site's current status, and every status event that covers part of its last 90 days, can't be deleted: the site's uptime is worked out from them. Status events that ended more than 90 days ago can be deleted.";

/// `NetworkTopologySuppressionService`: a hidden node without a key.
pub const NODE_KEY_REQUIRED_MESSAGE: &str = "Node key is required.";
/// `NetworkTopologySuppressionService`: a node hidden twice.
pub const NODE_ALREADY_HIDDEN_MESSAGE: &str = "This node is already hidden from the map.";

/// Root, skipping hooks: the reads a hook makes of what is already saved.
fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

/// A row's text column, when it holds text.
fn text<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// `ObjectID.isValidUUID`: the 8-4-4-4-12 hex form, in either case.
fn is_valid_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

// ---------------------------------------------------------------------------
// Label and owner rules: NetworkDeviceRulePatternValidator
// ---------------------------------------------------------------------------

/// `NetworkDeviceRulePatternValidator.validateOne`: a device name or description pattern
/// that is neither a regular expression the matcher can run nor a wildcard is refused.
fn check_device_rule_pattern(title: &str, pattern: Option<&Value>) -> Result<(), DbError> {
    let Some(pattern) = pattern.and_then(Value::as_str).filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    if patterns::is_supported_pattern(pattern) {
        return Ok(());
    }
    if let Some(cannot_run) = patterns::cannot_run_message(title, pattern) {
        return Err(DbError::BadData(cannot_run));
    }
    Err(DbError::BadData(format!(
        "{title} \"{pattern}\" is not a valid regular expression, and contains no '*' wildcard to fall back on, so it would never match a network device. Use a regex such as core-switch-.* or a wildcard such as *0664*."
    )))
}

/// `NetworkDeviceRulePatternValidator.validate`, on what a write sends.
fn check_device_rule_patterns(data: &PgRow) -> Result<(), DbError> {
    check_device_rule_pattern(
        "Network Device Name Pattern",
        data.get("networkDeviceNamePattern"),
    )?;
    check_device_rule_pattern(
        "Network Device Description Pattern",
        data.get("networkDeviceDescriptionPattern"),
    )
}

/// The hooks of `NetworkDeviceLabelRule` and `NetworkDeviceOwnerRule`: a name or description
/// pattern that can never match is caught when it is written, rather than silently never
/// labelling a device or adding its owners.
#[derive(Debug, Default)]
pub struct NetworkDeviceRulePatternHooks;

#[async_trait]
impl ModelHooks for NetworkDeviceRulePatternHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_device_rule_patterns(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_device_rule_patterns(&update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

// ---------------------------------------------------------------------------
// Naming rules: NetworkDeviceNamingRuleService.validateRule
// ---------------------------------------------------------------------------

/// The text columns a naming rule matches devices by, with the titles its refusals use.
const NAMING_TEXT_FIELDS: &[(&str, &str)] = &[
    ("discoveredNamePattern", "Discovered Name"),
    ("macAddressPattern", "MAC Address"),
    ("vendorPattern", "Vendor"),
];

/// The columns `validateRule` reads.
const NAMING_CHECKED_KEYS: &[&str] = &[
    "criteria",
    "ipMatchTarget",
    "discoveredNamePattern",
    "macAddressPattern",
    "vendorPattern",
    "namePattern",
    "lookupKey",
    "lookupEntries",
];

/// The operators a naming rule's text condition may use (`TEXT_OPERATORS`).
const NAMING_TEXT_OPERATORS: &[&str] = &[
    criteria::operator::EQUALS,
    criteria::operator::NOT_EQUALS,
    criteria::operator::CONTAINS,
    criteria::operator::DOES_NOT_CONTAIN,
    criteria::operator::STARTS_WITH,
    criteria::operator::ENDS_WITH,
    criteria::operator::MATCHES_PATTERN,
    criteria::operator::DOES_NOT_MATCH_PATTERN,
];

/// `String(value || "").trim()`, of a rule column.
fn column_text(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(value) if js::is_falsy(Some(value)) => String::new(),
        Some(value) => js::trim(&js::to_string(value)).to_string(),
    }
}

/// `validatePattern`: a naming rule's pattern that can never match is refused.
fn check_naming_pattern(title: &str, pattern: &str) -> Result<(), DbError> {
    if pattern.is_empty() || patterns::is_supported_pattern(pattern) {
        return Ok(());
    }
    if let Some(cannot_run) = patterns::cannot_run_message(title, pattern) {
        return Err(DbError::BadData(cannot_run));
    }
    Err(DbError::BadData(format!(
        "{title} is neither a valid regular expression nor a '*' wildcard pattern, so it would never match: {pattern}"
    )))
}

/// `validateFilter`: one condition of a naming rule, which reads five things of a device.
fn check_naming_filter(filter: &Map<String, Value>) -> Result<(), DbError> {
    let field = filter
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let operator = filter
        .get("operator")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let value = filter.get("value").unwrap_or(&Value::Null);
    if field == "ipMatchTarget" {
        if !criteria::operator::PATTERN.contains(&operator) {
            return Err(DbError::BadData(
                "An IP Address condition is \"is in\" or \"is not in\" a range.".to_string(),
            ));
        }
        let range = if value.is_array() {
            String::new()
        } else {
            js::trim(&js::to_string(value)).to_string()
        };
        if !naming::is_valid_address_range(&range) {
            return Err(DbError::BadData(naming::address_range_refusal(&range)));
        }
        return Ok(());
    }
    if field == "sites" {
        let Some(sites) = value
            .as_array()
            .filter(|_| criteria::operator::RELATION.contains(&operator))
        else {
            return Err(DbError::BadData(
                "A Site condition picks sites from the list: has any of, has all of or has none of."
                    .to_string(),
            ));
        };
        if sites
            .iter()
            .any(|site| !is_valid_uuid(&js::to_string(site)))
        {
            return Err(DbError::BadData(
                "Pick each site from the list.".to_string(),
            ));
        }
        return Ok(());
    }
    let Some((_, title)) = NAMING_TEXT_FIELDS.iter().find(|(name, _)| *name == field) else {
        return Err(DbError::BadData(format!(
            "{field} is not a condition a naming rule can have."
        )));
    };
    if !NAMING_TEXT_OPERATORS.contains(&operator) || value.is_array() {
        return Err(DbError::BadData(format!(
            "{operator} is not a comparison {title} can use."
        )));
    }
    if criteria::operator::PATTERN.contains(&operator) {
        check_naming_pattern(title, js::trim(&js::to_string(value)))?;
    }
    Ok(())
}

/// `validateConditions`: the rule's conditions, and the columns an older form writes them to.
fn check_naming_conditions(state: &PgRow) -> Result<(), DbError> {
    if let Some(rule_criteria) = state.get("criteria").filter(|value| !value.is_null()) {
        if let Some(error) = criteria::validation_error(rule_criteria) {
            return Err(DbError::BadData(error));
        }
        let filters = rule_criteria
            .get("filters")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for filter in filters.iter().filter_map(Value::as_object) {
            check_naming_filter(filter)?;
        }
    }
    let ip_match_target = column_text(state.get("ipMatchTarget"));
    if !ip_match_target.is_empty() && !naming::is_valid_address_range(&ip_match_target) {
        return Err(DbError::BadData(naming::address_range_refusal(
            &ip_match_target,
        )));
    }
    for (field, title) in NAMING_TEXT_FIELDS {
        check_naming_pattern(title, &column_text(state.get(*field)))?;
    }
    Ok(())
}

/// `NetworkDeviceNamingRuleService.validateRule`: everything a rule must be to name devices,
/// checked; the lookup table's rows, trimmed, to store.
pub fn validate_naming_rule(state: &PgRow) -> Result<Vec<Value>, DbError> {
    check_naming_conditions(state)?;
    let pattern = naming::parse_name_pattern(state.get("namePattern")).map_err(DbError::BadData)?;
    let rows = naming::validate_lookup_entries(state.get("lookupKey"), state.get("lookupEntries"))
        .map_err(DbError::BadData)?;
    let uses_lookup = pattern.placeholders.contains(&naming::LOOKUP_PLACEHOLDER);
    if let Some(problem) = naming::lookup_use_problem(uses_lookup, rows.len()) {
        return Err(DbError::BadData(problem));
    }
    Ok(rows)
}

/// The hooks of `NetworkDeviceNamingRule` (OneUptime issue #6619): a rule that could never
/// name a device - a pattern with a typo, a lookup table nothing reads, a condition that cannot
/// run - is refused where the person can see it, and the table's rows are saved trimmed.
#[derive(Debug, Default)]
pub struct NetworkDeviceNamingRuleHooks;

#[async_trait]
impl ModelHooks for NetworkDeviceNamingRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let rows = validate_naming_rule(&create_by.data)?;
        if create_by.data.contains_key("lookupEntries") {
            create_by
                .data
                .insert("lookupEntries".to_string(), Value::Array(rows));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !NAMING_CHECKED_KEYS
            .iter()
            .any(|key| update_by.data.contains_key(*key))
        {
            return Ok(OnUpdate::new(update_by));
        }
        // A save may change the pattern and leave the table, or the other way round: each rule
        // it writes is checked as it will be after the save.
        let select: Map<String, Value> = NAMING_CHECKED_KEYS
            .iter()
            .map(|key| ((*key).to_string(), Value::Bool(true)))
            .collect();
        let existing = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let mut rows = None;
        for rule in &existing {
            let state: PgRow = NAMING_CHECKED_KEYS
                .iter()
                .filter_map(|key| {
                    let value = if update_by.data.contains_key(*key) {
                        update_by.data.get(*key)
                    } else {
                        rule.get(*key)
                    };
                    value.map(|value| ((*key).to_string(), value.clone()))
                })
                .collect();
            rows = Some(validate_naming_rule(&state)?);
        }
        if let (true, Some(rows)) = (update_by.data.contains_key("lookupEntries"), rows) {
            update_by
                .data
                .insert("lookupEntries".to_string(), Value::Array(rows));
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ---------------------------------------------------------------------------
// Site assignment rules: NetworkSiteAssignmentRuleService.validateCriteria
// ---------------------------------------------------------------------------

/// The comparisons a site assignment rule's hostname condition may use.
const HOSTNAME_OPERATORS: &[&str] = NAMING_TEXT_OPERATORS;

/// `validateConfiguredFilter`: one condition of a site assignment rule, on a device's subnet
/// or its names.
fn check_site_assignment_filter(filter: &Map<String, Value>) -> Result<(), DbError> {
    let field = filter
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let operator = filter
        .get("operator")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let value = js::trim(&js::to_string(filter.get("value").unwrap_or(&Value::Null))).to_string();
    if field == "subnetCidr" {
        if !criteria::operator::PATTERN.contains(&operator) {
            return Err(DbError::BadData(
                "Subnet CIDR conditions must use a CIDR match operator.".to_string(),
            ));
        }
        if !patterns::is_valid_cidr(&value) {
            return Err(DbError::BadData(format!(
                "{value} is not a valid IPv4 CIDR (expected e.g. 10.0.0.0/24)."
            )));
        }
        return Ok(());
    }
    if field != "hostnamePattern" {
        return Err(DbError::BadData(format!(
            "{field} is not a supported network site assignment condition."
        )));
    }
    if !HOSTNAME_OPERATORS.contains(&operator) {
        return Err(DbError::BadData(format!(
            "{operator} is not supported for Hostname Pattern."
        )));
    }
    if js::length(&value) > patterns::MAX_HOSTNAME_PATTERN_LENGTH {
        return Err(DbError::BadData(format!(
            "Hostname Pattern cannot exceed {} characters.",
            patterns::MAX_HOSTNAME_PATTERN_LENGTH
        )));
    }
    Ok(())
}

/// `NetworkSiteAssignmentRuleService.validateCriteria`: a rule with no condition would match
/// nothing (or read as "match everything" to a future maintainer), so it is refused, as is a
/// condition the rule engine cannot evaluate.
pub fn validate_site_assignment_rule(
    rule_criteria: Option<&Value>,
    subnet_cidr: Option<&Value>,
    hostname_pattern: Option<&Value>,
) -> Result<(), DbError> {
    if let Some(rule_criteria) = rule_criteria.filter(|value| !value.is_null()) {
        if let Some(error) = criteria::validation_error(rule_criteria) {
            return Err(DbError::BadData(error));
        }
        let filters = rule_criteria
            .get("filters")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if filters.is_empty() {
            return Err(DbError::BadData(
                "At least one network site assignment condition is required.".to_string(),
            ));
        }
        for filter in filters.iter().filter_map(Value::as_object) {
            check_site_assignment_filter(filter)?;
        }
        return Ok(());
    }
    let subnet_cidr = column_text(subnet_cidr);
    let hostname_pattern = column_text(hostname_pattern);
    if subnet_cidr.is_empty() && hostname_pattern.is_empty() {
        return Err(DbError::BadData(
            "At least one of Subnet CIDR or Hostname Pattern is required.".to_string(),
        ));
    }
    if !subnet_cidr.is_empty() && !patterns::is_valid_cidr(&subnet_cidr) {
        return Err(DbError::BadData(format!(
            "{subnet_cidr} is not a valid IPv4 CIDR (expected e.g. 10.0.0.0/24)."
        )));
    }
    Ok(())
}

/// The columns a site assignment rule matches devices by.
const SITE_ASSIGNMENT_CRITERIA_KEYS: &[&str] = &["criteria", "subnetCidr", "hostnamePattern"];

/// The hooks of `NetworkSiteAssignmentRule`: its conditions are checked when it is saved - at
/// least one, valid IPv4 ranges, supported fields and operators, and hostname patterns of a
/// sane length. That its site is one of the project's is the check every write of it gets
/// (`ou_model_hooks::service_references`).
#[derive(Debug, Default)]
pub struct NetworkSiteAssignmentRuleHooks;

#[async_trait]
impl ModelHooks for NetworkSiteAssignmentRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_site_assignment_rule(
            create_by.data.get("criteria"),
            create_by.data.get("subnetCidr"),
            create_by.data.get("hostnamePattern"),
        )?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !SITE_ASSIGNMENT_CRITERIA_KEYS
            .iter()
            .any(|key| update_by.data.contains_key(*key))
        {
            return Ok(OnUpdate::new(update_by));
        }
        // The update may clear one condition while the other is only on the stored row: each
        // rule it writes is checked as it will be.
        let select: Map<String, Value> = SITE_ASSIGNMENT_CRITERIA_KEYS
            .iter()
            .map(|key| ((*key).to_string(), Value::Bool(true)))
            .collect();
        let existing = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for rule in &existing {
            let column = |key: &str| {
                if update_by.data.contains_key(key) {
                    update_by.data.get(key)
                } else {
                    rule.get(key)
                }
            };
            validate_site_assignment_rule(
                column("criteria"),
                column("subnetCidr"),
                column("hostnamePattern"),
            )?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ---------------------------------------------------------------------------
// Hidden map nodes: NetworkTopologySuppressionService
// ---------------------------------------------------------------------------

/// The hooks of `NetworkTopologySuppression`: a hidden node's key is trimmed and required, and
/// hiding a node twice - a second click, two people on the same map - is refused rather than
/// quietly making a second row that would then need deleting twice to show the node again.
#[derive(Debug, Default)]
pub struct NetworkTopologySuppressionHooks;

#[async_trait]
impl ModelHooks for NetworkTopologySuppressionHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let node_key = text(&create_by.data, "nodeKey")
            .map(|key| js::trim(key).to_string())
            .filter(|key| !key.is_empty())
            .ok_or_else(|| DbError::BadData(NODE_KEY_REQUIRED_MESSAGE.to_string()))?;
        create_by
            .data
            .insert("nodeKey".to_string(), Value::String(node_key.clone()));
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .ok_or_else(|| DbError::BadData("Project ID is required.".to_string()))?;
        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(project_id));
        query.insert("nodeKey".to_string(), Value::String(node_key));
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let existing = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&select),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?;
        if !existing.rows.is_empty() {
            return Err(DbError::BadData(NODE_ALREADY_HIDDEN_MESSAGE.to_string()));
        }
        Ok(OnCreate::new(create_by))
    }
}

// ---------------------------------------------------------------------------
// A site's status history: NetworkSiteStatusTimelineService
// ---------------------------------------------------------------------------

/// `DatabaseService.getOneRowIdNamedBy`: the one row a write names by its id, when it does.
fn one_row_id_named_by(query: &Map<String, Value>) -> Option<Uuid> {
    match query.get("_id")? {
        Value::String(id) if !js::trim(id).is_empty() => Uuid::parse_str(js::trim(id)).ok(),
        Value::Object(id) if id.get("_type").and_then(Value::as_str) == Some("ObjectID") => id
            .get("value")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(js::trim(id)).ok()),
        _ => None,
    }
}

/// The rows of `$1` that stay (`StateTimelineRowsKept.sqlForRowKept`), with `$2` the oldest
/// moment of the history kept in full: each reads only the first live row of its site after it.
const KEPT_SITE_STATUS_ROWS: &str = r#"SELECT "keptRow"."_id" FROM "NetworkSiteStatusTimeline" AS "keptRow"
WHERE "keptRow"."_id" = ANY($1::uuid[])
  AND "keptRow"."deletedAt" IS NULL
  AND NOT (CASE WHEN "keptRow"."endsAt" IS NOT NULL
    THEN ("keptRow"."endsAt" <= $2 AND EXISTS (SELECT 1 FROM "NetworkSiteStatusTimeline" AS "laterRow"
      WHERE "laterRow"."siteId" = "keptRow"."siteId"
        AND "laterRow"."deletedAt" IS NULL
        AND "laterRow"."startsAt" >= "keptRow"."startsAt"
        AND ("laterRow"."startsAt", COALESCE("laterRow"."endsAt", CAST('infinity' AS timestamptz)), "laterRow"."_id")
          > ("keptRow"."startsAt", COALESCE("keptRow"."endsAt", CAST('infinity' AS timestamptz)), "keptRow"."_id")))
    ELSE EXISTS (SELECT 1 FROM "NetworkSiteStatusTimeline" AS "laterRow"
      WHERE "laterRow"."siteId" = "keptRow"."siteId"
        AND "laterRow"."deletedAt" IS NULL
        AND "laterRow"."startsAt" >= "keptRow"."startsAt"
        AND ("laterRow"."startsAt", COALESCE("laterRow"."endsAt", CAST('infinity' AS timestamptz)), "laterRow"."_id")
          > ("keptRow"."startsAt", COALESCE("keptRow"."endsAt", CAST('infinity' AS timestamptz)), "keptRow"."_id")
        AND "laterRow"."startsAt" <= $2)
  END)"#;

/// Which of `ids` a delete leaves (`StateTimelineRowsKept.forTable("NetworkSiteStatusTimeline")`):
/// each site's current row, and every row that covers part of the last 90 days. A row comes
/// after another of its site when it starts later, or starts at the same moment and ends later
/// - an open row last - or, alike in both, has the greater id; a row is over when a later row
/// exists and it ended by the oldest moment kept, or, open, the row after it started by then.
/// A row with no start is kept: nothing can be said of what it covers.
async fn kept_site_status_rows(
    ctx: HookContext<'_>,
    ids: &[Uuid],
) -> Result<HashSet<Uuid>, DbError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let pool = ctx.service.primary_pool().ok_or_else(|| {
        DbError::Database(
            "A site's status history is read from PostgreSQL, which this server has none of."
                .to_string(),
        )
    })?;
    let kept_from = Utc::now() - ChronoDuration::days(KEPT_STATUS_HISTORY_DAYS);
    let kept: Vec<Uuid> = sqlx::query_scalar(KEPT_SITE_STATUS_ROWS)
        .bind(ids)
        .bind(kept_from)
        .fetch_all(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(kept.into_iter().collect())
}

/// The hooks of `NetworkSiteStatusTimeline`, a network site's status history: one row per
/// change of its rolled-up status, from which its uptime and its Status Timeline page are worked
/// out. A delete only ever trims the old end: a delete by query leaves each site's current
/// status and every event that covers part of the last 90 days, and a delete of one of those by
/// its id is refused, as nobody corrects this history by hand.
#[derive(Debug, Default)]
pub struct NetworkSiteStatusTimelineHooks;

#[async_trait]
impl ModelHooks for NetworkSiteStatusTimelineHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        if one_row_id_named_by(&delete_by.query).is_some() {
            let found = ctx
                .service
                .find_one_row_and_hold_delete_to_it(ctx.table, &mut delete_by, &select)
                .await?;
            let id = found
                .row
                .as_ref()
                .and_then(|row| row.get("_id"))
                .and_then(relation_id::read)
                .and_then(|id| Uuid::parse_str(&id).ok());
            if let Some(id) = id {
                if kept_site_status_rows(ctx, &[id]).await?.contains(&id) {
                    return Err(DbError::BadData(
                        NETWORK_SITE_STATUS_EVENT_KEPT_MESSAGE.to_string(),
                    ));
                }
            }
            return Ok(OnDelete::new(delete_by));
        }
        // A delete by query: only the events that are over.
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(relation_id::read))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        let kept = kept_site_status_rows(ctx, &ids).await?;
        let deletable: Vec<Value> = ids
            .iter()
            .filter(|id| !kept.contains(id))
            .map(|id| Value::String(id.to_string()))
            .collect();
        delete_by.query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": deletable }),
        );
        Ok(OnDelete::new(delete_by))
    }
}

/// Registers the network rules', hidden map nodes' and site status history's hooks.
pub fn register_network_rule_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    let device_rule_patterns: Arc<dyn ModelHooks> = Arc::new(NetworkDeviceRulePatternHooks);
    registry.register("NetworkDeviceLabelRule", Arc::clone(&device_rule_patterns))?;
    registry.register("NetworkDeviceOwnerRule", device_rule_patterns)?;
    registry.register(
        "NetworkDeviceNamingRule",
        Arc::new(NetworkDeviceNamingRuleHooks),
    )?;
    registry.register(
        "NetworkSiteAssignmentRule",
        Arc::new(NetworkSiteAssignmentRuleHooks),
    )?;
    registry.register(
        "NetworkTopologySuppression",
        Arc::new(NetworkTopologySuppressionHooks),
    )?;
    registry.register(
        "NetworkSiteStatusTimeline",
        Arc::new(NetworkSiteStatusTimelineHooks),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn refusal(result: Result<Vec<Value>, DbError>) -> String {
        match result {
            Err(DbError::BadData(message)) => message,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn naming_rules_are_checked_in_nodes_order() {
        assert_eq!(
            refusal(validate_naming_rule(&rule(json!({ "namePattern": "", "vendorPattern": "a(" })))),
            "Vendor is neither a valid regular expression nor a '*' wildcard pattern, so it would never match: a("
        );
        assert_eq!(
            refusal(validate_naming_rule(&rule(json!({ "namePattern": "x", "ipMatchTarget": "10.0.0" })))),
            "\"10.0.0\" is not an IP address range a naming rule can match. Use a CIDR such as 10.48.145.0/24, or octet ranges such as 10.0-255.0-255.150-159, where * is any number (10.*.*.51)."
        );
        assert_eq!(
            refusal(validate_naming_rule(&rule(json!({ "namePattern": "UN{site.code}{lookup}" })))),
            "The name pattern uses {lookup}: add a row to the lookup table, or take {lookup} out of the pattern."
        );
        assert_eq!(
            refusal(validate_naming_rule(&rule(json!({
                "namePattern": "x",
                "lookupKey": "lastIpOctet",
                "lookupEntries": [{ "key": "51", "value": "A" }]
            })))),
            "Put {lookup} in the name pattern where the table's value goes, or clear the table."
        );
        let filters = |filter: Value| {
            rule(json!({
                "namePattern": "x",
                "criteria": { "schemaVersion": 1, "filterCondition": "All", "filters": [filter] }
            }))
        };
        assert_eq!(
            refusal(validate_naming_rule(&filters(
                json!({ "field": "ipMatchTarget", "operator": "Equals", "value": "10.0.0.1" })
            ))),
            "An IP Address condition is \"is in\" or \"is not in\" a range."
        );
        assert_eq!(
            refusal(validate_naming_rule(&filters(
                json!({ "field": "sites", "operator": "HasAnyOf", "value": ["not-an-id"] })
            ))),
            "Pick each site from the list."
        );
        assert_eq!(
            refusal(validate_naming_rule(&filters(
                json!({ "field": "hostname", "operator": "Equals", "value": "a" })
            ))),
            "hostname is not a condition a naming rule can have."
        );
        assert_eq!(
            refusal(validate_naming_rule(&filters(
                json!({ "field": "vendorPattern", "operator": "HasAnyOf", "value": ["a"] })
            ))),
            "HasAnyOf is not a comparison Vendor can use."
        );
        assert!(validate_naming_rule(&filters(
            json!({ "field": "ipMatchTarget", "operator": "MatchesPattern", "value": "10.*.*.51" })
        ))
        .is_ok());
    }

    #[test]
    fn device_rule_patterns_are_refused_with_nodes_words() {
        let refused =
            check_device_rule_patterns(&rule(json!({ "networkDeviceNamePattern": "switch-(01" })));
        assert!(
            matches!(&refused, Err(DbError::BadData(m)) if m == "Network Device Name Pattern \"switch-(01\" is not a valid regular expression, and contains no '*' wildcard to fall back on, so it would never match a network device. Use a regex such as core-switch-.* or a wildcard such as *0664*."),
            "{refused:?}"
        );
        assert!(check_device_rule_patterns(&rule(
            json!({ "networkDeviceDescriptionPattern": "*0664*" })
        ))
        .is_ok());
        assert!(is_valid_uuid("550e8400-E29B-41d4-a716-446655440000"));
        assert!(!is_valid_uuid("550e8400e29b41d4a716446655440000"));
    }
}

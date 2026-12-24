//! The checks Node's services ran when a network rule, a hidden map node or a site's status
//! history was written (`NetworkDeviceLabelRuleService`, `NetworkDeviceOwnerRuleService`,
//! `NetworkDeviceNamingRuleService`, `NetworkSiteAssignmentRuleService`,
//! `NetworkTopologySuppressionService`, `NetworkSiteStatusTimelineService`), as model hooks: a rule that could never match a
//! device is refused while the person is still on its form, and a site's uptime keeps the
//! history it is worked out from.
//!
//! [`register_network_rule_hooks`] registers them; the label and owner rules' own hooks run
//! after the hooks every label and owner rule inherits (`ou_model_hooks::label_and_owner_rules`).

pub mod cidr;
pub mod naming;
pub mod scan_targets;

use crate::monitors_parity::assert_device_template_steps;
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::relation_id;
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_model_hooks::rule_patterns::{Matched, RulePatternHooks};
use ou_model_hooks::service_references::check_import_rule_monitor_template;
use ou_model_hooks::{js, rule_criteria as criteria, rule_patterns as patterns};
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
pub(crate) fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

/// A row's text column, when it holds text.
fn text<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// `ObjectID.isValidUUID`: the 8-4-4-4-12 hex form, in either case.
pub(crate) fn is_valid_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// The hooks of `NetworkDeviceLabelRule` and `NetworkDeviceOwnerRule`
/// (`NetworkDeviceRulePatternValidator`).
const NETWORK_DEVICE_RULE_PATTERNS: RulePatternHooks = RulePatternHooks {
    columns: &[
        ("networkDeviceNamePattern", "Network Device Name Pattern"),
        (
            "networkDeviceDescriptionPattern",
            "Network Device Description Pattern",
        ),
    ],
    matched: Matched {
        what: "a network device",
        regex: "core-switch-.*",
        wildcard: "*0664*",
    },
};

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
        if !cidr::is_valid_cidr(&value) {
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
    if js::length(&value) > cidr::MAX_HOSTNAME_PATTERN_LENGTH {
        return Err(DbError::BadData(format!(
            "Hostname Pattern cannot exceed {} characters.",
            cidr::MAX_HOSTNAME_PATTERN_LENGTH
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
    if !subnet_cidr.is_empty() && !cidr::is_valid_cidr(&subnet_cidr) {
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
/// (an open row last), or, alike in both, has the greater id; a row is over when a later row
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

// ---------------------------------------------------------------------------
// Links between devices: NetworkDeviceLinkService
// ---------------------------------------------------------------------------

const FROM_DEVICE_KEYS: &[&str] = &["fromDeviceId", "fromDevice"];
const TO_DEVICE_KEYS: &[&str] = &["toDeviceId", "toDevice"];
const PARENT_DEVICE_KEYS: &[&str] = &["parentDeviceId", "parentDevice"];

/// `NetworkDeviceLinkService`'s refusal of a link to another project's device or none.
pub const LINK_DEVICES_NOT_IN_PROJECT_MESSAGE: &str =
    "Both devices must exist and belong to this project.";
/// A link from a device to itself.
pub const LINK_TO_ITSELF_MESSAGE: &str = "A device cannot be linked to itself.";
/// A declared parent that is not on the link.
pub const LINK_PARENT_NOT_AN_END_MESSAGE: &str =
    "The parent device must be one of the two devices this link connects.";

/// `sameDeviceId`: ids compared the way Postgres compares a `uuid`, without regard to case.
fn same_device(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// `assertParentIsAnEnd`: a declared parent has to be one of the two devices the link connects.
fn check_parent_is_an_end(parent: Option<&str>, from: &str, to: &str) -> Result<(), DbError> {
    match parent {
        Some(parent) if !same_device(parent, from) && !same_device(parent, to) => {
            Err(DbError::BadData(LINK_PARENT_NOT_AN_END_MESSAGE.to_string()))
        }
        _ => Ok(()),
    }
}

/// The ids of `ids` that are devices of `project`, lower-cased.
async fn devices_of_project(
    ctx: HookContext<'_>,
    ids: &[String],
    project: &str,
) -> Result<HashSet<String>, DbError> {
    let table = find_table("NetworkDevice")
        .ok_or_else(|| DbError::Database("NetworkDevice table metadata missing.".to_string()))?;
    let query = json!({
        "_id": { "_type": "Includes", "value": ids },
        "projectId": project,
    });
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let found = ctx
        .service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            None,
            0,
            u32::try_from(ids.len()).unwrap_or(u32::MAX).max(1),
            &root_no_hooks(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(relation_id::read))
        .map(|id| id.to_ascii_lowercase())
        .collect())
}

/// The hooks of `NetworkDeviceLink`: a device is never linked to itself - the map would drop
/// the edge and the row would be invisible - and a declared parent is one of the link's two
/// ends, on create and on every update that moves an end or the parent. Both ends are the
/// project's devices.
#[derive(Debug, Default)]
pub struct NetworkDeviceLinkHooks;

#[async_trait]
impl ModelHooks for NetworkDeviceLinkHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let from = relation_id::read_consistent(data, FROM_DEVICE_KEYS, "From Device")?;
        let to = relation_id::read_consistent(data, TO_DEVICE_KEYS, "To Device")?;
        let (Some(from), Some(to)) = (from, to) else {
            return Err(DbError::BadData(
                "A link needs a device at each end.".to_string(),
            ));
        };
        if same_device(&from, &to) {
            return Err(DbError::BadData(LINK_TO_ITSELF_MESSAGE.to_string()));
        }
        let project = data
            .get("projectId")
            .and_then(relation_id::read)
            .ok_or_else(|| DbError::BadData("Project ID is required.".to_string()))?;
        let ends = [from.clone(), to.clone()];
        if devices_of_project(ctx, &ends, &project).await?.len() != 2 {
            return Err(DbError::BadData(
                LINK_DEVICES_NOT_IN_PROJECT_MESSAGE.to_string(),
            ));
        }
        let parent = relation_id::read_consistent(data, PARENT_DEVICE_KEYS, "Parent Device")?;
        check_parent_is_an_end(parent.as_deref(), &from, &to)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let written = |keys: &[&str]| keys.iter().any(|key| update_by.data.contains_key(*key));
        if !written(FROM_DEVICE_KEYS) && !written(TO_DEVICE_KEYS) && !written(PARENT_DEVICE_KEYS) {
            return Ok(OnUpdate::new(update_by));
        }
        let data = &update_by.data;
        let written_from = relation_id::read_consistent(data, FROM_DEVICE_KEYS, "From Device")?;
        let written_to = relation_id::read_consistent(data, TO_DEVICE_KEYS, "To Device")?;
        let written_parent =
            relation_id::read_consistent(data, PARENT_DEVICE_KEYS, "Parent Device")?;
        // Writing the parent with nothing in it clears the hierarchy back to a peer link: the
        // key's presence, not its value, decides whether the stored parent still applies.
        let is_parent_written = written(PARENT_DEVICE_KEYS);
        let select: Map<String, Value> = [
            "_id",
            "projectId",
            "fromDeviceId",
            "toDeviceId",
            "parentDeviceId",
        ]
        .iter()
        .map(|key| ((*key).to_string(), Value::Bool(true)))
        .collect();
        let links = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        // An end that moved is held to the project as on create: the foreign key is global.
        let mut moved: Vec<String> = Vec::new();
        for end in [&written_from, &written_to].into_iter().flatten() {
            if !moved.iter().any(|seen| same_device(seen, end)) {
                moved.push(end.clone());
            }
        }
        if !moved.is_empty() && !links.is_empty() {
            let mut projects: Vec<String> = Vec::new();
            for project in update_by.props.normalized_tenant_id().into_iter().chain(
                links
                    .iter()
                    .filter_map(|link| link.get("projectId").and_then(relation_id::read)),
            ) {
                if !projects
                    .iter()
                    .any(|seen| seen.eq_ignore_ascii_case(&project))
                {
                    projects.push(project);
                }
            }
            if projects.is_empty() {
                return Err(DbError::BadData(
                    LINK_DEVICES_NOT_IN_PROJECT_MESSAGE.to_string(),
                ));
            }
            for project in &projects {
                let found = devices_of_project(ctx, &moved, project).await?;
                if moved
                    .iter()
                    .any(|id| !found.contains(&id.to_ascii_lowercase()))
                {
                    return Err(DbError::BadData(
                        LINK_DEVICES_NOT_IN_PROJECT_MESSAGE.to_string(),
                    ));
                }
            }
        }
        for link in &links {
            let from = written_from
                .clone()
                .or_else(|| link.get("fromDeviceId").and_then(relation_id::read));
            let to = written_to
                .clone()
                .or_else(|| link.get("toDeviceId").and_then(relation_id::read));
            let parent = if is_parent_written {
                written_parent.clone()
            } else {
                link.get("parentDeviceId").and_then(relation_id::read)
            };
            // A row with a missing end has no invariant to check.
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            if same_device(&from, &to) {
                return Err(DbError::BadData(LINK_TO_ITSELF_MESSAGE.to_string()));
            }
            check_parent_is_an_end(parent.as_deref(), &from, &to)?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ---------------------------------------------------------------------------
// Discovered devices: NetworkEndpointService
// ---------------------------------------------------------------------------

/// `EDIT_KEEPING_COLUMNS`: the columns whose change by a person keeps a device on the
/// Discovered Devices list for good - everything a person may change on one but its
/// classification.
pub const EDIT_KEEPING_COLUMNS: &[&str] = &["vendor", "ipAddress", "siteId", "site"];

/// The hooks of `NetworkEndpoint`: a device a person added, or whose vendor, address or site a
/// person changed, stays on the Discovered Devices list however long nothing sees it (issue
/// #6389) - its `editedAt` says when. Stamped on every create and such update a person, an API
/// key or a workflow makes, never on the server's own writes, once the write passed every
/// permission check: no caller may write the column itself.
#[derive(Debug, Default)]
pub struct NetworkEndpointHooks;

#[async_trait]
impl ModelHooks for NetworkEndpointHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if !on_create.create_by.props.is_root {
            on_create.create_by.data.insert(
                "editedAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }
        Ok(())
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let keeps_the_device = EDIT_KEEPING_COLUMNS
            .iter()
            .any(|column| update_by.data.contains_key(*column));
        if !update_by.props.is_root && keeps_the_device {
            update_by.data.insert(
                "editedAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Auto-import rules: NetworkDeviceAutoImportRuleService
// ---------------------------------------------------------------------------

/// `DISCOVERY_IMPORT_POLLING_INTERVALS_IN_MINUTES`.
const POLLING_INTERVALS_IN_MINUTES: &[f64] = &[1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0];

/// `DISCOVERY_IMPORT_POLLING_INTERVAL_REFUSAL`.
pub const POLLING_INTERVAL_REFUSAL: &str =
    "Pick how often devices are checked: every 1, 2, 5, 10, 15, 30 or 60 minutes.";

/// `DEVICE_MONITOR_TEMPLATE_TYPES`: a Network Device template's monitor reads each imported
/// device's polls; a Ping, IP, Port or NTP template's checks each device's address; a Website,
/// API or SSL Certificate template's checks its URL with the device's address as the host.
const DEVICE_MONITOR_TEMPLATE_TYPES: &[&str] = &[
    "Network Device",
    "Ping",
    "IP",
    "Port",
    "NTP",
    "Website",
    "API",
    "SSL Certificate",
];

/// `DEVICE_MONITOR_TEMPLATE_TYPE_REFUSAL`.
pub const DEVICE_MONITOR_TEMPLATE_TYPE_REFUSAL: &str = "Pick a Network Device, Ping, IP, Port, NTP, Website, API or SSL Certificate monitor template: a monitor made from any other kind cannot check a device.";

/// A template a network alert policy provisions monitors from.
pub const TEMPLATE_USED_BY_ALERT_POLICY_MESSAGE: &str =
    "This Monitor Template is used by a network alert policy; pick a different template.";

/// `MAX_RESULT_AGE_IN_HOURS` of the auto-import engine: results older than this are never
/// auto-imported.
const MAX_RESULT_AGE_IN_HOURS: i64 = 24;
/// `MAX_SCANS_REARMED_PER_RULE_WRITE`.
const MAX_SCANS_REARMED_PER_RULE_WRITE: i64 = 100;
/// `DISCOVERY_SCAN_IMPORTABLE_STATUSES`: a scan that is still sweeping counts.
const DISCOVERY_SCAN_IMPORTABLE_STATUSES: &[&str] = &["Completed", "In Progress"];

pub(crate) const MONITOR_TEMPLATE_KEYS: &[&str] = &["monitorTemplateId", "monitorTemplate"];

/// `readDiscoveryImportPollingInterval`: one of the intervals the import offers, or nothing
/// (the devices' default). Refused, never rounded.
fn check_polling_interval(value: Option<&Value>) -> Result<(), DbError> {
    let minutes = match value {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(text)) if text.is_empty() => return Ok(()),
        Some(Value::String(text)) => js::string_to_number(js::trim(text)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(_) => f64::NAN,
    };
    if POLLING_INTERVALS_IN_MINUTES.contains(&minutes) {
        Ok(())
    } else {
        Err(DbError::BadData(POLLING_INTERVAL_REFUSAL.to_string()))
    }
}

/// `validateOidPattern`: a sysObjectID condition is an OID prefix or a `*` wildcard OID -
/// digits, dots and `*` only, after an optional leading dot.
fn check_oid_pattern(pattern: &str) -> Result<(), DbError> {
    if pattern.is_empty() {
        return Ok(());
    }
    // `^\.?[\d.*]+$`: digits, dots and stars, one at least.
    if pattern
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == '*')
    {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "System Object ID Pattern must be an OID prefix (1.3.6.1.4.1.9) or a '*' wildcard OID pattern (1.3.6.1.4.1.9.*) — digits, dots and '*' only: {pattern}"
    )))
}

/// A Host IP condition: well-formed in a scan target's notation, whatever its size - matching
/// an address against 10.0.0.0/8 is a containment check, not a sweep.
fn check_host_ip_condition(target: &str) -> Result<(), DbError> {
    if scan_targets::is_valid(target) {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "\"{target}\" is not a valid Host IP condition. Use CIDR notation (e.g. 192.168.1.0/24) or octet-range notation, where any octet may be an inclusive low-high range (e.g. 10.16-22.0-255.51-66)."
    )))
}

/// `validateCriteria`: a rule with no condition would match nothing - and read as "match
/// everything" to whoever finds it later - and one that can never match is refused.
pub fn validate_auto_import_criteria(rule: &PgRow) -> Result<(), DbError> {
    if let Some(rule_criteria) = rule.get("criteria").filter(|value| !value.is_null()) {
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
                "At least one auto-import match condition is required.".to_string(),
            ));
        }
        for filter in filters.iter().filter_map(Value::as_object) {
            let field = filter
                .get("field")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if ![
                "ipMatchTarget",
                "sysNamePattern",
                "sysDescrPattern",
                "sysObjectIdPattern",
            ]
            .contains(&field)
            {
                return Err(DbError::BadData(format!(
                    "Unsupported auto-import match condition: {field}"
                )));
            }
            let value = filter.get("value").unwrap_or(&Value::Null);
            if value.is_array() {
                return Err(DbError::BadData(format!(
                    "{field} requires a text comparison operator."
                )));
            }
            let operator = filter
                .get("operator")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !criteria::operator::PATTERN.contains(&operator) {
                continue;
            }
            let pattern = js::trim(&js::to_string(value)).to_string();
            match field {
                "ipMatchTarget" => check_host_ip_condition(&pattern)?,
                "sysObjectIdPattern" => check_oid_pattern(&pattern)?,
                "sysNamePattern" => check_naming_pattern("System Name Pattern", &pattern)?,
                _ => check_naming_pattern("System Description Pattern", &pattern)?,
            }
        }
        return Ok(());
    }
    let ip_match_target = column_text(rule.get("ipMatchTarget"));
    let sys_name = column_text(rule.get("sysNamePattern"));
    let sys_descr = column_text(rule.get("sysDescrPattern"));
    let sys_object_id = column_text(rule.get("sysObjectIdPattern"));
    if ip_match_target.is_empty()
        && sys_name.is_empty()
        && sys_descr.is_empty()
        && sys_object_id.is_empty()
    {
        return Err(DbError::BadData(
            "At least one of Host IP Is In, System Name Pattern, System Description Pattern, or System Object ID Pattern is required."
                .to_string(),
        ));
    }
    if !ip_match_target.is_empty() {
        check_host_ip_condition(&ip_match_target)?;
    }
    check_naming_pattern("System Name Pattern", &sys_name)?;
    check_naming_pattern("System Description Pattern", &sys_descr)?;
    check_oid_pattern(&sys_object_id)
}

/// The monitor template a rule names, when it is one a device's monitor can be made from and no
/// network alert policy provisions monitors from (`validateMonitorTemplateSelection`, beyond
/// what every write of a rule checks of it: its project, the caller, an exclusion rule).
async fn check_monitor_template_for_devices(
    ctx: HookContext<'_>,
    template: &str,
    project: &str,
) -> Result<(), DbError> {
    let table = find_table("MonitorTemplate")
        .ok_or_else(|| DbError::Database("MonitorTemplate table metadata missing.".to_string()))?;
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
        ("monitorType".to_string(), Value::Bool(true)),
        ("monitorSteps".to_string(), Value::Bool(true)),
    ]);
    let query = json!({ "_id": template, "projectId": project });
    let found = ctx
        .service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?;
    let Some(template_row) = found.rows.first() else {
        // A template that is not the project's is refused by the check every write gets.
        return Ok(());
    };
    let monitor_type = template_row
        .get("monitorType")
        .and_then(Value::as_str)
        .filter(|kind| DEVICE_MONITOR_TEMPLATE_TYPES.contains(kind))
        .ok_or_else(|| DbError::BadData(DEVICE_MONITOR_TEMPLATE_TYPE_REFUSAL.to_string()))?;
    assert_device_template_steps(monitor_type, template_row.get("monitorSteps"))
        .map_err(|refusal| DbError::BadData(refusal.to_string()))?;
    let policies = find_table("NetworkAlertPolicy").ok_or_else(|| {
        DbError::Database("NetworkAlertPolicy table metadata missing.".to_string())
    })?;
    let query = json!({ "projectId": project, "monitorTemplateId": template });
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let found = ctx
        .service
        .find_by(
            policies,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?;
    if !found.rows.is_empty() {
        return Err(DbError::BadData(
            TEMPLATE_USED_BY_ALERT_POLICY_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// `rearmRecentScansForRuleChange`: hands the project's recent scan results back to the
/// auto-import sweep, so a rule that can import does not wait for the next scan to prove it
/// (issue #3487). Only fresh results, the newest first; one column, and no device, is written.
async fn rearm_recent_scans(ctx: HookContext<'_>, project: Uuid) -> Result<u64, DbError> {
    let pool = ctx.service.primary_pool().ok_or_else(|| {
        DbError::Database(
            "Discovery scans are read from PostgreSQL, which this server has none of.".to_string(),
        )
    })?;
    let since = Utc::now() - ChronoDuration::hours(MAX_RESULT_AGE_IN_HOURS);
    let rearmed = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan" SET "autoImportProcessedAt" = NULL
           WHERE "_id" IN (
             SELECT "_id" FROM "NetworkDeviceDiscoveryScan"
             WHERE "projectId" = $1
               AND "status" = ANY($2)
               AND "autoImportProcessedAt" IS NOT NULL
               AND ("completedAt" >= $3 OR "completedAt" IS NULL)
               AND "deletedAt" IS NULL
             ORDER BY "completedAt" DESC NULLS LAST
             LIMIT $4
           )"#,
    )
    .bind(project)
    .bind(
        DISCOVERY_SCAN_IMPORTABLE_STATUSES
            .iter()
            .map(|status| (*status).to_string())
            .collect::<Vec<_>>(),
    )
    .bind(since)
    .bind(MAX_SCANS_REARMED_PER_RULE_WRITE)
    .execute(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(rearmed.rows_affected())
}

/// `rearmRecentScansForRules`: once per project however many of its rules one write touched,
/// for the rules that can newly take a host - enabled, and not an exclusion. Never fails the
/// write: a re-arm that could not run costs a delay until the next scan result.
async fn rearm_for_rules(ctx: HookContext<'_>, rules: &[PgRow]) {
    let mut projects: Vec<Uuid> = Vec::new();
    for rule in rules {
        if rule.get("isEnabled") == Some(&Value::Bool(false))
            || rule.get("isExclusion") == Some(&Value::Bool(true))
        {
            continue;
        }
        let Some(project) = rule
            .get("projectId")
            .and_then(relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
        else {
            continue;
        };
        if !projects.contains(&project) {
            projects.push(project);
        }
    }
    for project in projects {
        if let Err(error) = rearm_recent_scans(ctx, project).await {
            tracing::error!(%project, %error, "Error re-arming discovery scan results after an auto-import rule was written.");
        }
    }
}

/// What an update of a rule hands to its success hook: whether it changed what the rule claims.
struct AutoImportRuleUpdatePlan {
    is_rule_reach_changed: bool,
}

/// The hooks of `NetworkDeviceAutoImportRule`: a condition that can only ever match nothing is
/// refused where the person can see it, the polling interval is one the import offers, the
/// monitor template is one a device's monitor can be made from and no alert policy's, and a
/// rule that can import hands the project's recent scan results back to the sweep.
#[derive(Debug, Default)]
pub struct NetworkDeviceAutoImportRuleHooks;

const AUTO_IMPORT_CRITERIA_KEYS: &[&str] = &[
    "ipMatchTarget",
    "sysNamePattern",
    "sysDescrPattern",
    "sysObjectIdPattern",
    "criteria",
];

#[async_trait]
impl ModelHooks for NetworkDeviceAutoImportRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_auto_import_criteria(&create_by.data)?;
        check_polling_interval(create_by.data.get("pollingIntervalInMinutes"))?;
        let template = relation_id::read_consistent(
            &create_by.data,
            MONITOR_TEMPLATE_KEYS,
            "Monitor Template",
        )?;
        let project = create_by
            .props
            .normalized_tenant_id()
            .or_else(|| create_by.data.get("projectId").and_then(relation_id::read));
        let is_exclusion = create_by.data.get("isExclusion") == Some(&Value::Bool(true));
        if let (Some(template), Some(project), false) = (template, project, is_exclusion) {
            check_monitor_template_for_devices(ctx, &template, &project).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let mut rule = created.clone();
        if !rule.contains_key("projectId") {
            if let Some(project) = on_create.create_by.props.normalized_tenant_id() {
                rule.insert("projectId".to_string(), Value::String(project));
            }
        }
        rearm_for_rules(ctx, std::slice::from_ref(&rule)).await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let has = |key: &str| update_by.data.contains_key(key);
        if has("pollingIntervalInMinutes") {
            check_polling_interval(update_by.data.get("pollingIntervalInMinutes"))?;
        }
        let is_criteria_change = AUTO_IMPORT_CRITERIA_KEYS.iter().any(|key| has(key));
        let is_template_written = MONITOR_TEMPLATE_KEYS.iter().any(|key| has(key));
        let is_provisioning_change = is_template_written || has("isExclusion") || has("isEnabled");
        let plan = AutoImportRuleUpdatePlan {
            is_rule_reach_changed: is_criteria_change
                || is_provisioning_change
                || has("includePingOnlyHosts"),
        };
        if !is_criteria_change && !is_provisioning_change {
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(plan),
            ));
        }
        let select: Map<String, Value> = [
            "_id",
            "projectId",
            "criteria",
            "ipMatchTarget",
            "sysNamePattern",
            "sysDescrPattern",
            "sysObjectIdPattern",
            "isExclusion",
            "isEnabled",
            "monitorTemplateId",
        ]
        .iter()
        .map(|key| ((*key).to_string(), Value::Bool(true)))
        .collect();
        let rules = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let data = &update_by.data;
        let written_template =
            relation_id::read_consistent(data, MONITOR_TEMPLATE_KEYS, "Monitor Template")?;
        for rule in &rules {
            if is_criteria_change {
                let state: PgRow = AUTO_IMPORT_CRITERIA_KEYS
                    .iter()
                    .filter_map(|key| {
                        let value = if data.contains_key(*key) {
                            data.get(*key)
                        } else {
                            rule.get(*key)
                        };
                        value.map(|value| ((*key).to_string(), value.clone()))
                    })
                    .collect();
                validate_auto_import_criteria(&state)?;
            }
            let is_enabled = if data.contains_key("isEnabled") {
                data.get("isEnabled") == Some(&Value::Bool(true))
            } else {
                rule.get("isEnabled") == Some(&Value::Bool(true))
            };
            let stored_template = rule.get("monitorTemplateId").and_then(relation_id::read);
            let is_criteria_change_on_enabled_template_rule =
                is_criteria_change && stored_template.is_some() && is_enabled;
            if !is_provisioning_change && !is_criteria_change_on_enabled_template_rule {
                continue;
            }
            let template = if is_template_written {
                written_template.clone()
            } else {
                stored_template
            };
            let is_only_disabling = data.contains_key("isEnabled")
                && data.get("isEnabled") == Some(&Value::Bool(false))
                && !is_template_written
                && !data.contains_key("isExclusion");
            let is_exclusion = if data.contains_key("isExclusion") {
                data.get("isExclusion") == Some(&Value::Bool(true))
            } else {
                rule.get("isExclusion") == Some(&Value::Bool(true))
            };
            let project = update_by
                .props
                .normalized_tenant_id()
                .or_else(|| rule.get("projectId").and_then(relation_id::read));
            let (Some(template), Some(project), false) = (template, project, is_only_disabling)
            else {
                continue;
            };
            // One the update names is asked for with the other records it names.
            if !is_template_written {
                check_import_rule_monitor_template(
                    ctx.service,
                    &template,
                    Some(&project),
                    is_exclusion,
                    &update_by.props,
                )
                .await?;
            }
            if !is_exclusion {
                check_monitor_template_for_devices(ctx, &template, &project).await?;
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(plan),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let reach_changed = on_update
            .carry_forward
            .get::<AutoImportRuleUpdatePlan>()
            .is_some_and(|plan| plan.is_rule_reach_changed);
        if !reach_changed || updated_ids.is_empty() {
            return Ok(());
        }
        let query = json!({ "_id": { "_type": "Includes", "value": updated_ids.iter().map(Uuid::to_string).collect::<Vec<_>>() } });
        let select: Map<String, Value> = ["_id", "projectId", "isEnabled", "isExclusion"]
            .iter()
            .map(|key| ((*key).to_string(), Value::Bool(true)))
            .collect();
        let rules = ctx
            .service
            .find_by(
                ctx.table,
                query.as_object().cloned().unwrap_or_default(),
                Some(&select),
                None,
                0,
                u32::try_from(updated_ids.len()).unwrap_or(u32::MAX),
                &root_no_hooks(),
                false,
            )
            .await?;
        rearm_for_rules(ctx, &rules.rows).await;
        Ok(())
    }
}

/// Registers the network rules', hidden map nodes' and site status history's hooks.
pub fn register_network_rule_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    let device_rule_patterns: Arc<dyn ModelHooks> = Arc::new(NETWORK_DEVICE_RULE_PATTERNS);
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
    registry.register("NetworkDeviceLink", Arc::new(NetworkDeviceLinkHooks))?;
    registry.register("NetworkEndpoint", Arc::new(NetworkEndpointHooks))?;
    registry.register(
        "NetworkDeviceAutoImportRule",
        Arc::new(NetworkDeviceAutoImportRuleHooks),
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
        let refused = NETWORK_DEVICE_RULE_PATTERNS
            .check(&rule(json!({ "networkDeviceNamePattern": "switch-(01" })));
        assert!(
            matches!(&refused, Err(DbError::BadData(m)) if m == "Network Device Name Pattern \"switch-(01\" is not a valid regular expression, and contains no '*' wildcard to fall back on, so it would never match a network device. Use a regex such as core-switch-.* or a wildcard such as *0664*."),
            "{refused:?}"
        );
        assert!(NETWORK_DEVICE_RULE_PATTERNS
            .check(&rule(
                json!({ "networkDeviceDescriptionPattern": "*0664*" })
            ))
            .is_ok());
        assert!(is_valid_uuid("550e8400-E29B-41d4-a716-446655440000"));
        assert!(!is_valid_uuid("550e8400e29b41d4a716446655440000"));
    }

    #[test]
    fn naming_rule_filters_cover_ip_sites_and_text_edge_cases() {
        let with_filter = |filter: Value| {
            rule(json!({
                "namePattern": "SW-{nn}",
                "criteria": { "schemaVersion": 1, "filterCondition": "All", "filters": [filter] }
            }))
        };
        assert!(validate_naming_rule(&with_filter(json!({
            "field": "ipMatchTarget",
            "operator": "MatchesPattern",
            "value": ["bad-array"]
        })))
        .is_err());
        assert!(validate_naming_rule(&with_filter(json!({
            "field": "sites",
            "operator": "Equals",
            "value": "not-array"
        })))
        .is_err());
        assert!(validate_naming_rule(&with_filter(json!({
            "field": "sites",
            "operator": "HasAnyOf",
            "value": ["550e8400-e29b-41d4-a716-446655440000"]
        })))
        .is_ok());
        assert!(validate_naming_rule(&with_filter(json!({
            "field": "vendorPattern",
            "operator": "MatchesPattern",
            "value": "cisco("
        })))
        .is_err());
        assert!(validate_naming_rule(&with_filter(json!({
            "field": "vendorPattern",
            "operator": "MatchesPattern",
            "value": "cisco*"
        })))
        .is_ok());
        assert!(validate_naming_rule(&rule(json!({
            "namePattern": "SW-{nn}",
            "criteria": "not-an-object"
        })))
        .is_err());
        assert_eq!(column_text(None), "");
        assert_eq!(column_text(Some(&Value::Null)), "");
        assert_eq!(column_text(Some(&json!("  cisco  "))), "cisco");
        assert_eq!(column_text(Some(&json!(42))), "42");
    }

    #[test]
    fn network_rules_auto_import_criteria_coverage_push() {
        let row = |val: Value| val.as_object().cloned().unwrap_or_default();
        // Legacy columns: empty fails, invalid IP fails, valid succeeds
        assert!(validate_auto_import_criteria(&row(json!({}))).is_err());
        assert!(
            validate_auto_import_criteria(&row(json!({"ipMatchTarget": "not-an-ip"}))).is_err()
        );
        assert!(validate_auto_import_criteria(&row(json!({
            "ipMatchTarget": "10.0.0.0/24",
            "sysNamePattern": "sw-*",
            "sysDescrPattern": "*Cisco*",
            "sysObjectIdPattern": "1.3.6.1.4.1.9.*"
        })))
        .is_ok());

        // Criteria mode: invalid shape, empty filters, unsupported field, array value, non-pattern op, pattern checks
        assert!(validate_auto_import_criteria(&row(json!({"criteria": "bad"}))).is_err());
        assert!(validate_auto_import_criteria(&row(json!({
            "criteria": {"schemaVersion": 1, "filterCondition": "All", "filters": []}
        })))
        .is_err());
        let with_f = |f: Value| {
            row(json!({
                "criteria": {"schemaVersion": 1, "filterCondition": "All", "filters": [f]}
            }))
        };
        assert!(validate_auto_import_criteria(&with_f(json!({
            "field": "unknownField",
            "operator": "Equals",
            "value": "x"
        })))
        .is_err());
        assert!(validate_auto_import_criteria(&with_f(json!({
            "field": "ipMatchTarget",
            "operator": "HasAnyOf",
            "value": ["10.0.0.1"]
        })))
        .is_err());
        assert!(validate_auto_import_criteria(&with_f(json!({
            "field": "sysNamePattern",
            "operator": "Equals",
            "value": "sw-01"
        })))
        .is_ok());
        assert!(validate_auto_import_criteria(&with_f(json!({
            "field": "ipMatchTarget",
            "operator": "MatchesPattern",
            "value": "10.1-2.0.0/24"
        })))
        .is_err());
        assert!(validate_auto_import_criteria(&with_f(json!({
            "field": "ipMatchTarget",
            "operator": "MatchesPattern",
            "value": "10.1-2.0-255.1-254"
        })))
        .is_ok());
        assert!(validate_auto_import_criteria(&with_f(json!({
            "field": "sysObjectIdPattern",
            "operator": "MatchesPattern",
            "value": "1.3.6.1.*"
        })))
        .is_ok());
        assert!(validate_auto_import_criteria(&with_f(json!({
            "field": "sysNamePattern",
            "operator": "MatchesPattern",
            "value": "core-*"
        })))
        .is_ok());
        assert!(validate_auto_import_criteria(&with_f(json!({
            "field": "sysDescrPattern",
            "operator": "MatchesPattern",
            "value": "*Linux*"
        })))
        .is_ok());

        // validate_site_assignment_rule & one_row_id_named_by
        assert!(validate_site_assignment_rule(None, None, None).is_err());
        assert!(validate_site_assignment_rule(None, Some(&json!("bad-cidr")), None).is_err());
        assert!(validate_site_assignment_rule(None, Some(&json!("10.0.0.0/24")), None).is_ok());
        assert!(validate_site_assignment_rule(
            Some(&json!({"schemaVersion": 99, "filterCondition": "All", "filters": []})),
            None,
            None
        )
        .is_err());
        assert!(validate_site_assignment_rule(
            Some(&json!({"schemaVersion": 1, "filterCondition": "All", "filters": []})),
            None,
            None
        )
        .is_err());
        assert!(validate_site_assignment_rule(
            Some(
                &json!({"schemaVersion": 1, "filterCondition": "All", "filters": [
                    {"field": "subnetCidr", "operator": "Equals", "value": "10.0.0.0/24"}
                ]})
            ),
            None,
            None
        )
        .is_err());
        assert!(validate_site_assignment_rule(
            Some(
                &json!({"schemaVersion": 1, "filterCondition": "All", "filters": [
                    {"field": "subnetCidr", "operator": "MatchesPattern", "value": "not-cidr"}
                ]})
            ),
            None,
            None
        )
        .is_err());
        assert!(validate_site_assignment_rule(
            Some(
                &json!({"schemaVersion": 1, "filterCondition": "All", "filters": [
                    {"field": "unknown", "operator": "Equals", "value": "x"}
                ]})
            ),
            None,
            None
        )
        .is_err());
        assert!(validate_site_assignment_rule(
            Some(
                &json!({"schemaVersion": 1, "filterCondition": "All", "filters": [
                    {"field": "hostnamePattern", "operator": "HasAnyOf", "value": ["a"]}
                ]})
            ),
            None,
            None
        )
        .is_err());
        assert!(validate_site_assignment_rule(
            Some(
                &json!({"schemaVersion": 1, "filterCondition": "All", "filters": [
                    {"field": "subnetCidr", "operator": "MatchesPattern", "value": "10.1.0.0/16"},
                    {"field": "hostnamePattern", "operator": "StartsWith", "value": "branch-"}
                ]})
            ),
            None,
            None
        )
        .is_ok());

        let id = Uuid::new_v4();
        assert_eq!(
            one_row_id_named_by(&Map::from_iter([("_id".into(), json!(id.to_string()))])),
            Some(id)
        );
        assert_eq!(
            one_row_id_named_by(&Map::from_iter([(
                "_id".into(),
                json!({"_type": "ObjectID", "value": id.to_string()})
            )])),
            Some(id)
        );
        assert_eq!(
            one_row_id_named_by(&Map::from_iter([("_id".into(), json!(42))])),
            None
        );
    }

    #[tokio::test]
    async fn network_rules_hooks_pg_site_assignment_suppression_and_timeline_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mut hooks = ou_db_pg::PgHookRegistry::new();
        register_network_rule_hooks(&mut hooks)?;
        let service = ou_db_pg::PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig {
                hooks,
                ..ou_db_pg::PgServiceConfig::default()
            },
        );
        let pid = Uuid::new_v4();
        let site_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'NetRules', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("nr-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "depth", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Main', 'main', 0, NOW(), NOW(), 1)"#,
        )
        .bind(site_id)
        .bind(pid)
        .execute(&pool)
        .await?;

        let root = ou_db_pg::InteractionProps::root();

        // 1. NetworkSiteAssignmentRuleHooks create & update validation
        let sar_tbl = ou_db_pg::find_table("NetworkSiteAssignmentRule").ok_or("sar table")?;
        let created_sar = service
            .create(
                sar_tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("siteId".into(), json!(site_id.to_string())),
                    ("name".into(), json!("Branch CIDR")),
                    ("subnetCidr".into(), json!("10.20.0.0/16")),
                ]),
                &root,
                Vec::new(),
            )
            .await?;
        let sar_id = created_sar
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("sar id")?
            .to_string();
        // Clearing subnetCidr without hostnamePattern is refused by on_before_update
        assert!(service
            .update_one_by(
                sar_tbl,
                Map::from_iter([("_id".into(), json!(&sar_id))]),
                Map::from_iter([("subnetCidr".into(), Value::Null)]),
                &root,
            )
            .await
            .is_err());
        // Updating non-criteria column skips criteria check cleanly
        service
            .update_one_by(
                sar_tbl,
                Map::from_iter([("_id".into(), json!(&sar_id))]),
                Map::from_iter([("name".into(), json!("Branch CIDR 2"))]),
                &root,
            )
            .await?;

        // 2. NetworkTopologySuppressionHooks trims key, rejects empty, rejects duplicate
        let sup_tbl = ou_db_pg::find_table("NetworkTopologySuppression").ok_or("sup table")?;
        assert!(service
            .create(
                sup_tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("nodeKey".into(), json!("   ")),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());
        let _ = service
            .create(
                sup_tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("nodeKey".into(), json!("  node-1  ")),
                ]),
                &root,
                Vec::new(),
            )
            .await?;
        assert!(service
            .create(
                sup_tbl,
                Map::from_iter([
                    ("projectId".into(), json!(pid.to_string())),
                    ("nodeKey".into(), json!("node-1")),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());

        // 3. NetworkSiteStatusTimelineHooks refuses deleting current/recent event by ID, allows trimming old event
        let tl_tbl = ou_db_pg::find_table("NetworkSiteStatusTimeline").ok_or("tl table")?;
        let ms_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Healthy', 'healthy', '#00aa00', TRUE, 1, NOW(), NOW(), 1)"#,
        )
        .bind(ms_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        let old_ev = Uuid::new_v4();
        let cur_ev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkSiteStatusTimeline" (
                   "_id", "projectId", "siteId", "monitorStatusId", "startsAt", "endsAt",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $3, $4, $5, NOW() - INTERVAL '180 days', NOW() - INTERVAL '120 days', NOW(), NOW(), 1),
                        ($2, $3, $4, $5, NOW() - INTERVAL '120 days', NULL, NOW(), NOW(), 1)"#,
        )
        .bind(old_ev)
        .bind(cur_ev)
        .bind(pid)
        .bind(site_id)
        .bind(ms_id)
        .execute(&pool)
        .await?;

        // Deleting current row by ID is refused
        assert!(service
            .delete_by(
                tl_tbl,
                DeleteBy::new(
                    Map::from_iter([("_id".into(), json!(cur_ev.to_string()))]),
                    root.clone(),
                ),
            )
            .await
            .is_err());
        // Deleting by query trims only the old event and keeps the current event
        let deleted = service
            .delete_by(
                tl_tbl,
                DeleteBy::new(
                    Map::from_iter([("siteId".into(), json!(site_id.to_string()))]),
                    root.clone(),
                ),
            )
            .await?;
        assert_eq!(deleted, 1);
        Ok(())
    }
}

//! A rule is never widened to everything by a delete: Node's `RuleEmptiedLimits`,
//! `RuleLimitLists` and `RuleEmptiedLimit` (#9066).
//!
//! A rule is limited to records through a list - the incidents of some monitors, the hosts that
//! carry some labels, the runbooks an AI rule may run - and the list is a join table the database
//! empties of a record when the record is deleted (`ON DELETE CASCADE`). An empty list puts no
//! limit at all: "page Payments for Checkout's incidents" became "page Payments for every
//! incident", and an AI rule that may run one runbook could run any of them. So a delete of
//! records some rule can be limited to - every delete goes through `PgService` - switches such a
//! rule off first, and writes on it why (`emptiedLimits`):
//!
//! 1. [`before_delete`], before the `DELETE`: the rules whose list holds one of the records and
//!    no other record that is not deleted are switched off, and noted - one entry per list, with
//!    the records' names. A rule off already is noted only. A match list is read only while the
//!    rule has no conditions of its own (`criteria`), which name records by id and a delete
//!    leaves alone.
//! 2. The `DELETE`. If it fails, [`after_delete_failed`] puts back what step 1 wrote, where
//!    nothing has written over it since.
//! 3. [`after_delete`]: a rule that kept another record at step 1 and lost it before the
//!    `DELETE` is switched off too.
//!
//! Switching such a rule on again is refused while a list its note names is still empty
//! ([`refuse_switch_on_while_emptied`]), unless the same write says what the list holds now - or
//! gives the rule conditions of its own, for a match list. Switching it on clears the note
//! ([`clear_after_switch_on`]).

use crate::metadata::{find_column, find_relation, find_table, join_table_columns};
use crate::DbError;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;
use uuid::Uuid;

/// What a rule's list says about the rule (`RuleLimitListKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleLimitListKind {
    /// What the rule matches: read only while the rule has no conditions of its own.
    Match,
    /// What the rule may use, where an empty list means all of the project's: read whatever the
    /// rule's conditions are.
    Scope,
}

/// A list a rule can be limited to, and the join table that holds it (`RuleLimitList`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleLimitList {
    /// The rule's table: `IncidentOnCallRule`.
    pub rule_table: &'static str,
    /// The rule's column: `monitors`.
    pub list: &'static str,
    /// What the list says about the rule.
    pub kind: RuleLimitListKind,
    /// The join table.
    pub join_table: &'static str,
    /// The join table's column naming the rule.
    pub rule_column: String,
    /// The join table's column naming the record.
    pub record_column: String,
    /// The table of the records the list holds: `Monitor`.
    pub record_table: &'static str,
    /// The list as the rule's form names it: `Monitors`.
    pub title: &'static str,
}

/// The lists among each rule kind's match fields (Node's `RULE_CRITERIA_FIELDS_BY_MODEL`, the
/// fields of it that are lists of records with a join table).
const MATCH_LISTS: &[(&str, &[&str])] = &[
    (
        "AIPostmortemRule",
        &["monitors", "incidentSeverities", "labels", "monitorLabels"],
    ),
    (
        "AlertEpisodeLabelRule",
        &["alertSeverities", "episodeLabels"],
    ),
    (
        "AlertEpisodeOnCallRule",
        &["alertSeverities", "episodeLabels"],
    ),
    (
        "AlertEpisodeOwnerRule",
        &["alertSeverities", "episodeLabels"],
    ),
    (
        "AlertEpisodePrivacyRule",
        &["alertSeverities", "episodeLabels"],
    ),
    (
        "AlertGroupingRule",
        &[
            "monitors",
            "alertSeverities",
            "alertLabels",
            "monitorLabels",
        ],
    ),
    (
        "AlertIncidentRule",
        &[
            "monitors",
            "alertSeverities",
            "alertLabels",
            "monitorLabels",
        ],
    ),
    (
        "AlertLabelRule",
        &[
            "monitors",
            "alertSeverities",
            "alertLabels",
            "monitorLabels",
        ],
    ),
    (
        "AlertOnCallRule",
        &[
            "monitors",
            "alertSeverities",
            "alertLabels",
            "monitorLabels",
        ],
    ),
    (
        "AlertOwnerRule",
        &[
            "monitors",
            "alertSeverities",
            "alertLabels",
            "monitorLabels",
        ],
    ),
    (
        "AlertPrivacyRule",
        &[
            "monitors",
            "alertSeverities",
            "alertLabels",
            "monitorLabels",
        ],
    ),
    ("AlertReminderRule", &["alertSeverities", "labels"]),
    (
        "AutoRemediationRule",
        &[
            "monitors",
            "incidentSeverities",
            "alertSeverities",
            "labels",
            "monitorLabels",
            "services",
            "serviceLabels",
            "dataStoreLabels",
        ],
    ),
    ("CephClusterLabelRule", &["cephClusterLabels"]),
    ("CephClusterOwnerRule", &["cephClusterLabels"]),
    ("CloudResourceLabelRule", &["matchLabels"]),
    ("CloudResourceOwnerRule", &["matchLabels"]),
    ("DashboardLabelRule", &["dashboardLabels"]),
    ("DashboardOwnerRule", &["dashboardLabels"]),
    ("DataAssetLabelRule", &["matchLabels"]),
    ("DataAssetOwnerRule", &["matchLabels"]),
    ("DataStoreLabelRule", &["matchLabels"]),
    ("DataStoreOwnerRule", &["matchLabels"]),
    ("DatabaseServerLabelRule", &["databaseServerLabels"]),
    ("DatabaseServerOwnerRule", &["databaseServerLabels"]),
    ("DockerHostLabelRule", &["dockerHostLabels"]),
    ("DockerHostOwnerRule", &["dockerHostLabels"]),
    ("DockerSwarmClusterLabelRule", &["dockerSwarmClusterLabels"]),
    ("DockerSwarmClusterOwnerRule", &["dockerSwarmClusterLabels"]),
    ("HostLabelRule", &["hostLabels"]),
    ("HostOwnerRule", &["hostLabels"]),
    (
        "IncidentEpisodeLabelRule",
        &["incidentSeverities", "episodeLabels"],
    ),
    (
        "IncidentEpisodeOnCallRule",
        &["incidentSeverities", "episodeLabels"],
    ),
    (
        "IncidentEpisodeOwnerRule",
        &["incidentSeverities", "episodeLabels"],
    ),
    (
        "IncidentEpisodePrivacyRule",
        &["incidentSeverities", "episodeLabels"],
    ),
    (
        "IncidentGroupingRule",
        &[
            "monitors",
            "incidentSeverities",
            "incidentLabels",
            "monitorLabels",
        ],
    ),
    (
        "IncidentLabelRule",
        &[
            "monitors",
            "incidentSeverities",
            "incidentLabels",
            "monitorLabels",
        ],
    ),
    (
        "IncidentOnCallRule",
        &[
            "monitors",
            "incidentSeverities",
            "incidentLabels",
            "monitorLabels",
        ],
    ),
    (
        "IncidentOwnerRule",
        &[
            "monitors",
            "incidentSeverities",
            "incidentLabels",
            "monitorLabels",
        ],
    ),
    (
        "IncidentPrivacyRule",
        &[
            "monitors",
            "incidentSeverities",
            "incidentLabels",
            "monitorLabels",
        ],
    ),
    ("IncidentReminderRule", &["incidentSeverities", "labels"]),
    (
        "IncidentSlaRule",
        &[
            "monitors",
            "incidentSeverities",
            "incidentLabels",
            "monitorLabels",
        ],
    ),
    ("IncomingCallPolicyLabelRule", &["incomingCallPolicyLabels"]),
    ("IncomingCallPolicyOwnerRule", &["incomingCallPolicyLabels"]),
    ("IoTFleetLabelRule", &["iotFleetLabels"]),
    ("IoTFleetOwnerRule", &["iotFleetLabels"]),
    ("KubernetesClusterLabelRule", &["kubernetesClusterLabels"]),
    ("KubernetesClusterOwnerRule", &["kubernetesClusterLabels"]),
    ("MessageQueueLabelRule", &["messageQueueLabels"]),
    ("MessageQueueOwnerRule", &["messageQueueLabels"]),
    ("MonitorLabelRule", &["monitorLabels"]),
    ("MonitorOwnerRule", &["monitorLabels"]),
    ("NetworkDeviceLabelRule", &["networkDeviceLabels"]),
    ("NetworkDeviceNamingRule", &["sites"]),
    ("NetworkDeviceOwnerRule", &["networkDeviceLabels"]),
    ("OnCallDutyPolicyLabelRule", &["onCallDutyPolicyLabels"]),
    ("OnCallDutyPolicyOwnerRule", &["onCallDutyPolicyLabels"]),
    (
        "OnCallDutyPolicyScheduleLabelRule",
        &["onCallDutyPolicyScheduleLabels"],
    ),
    (
        "OnCallDutyPolicyScheduleOwnerRule",
        &["onCallDutyPolicyScheduleLabels"],
    ),
    ("OpenStackCloudLabelRule", &["openStackCloudLabels"]),
    ("OpenStackCloudOwnerRule", &["openStackCloudLabels"]),
    ("PodmanHostLabelRule", &["podmanHostLabels"]),
    ("PodmanHostOwnerRule", &["podmanHostLabels"]),
    ("ProxmoxClusterLabelRule", &["proxmoxClusterLabels"]),
    ("ProxmoxClusterOwnerRule", &["proxmoxClusterLabels"]),
    ("RumApplicationLabelRule", &["matchLabels"]),
    ("RumApplicationOwnerRule", &["matchLabels"]),
    ("RunbookLabelRule", &["runbookLabels"]),
    ("RunbookOwnerRule", &["runbookLabels"]),
    (
        "RunbookRule",
        &[
            "monitors",
            "incidentSeverities",
            "alertSeverities",
            "labels",
            "monitorLabels",
        ],
    ),
    (
        "ScheduledMaintenanceLabelRule",
        &["monitors", "scheduledMaintenanceLabels", "monitorLabels"],
    ),
    (
        "ScheduledMaintenanceOwnerRule",
        &["monitors", "scheduledMaintenanceLabels", "monitorLabels"],
    ),
    ("ScheduledMaintenanceReminderRule", &["labels"]),
    ("ServerlessFunctionLabelRule", &["matchLabels"]),
    ("ServerlessFunctionOwnerRule", &["matchLabels"]),
    ("ServiceLabelRule", &["serviceLabels"]),
    (
        "ServiceLevelObjectiveLabelRule",
        &["serviceLevelObjectiveLabels"],
    ),
    ("ServiceLevelObjectiveMonitorRule", &["monitorLabels"]),
    (
        "ServiceLevelObjectiveOwnerRule",
        &["serviceLevelObjectiveLabels"],
    ),
    ("ServiceOwnerRule", &["serviceLabels"]),
    ("StatusPageLabelRule", &["statusPageLabels"]),
    ("StatusPageMonitorGroupRule", &["monitorGroupLabels"]),
    ("StatusPageMonitorRule", &["monitorLabels"]),
    ("StatusPageOwnerRule", &["statusPageLabels"]),
    ("StorageArrayLabelRule", &["storageArrayLabels"]),
    ("StorageArrayOwnerRule", &["storageArrayLabels"]),
    ("VMwareVCenterLabelRule", &["vmwareVCenterLabels"]),
    ("VMwareVCenterOwnerRule", &["vmwareVCenterLabels"]),
    ("WorkflowLabelRule", &["workflowLabels"]),
    ("WorkflowOwnerRule", &["workflowLabels"]),
    ("XcpNgPoolLabelRule", &["xcpNgPoolLabels"]),
    ("XcpNgPoolOwnerRule", &["xcpNgPoolLabels"]),
];

/// The lists that say what a rule may use, where an empty list means all of the project's
/// (`RULE_SCOPE_LISTS_BY_MODEL`): "Leave empty to let it pick any of the project's runbooks",
/// "...every repository the project has connected", "...all of the project's MCP servers".
const SCOPE_LISTS: &[(&str, &[&str])] = &[(
    "AutoRemediationRule",
    &["runbooks", "codeRepositories", "externalMcpServers"],
)];

/// Every list a rule can be limited to, match lists first (`getRuleLimitLists`): worked out
/// from the models, the rule's relation naming its join table and the records it holds.
static LISTS: LazyLock<Vec<RuleLimitList>> = LazyLock::new(|| {
    let kinds = [
        (MATCH_LISTS, RuleLimitListKind::Match),
        (SCOPE_LISTS, RuleLimitListKind::Scope),
    ];
    let mut lists = Vec::new();
    for (by_rule, kind) in kinds {
        for &(rule_table, fields) in by_rule {
            for &list in fields {
                if let Some(found) = rule_limit_list(rule_table, list, kind) {
                    lists.push(found);
                }
            }
        }
    }
    lists
});

/// The list `list` of the rule kind `rule_table`, when it is a list of records with a join
/// table (`getRuleLimitList`).
fn rule_limit_list(rule_table: &str, list: &str, kind: RuleLimitListKind) -> Option<RuleLimitList> {
    let table = find_table(rule_table)?;
    let relation = find_relation(table, list)?;
    if relation.relation_type != "many-to-many" {
        return None;
    }
    let join_table = relation.join_table?;
    let record_table = find_table(relation.target_table)?;
    let (rule_column, record_column) = join_table_columns(table, relation);
    Some(RuleLimitList {
        rule_table: table.table_name,
        list: relation.property_name,
        kind,
        join_table,
        rule_column,
        record_column,
        record_table: record_table.table_name,
        title: relation.title.unwrap_or(relation.property_name),
    })
}

/// Every list a rule can be limited to.
pub fn rule_limit_lists() -> &'static [RuleLimitList] {
    &LISTS
}

/// The lists that can hold records of `record_table`: none for most tables
/// (`getRuleLimitListsHolding`).
pub fn lists_holding(record_table: &str) -> Vec<&'static RuleLimitList> {
    LISTS
        .iter()
        .filter(|list| list.record_table == record_table)
        .collect()
}

/// The lists of one rule kind (`getRuleLimitListsOf`).
pub fn lists_of(rule_table: &str) -> Vec<&'static RuleLimitList> {
    LISTS
        .iter()
        .filter(|list| list.rule_table == rule_table)
        .collect()
}

// ----------------------------------------------------------------------------
// The note (`Types/Rules/RuleEmptiedLimit`)
// ----------------------------------------------------------------------------

/// The most names an entry keeps; `count` says how many records there were.
pub const RULE_EMPTIED_LIMIT_MAX_NAMES: usize = 5;

/// The longest name an entry keeps, in characters.
pub const RULE_EMPTIED_LIMIT_MAX_NAME_LENGTH: usize = 100;

/// A list a rule was limited to, emptied by deletes: one entry of a rule's `emptiedLimits`.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleEmptiedLimit {
    /// The rule's list that lost the last records it held: `monitors`.
    pub list: String,
    /// The deleted records, by the names they had then - at most
    /// [`RULE_EMPTIED_LIMIT_MAX_NAMES`] of them.
    pub names: Vec<String>,
    /// How many of the list's records were deleted: `names` may hold fewer.
    pub count: u64,
    /// When they were deleted, as an ISO 8601 date.
    pub deleted_at: String,
    /// Whether the delete switched the rule off, or found it off already.
    pub switched_off: bool,
}

impl RuleEmptiedLimit {
    /// The entry as the database holds it.
    pub fn to_json(&self) -> Value {
        json!({
            "list": self.list,
            "names": self.names,
            "count": self.count,
            "deletedAt": self.deleted_at,
            "switchedOff": self.switched_off,
        })
    }

    /// One entry as written (`isRuleEmptiedLimit`), or `None`.
    fn from_json(value: &Value) -> Option<Self> {
        let entry = value.as_object()?;
        let list = entry
            .get("list")?
            .as_str()
            .filter(|list| !list.is_empty())?;
        let names = entry
            .get("names")?
            .as_array()?
            .iter()
            .map(|name| name.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()?;
        let count = entry
            .get("count")?
            .as_f64()
            .filter(|count| count.is_finite())?;
        Some(Self {
            list: list.to_string(),
            names,
            count: count.max(0.0).round() as u64,
            deleted_at: entry.get("deletedAt")?.as_str()?.to_string(),
            switched_off: entry.get("switchedOff")?.as_bool()?,
        })
    }
}

/// A rule's note as the database holds it: its entries, what is not an entry left out
/// (`readRuleEmptiedLimits`). Null and anything else read as no note.
pub fn read_rule_emptied_limits(value: &Value) -> Vec<RuleEmptiedLimit> {
    value
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(RuleEmptiedLimit::from_json)
                .collect()
        })
        .unwrap_or_default()
}

/// A record's name as an entry keeps it: trimmed, and cut to its length
/// (`toRuleEmptiedLimitName`).
fn entry_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.chars().count() > RULE_EMPTIED_LIMIT_MAX_NAME_LENGTH {
        let mut cut: String = trimmed
            .chars()
            .take(RULE_EMPTIED_LIMIT_MAX_NAME_LENGTH - 1)
            .collect();
        cut.push('\u{2026}');
        cut
    } else {
        trimmed.to_string()
    }
}

/// The entry a delete writes for one list: the names of the records it deleted from it (the
/// first ones, in name order), how many, and when (`buildRuleEmptiedLimit`).
pub fn build_rule_emptied_limit(
    list: &str,
    names: &[String],
    deleted_at: DateTime<Utc>,
    switched_off: bool,
) -> RuleEmptiedLimit {
    let mut kept: Vec<String> = names
        .iter()
        .map(|name| entry_name(name))
        .filter(|name| !name.is_empty())
        .collect();
    // In name order as `localeCompare` puts them, letters before their case.
    kept.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| b.cmp(a))
    });
    kept.truncate(RULE_EMPTIED_LIMIT_MAX_NAMES);
    RuleEmptiedLimit {
        list: list.to_string(),
        names: kept,
        count: u64::try_from(names.len().max(1)).unwrap_or(1),
        deleted_at: deleted_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        switched_off,
    }
}

/// A rule's note with new entries added: a list already in it is said once, by its newest
/// entry, which keeps that the rule was switched off if either entry says so
/// (`addRuleEmptiedLimits`).
pub fn add_rule_emptied_limits(
    existing: &Value,
    added: &[RuleEmptiedLimit],
) -> Vec<RuleEmptiedLimit> {
    let mut by_list: Vec<RuleEmptiedLimit> = Vec::new();
    for entry in read_rule_emptied_limits(existing)
        .into_iter()
        .chain(added.iter().cloned())
    {
        match by_list.iter_mut().find(|before| before.list == entry.list) {
            Some(before) => {
                let switched_off = entry.switched_off || before.switched_off;
                *before = RuleEmptiedLimit {
                    switched_off,
                    ..entry
                };
            }
            None => by_list.push(entry),
        }
    }
    by_list
}

/// The names of an entry as a sentence lists them: "Checkout", "Checkout and Billing",
/// "Checkout, Billing and 3 more"; "1 record" or "3 records" for records that had no names
/// (`describeRuleEmptiedLimitNames`).
pub fn describe_rule_emptied_limit_names(limit: &RuleEmptiedLimit) -> String {
    let names: Vec<&str> = limit
        .names
        .iter()
        .take(RULE_EMPTIED_LIMIT_MAX_NAMES)
        .map(String::as_str)
        .collect();
    let count = usize::try_from(limit.count).unwrap_or(usize::MAX);
    let more = count.saturating_sub(names.len());
    match names.as_slice() {
        [] => format!(
            "{} {}",
            limit.count,
            if limit.count == 1 {
                "record"
            } else {
                "records"
            }
        ),
        _ if more > 0 => format!("{} and {more} more", names.join(", ")),
        [only] => (*only).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The words a refused switch-on says (`getSwitchOnRefusal`).
pub fn switch_on_refusal(list: &RuleLimitList, entry: &RuleEmptiedLimit) -> String {
    let title = list.title;
    let date: String = entry.deleted_at.chars().take(10).collect();
    format!(
        "This rule was switched off on {date} because every record it was limited to in {title} was deleted: {}. Switched on as it is, {title} would not limit it at all. Choose what it applies to on its edit form first, or send {} with the update that switches it on - an empty list makes it apply to every record.",
        describe_rule_emptied_limit_names(entry),
        entry.list
    )
}

// ----------------------------------------------------------------------------
// The delete's steps
// ----------------------------------------------------------------------------

/// A rule a delete noted, and what it was before, to put back on a failure
/// (`RuleNotedByDelete`).
#[derive(Debug, Clone, PartialEq)]
pub struct RuleNotedByDelete {
    /// The rule's table.
    pub rule_table: &'static str,
    /// The rule.
    pub rule_id: Uuid,
    /// Its project.
    pub project_id: Option<Uuid>,
    /// Whether it was on.
    pub was_enabled: Option<bool>,
    /// Its note before.
    pub emptied_limits_before: Value,
    /// The note the delete wrote.
    pub emptied_limits_written: Vec<RuleEmptiedLimit>,
}

/// The rules whose list held one of the records, by rule.
#[derive(Debug, Clone)]
struct ListCandidates {
    list: &'static RuleLimitList,
    record_ids_by_rule: BTreeMap<Uuid, Vec<Uuid>>,
}

/// What a delete of some rule's records noted, for the steps after it
/// (`EmptiedLimitsOfDelete`).
#[derive(Debug, Clone)]
pub struct EmptiedLimitsOfDelete {
    record_table: &'static str,
    record_ids: Vec<Uuid>,
    names: HashMap<Uuid, String>,
    deleted_at: DateTime<Utc>,
    candidates: Vec<ListCandidates>,
    noted: Vec<RuleNotedByDelete>,
}

/// A rule the reads found, as it is.
#[derive(Debug, Clone)]
struct RuleState {
    rule_id: Uuid,
    project_id: Option<Uuid>,
    is_enabled: Option<bool>,
    emptied_limits: Value,
}

/// A rule to note, with the entries of the lists it lost.
#[derive(Debug, Clone)]
struct RuleToNote {
    rule_table: &'static str,
    state: RuleState,
    entries: Vec<RuleEmptiedLimit>,
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Marks SQL this module built as safe for `sqlx::query`: every identifier is a model's table
/// or column, through [`quote`], and every value is bound as a `$n` parameter.
fn built_sql(sql: &str) -> sqlx::AssertSqlSafe<&str> {
    sqlx::AssertSqlSafe(sql)
}

fn database_error(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// Step 1, before the `DELETE` of `record_ids` of `record_table`: the rules left with no record
/// in a list once they are gone are switched off and noted. `None` when no rule can be limited
/// to records of the table, or there is nothing to delete. An error when it cannot read or
/// write: the delete is refused then.
pub async fn before_delete(
    pool: &PgPool,
    record_table: &'static str,
    record_ids: &[Uuid],
) -> Result<Option<EmptiedLimitsOfDelete>, DbError> {
    let lists = lists_holding(record_table);
    let record_ids: Vec<Uuid> = {
        let mut seen = HashSet::new();
        record_ids
            .iter()
            .copied()
            .filter(|id| seen.insert(*id))
            .collect()
    };
    if lists.is_empty() || record_ids.is_empty() {
        return Ok(None);
    }
    let mut of = EmptiedLimitsOfDelete {
        record_table,
        record_ids,
        names: HashMap::new(),
        deleted_at: Utc::now(),
        candidates: Vec::new(),
        noted: Vec::new(),
    };
    for list in lists {
        let record_ids_by_rule = read_rules_holding(pool, list, &of.record_ids).await?;
        if !record_ids_by_rule.is_empty() {
            of.candidates.push(ListCandidates {
                list,
                record_ids_by_rule,
            });
        }
    }
    if of.candidates.is_empty() {
        return Ok(Some(of));
    }
    of.names = read_names(pool, record_table, &of.record_ids).await?;
    let mut to_note: Vec<RuleToNote> = Vec::new();
    for candidate in &of.candidates {
        let rule_ids: Vec<Uuid> = candidate.record_ids_by_rule.keys().copied().collect();
        let emptied =
            read_rules_left_empty(pool, candidate.list, &of.record_ids, &rule_ids).await?;
        for state in emptied {
            let entry = entry_for(&of, candidate, &state);
            add_entry(&mut to_note, candidate.list.rule_table, state, entry);
        }
    }
    of.noted = write_notes(pool, to_note).await?;
    Ok(Some(of))
}

/// The entry `candidate`'s list gets on the rule `state` describes.
fn entry_for(
    of: &EmptiedLimitsOfDelete,
    candidate: &ListCandidates,
    state: &RuleState,
) -> RuleEmptiedLimit {
    let names: Vec<String> = candidate
        .record_ids_by_rule
        .get(&state.rule_id)
        .map(|ids| {
            ids.iter()
                .map(|id| of.names.get(id).cloned().unwrap_or_default())
                .collect()
        })
        .unwrap_or_default();
    build_rule_emptied_limit(
        candidate.list.list,
        &names,
        of.deleted_at,
        state.is_enabled == Some(true),
    )
}

/// Step 3, after the `DELETE`: a rule whose list lost its other records between step 1 and the
/// `DELETE` is switched off too. Never fails: the records are gone already. Every rule the
/// delete switched off or noted.
pub async fn after_delete(
    pool: &PgPool,
    of: Option<EmptiedLimitsOfDelete>,
) -> Vec<RuleNotedByDelete> {
    let Some(mut of) = of else {
        return Vec::new();
    };
    if of.candidates.is_empty() {
        return Vec::new();
    }
    let noted_keys: HashSet<(&'static str, Uuid)> = of
        .noted
        .iter()
        .map(|noted| (noted.rule_table, noted.rule_id))
        .collect();
    let mut to_note: Vec<RuleToNote> = Vec::new();
    let mut failed = None;
    for candidate in &of.candidates {
        let rule_ids: Vec<Uuid> = candidate
            .record_ids_by_rule
            .keys()
            .copied()
            .filter(|rule_id| !noted_keys.contains(&(candidate.list.rule_table, *rule_id)))
            .collect();
        if rule_ids.is_empty() {
            continue;
        }
        match read_rules_left_empty(pool, candidate.list, &of.record_ids, &rule_ids).await {
            Ok(emptied) => {
                for state in emptied {
                    let entry = entry_for(&of, candidate, &state);
                    add_entry(&mut to_note, candidate.list.rule_table, state, entry);
                }
            }
            Err(error) => failed = Some(error),
        }
    }
    match write_notes(pool, to_note).await {
        Ok(noted) => of.noted.extend(noted),
        Err(error) => failed = Some(error),
    }
    if let Some(error) = failed {
        tracing::error!(
            %error,
            "Could not check the rules limited to the deleted {} records again after the delete",
            of.record_table
        );
    }
    for noted in &of.noted {
        tracing::info!(
            project_id = ?noted.project_id,
            "{} {} {}: every {} record a list of it was limited to was deleted (#9066).",
            noted.rule_table,
            noted.rule_id,
            if noted.was_enabled == Some(true) {
                "was switched off"
            } else {
                "was noted"
            },
            of.record_table
        );
    }
    of.noted
}

/// Step 2 failed: the records are still there, so the rules step 1 switched off are put back
/// as they were - each only while it still holds the note step 1 wrote, so a change made since
/// is kept. Never fails: the delete's own error is what the caller hears.
pub async fn after_delete_failed(pool: &PgPool, of: Option<&EmptiedLimitsOfDelete>) {
    let Some(of) = of else {
        return;
    };
    for noted in &of.noted {
        let before = (!read_rule_emptied_limits(&noted.emptied_limits_before).is_empty())
            .then(|| noted.emptied_limits_before.clone());
        let written = Value::Array(
            noted
                .emptied_limits_written
                .iter()
                .map(RuleEmptiedLimit::to_json)
                .collect(),
        );
        let sql = format!(
            r#"UPDATE {} SET "isEnabled" = $2, "emptiedLimits" = $3::jsonb,
                   "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "emptiedLimits" = $4::jsonb"#,
            quote(noted.rule_table)
        );
        let put_back = sqlx::query(built_sql(&sql))
            .bind(noted.rule_id)
            .bind(noted.was_enabled)
            .bind(before)
            .bind(written)
            .execute(pool)
            .await;
        if let Err(error) = put_back {
            tracing::error!(
                %error,
                "Could not switch {} {} back on after the delete of its {} records failed",
                noted.rule_table,
                noted.rule_id,
                of.record_table
            );
        }
    }
}

/// A write that switches rules on (`isEnabled: true`) is refused while a list a rule's note
/// names is still empty - it would put no limit on the rule - unless the write says what that
/// list holds now, or, for a match list, the rule has conditions of its own (in the write or
/// already).
pub async fn refuse_switch_on_while_emptied(
    pool: &PgPool,
    rule_table: &str,
    rule_ids: &[Uuid],
    written: &Map<String, Value>,
) -> Result<(), DbError> {
    let lists = lists_of(rule_table);
    if lists.is_empty() || rule_ids.is_empty() {
        return Ok(());
    }
    let sql = format!(
        r#"SELECT "_id", "emptiedLimits", ("criteria" IS NOT NULL) AS "hasCriteria"
             FROM {} WHERE "_id" = ANY($1) AND "emptiedLimits" IS NOT NULL"#,
        quote(rule_table)
    );
    let rows = sqlx::query(built_sql(&sql))
        .bind(rule_ids)
        .fetch_all(pool)
        .await
        .map_err(database_error)?;
    let writes_criteria = written
        .get("criteria")
        .is_some_and(|value| !value.is_null());
    for row in rows {
        let rule_id: Uuid = row.try_get("_id").map_err(database_error)?;
        let note: Option<Value> = row.try_get("emptiedLimits").map_err(database_error)?;
        let has_criteria: bool = row.try_get("hasCriteria").map_err(database_error)?;
        for entry in read_rule_emptied_limits(&note.unwrap_or(Value::Null)) {
            // A list that limits the rule no more, or that this write fills in.
            let Some(list) = lists.iter().find(|list| list.list == entry.list) else {
                continue;
            };
            if written.contains_key(&entry.list) {
                continue;
            }
            // Conditions decide what the rule matches, not its old lists.
            if list.kind == RuleLimitListKind::Match && (has_criteria || writes_criteria) {
                continue;
            }
            if holds_record(pool, list, rule_id).await? {
                continue;
            }
            return Err(DbError::BadData(switch_on_refusal(list, &entry)));
        }
    }
    Ok(())
}

/// After a write switched rules on: their notes go. Never fails.
pub async fn clear_after_switch_on(pool: &PgPool, rule_table: &str, rule_ids: &[Uuid]) {
    if rule_ids.is_empty() || lists_of(rule_table).is_empty() {
        return;
    }
    let sql = format!(
        r#"UPDATE {} SET "emptiedLimits" = NULL
            WHERE "_id" = ANY($1) AND "emptiedLimits" IS NOT NULL"#,
        quote(rule_table)
    );
    if let Err(error) = sqlx::query(built_sql(&sql))
        .bind(rule_ids)
        .execute(pool)
        .await
    {
        tracing::error!(
            %error,
            "Could not clear the note of the {rule_table} rules switched on"
        );
    }
}

/// Every rule whose list still holds records, all of them soft deleted — read as an empty list,
/// so the rule puts no limit there — is switched off and noted, as a delete would have done
/// (`RuleEmptiedLimits.switchOffRulesLimitedOnlyToDeletedRecords`, `#9066`).
///
/// A list already in a rule's note is left as it is, so this is idempotent and safe to run any
/// number of times. Returns how many rules it noted or switched off.
pub async fn switch_off_rules_limited_only_to_deleted_records(
    pool: &PgPool,
) -> Result<usize, DbError> {
    let mut to_note: Vec<RuleToNote> = Vec::new();
    for list in rule_limit_lists() {
        let has_name =
            find_table(list.record_table).is_some_and(|table| find_column(table, "name").is_some());
        let names_agg = if has_name {
            r#"array_agg(COALESCE(t."name"::text, '') ORDER BY t."name") AS "names""#
        } else {
            r#"array_agg(''::text) AS "names""#
        };
        let without_criteria = if list.kind == RuleLimitListKind::Match {
            r#"r."criteria" IS NULL AND "#
        } else {
            ""
        };
        let sql = format!(
            r#"SELECT r."_id" AS "ruleId",
                      r."projectId" AS "projectId",
                      r."isEnabled" AS "isEnabled",
                      r."emptiedLimits" AS "emptiedLimits",
                      {names_agg},
                      max(t."deletedAt") AS "deletedAt"
                 FROM {rules} r
                 JOIN {join} j ON j.{rule} = r."_id"
                 JOIN {records} t ON t."_id" = j.{record}
                WHERE {without_criteria}NOT EXISTS (
                    SELECT 1
                      FROM {join} k
                      JOIN {records} u ON u."_id" = k.{record}
                     WHERE k.{rule} = r."_id"
                       AND u."deletedAt" IS NULL
                  )
                GROUP BY r."_id", r."projectId", r."isEnabled", r."emptiedLimits""#,
            rules = quote(list.rule_table),
            join = quote(list.join_table),
            records = quote(list.record_table),
            rule = quote(&list.rule_column),
            record = quote(&list.record_column),
        );
        let rows = sqlx::query(built_sql(&sql))
            .fetch_all(pool)
            .await
            .map_err(database_error)?;
        for row in rows {
            let state = rule_state(&row)?;
            if read_rule_emptied_limits(&state.emptied_limits)
                .iter()
                .any(|entry| entry.list == list.list)
            {
                continue;
            }
            let names: Vec<String> = row.try_get("names").unwrap_or_default();
            let deleted_at: Option<DateTime<Utc>> =
                row.try_get("deletedAt").map_err(database_error)?;
            let entry = build_rule_emptied_limit(
                list.list,
                &names,
                deleted_at.unwrap_or_else(Utc::now),
                state.is_enabled == Some(true),
            );
            add_entry(&mut to_note, list.rule_table, state, entry);
        }
    }
    Ok(write_notes(pool, to_note).await?.len())
}

/// The rules whose list holds one of the records, with the ones each holds.
async fn read_rules_holding(
    pool: &PgPool,
    list: &RuleLimitList,
    record_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<Uuid>>, DbError> {
    let sql = format!(
        r#"SELECT {rule} AS "ruleId", {record} AS "recordId" FROM {join}
            WHERE {record} = ANY($1)"#,
        rule = quote(&list.rule_column),
        record = quote(&list.record_column),
        join = quote(list.join_table),
    );
    let rows = sqlx::query(built_sql(&sql))
        .bind(record_ids)
        .fetch_all(pool)
        .await
        .map_err(database_error)?;
    let mut by_rule: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    for row in rows {
        let rule_id: Option<Uuid> = row.try_get("ruleId").map_err(database_error)?;
        let record_id: Option<Uuid> = row.try_get("recordId").map_err(database_error)?;
        if let (Some(rule_id), Some(record_id)) = (rule_id, record_id) {
            by_rule.entry(rule_id).or_default().push(record_id);
        }
    }
    Ok(by_rule)
}

/// Of `rule_ids`, the rules whose list holds no record that is not deleted once the records are
/// gone - and, for a match list, that have no conditions of their own - as they are now.
async fn read_rules_left_empty(
    pool: &PgPool,
    list: &RuleLimitList,
    record_ids: &[Uuid],
    rule_ids: &[Uuid],
) -> Result<Vec<RuleState>, DbError> {
    if rule_ids.is_empty() {
        return Ok(Vec::new());
    }
    let without_criteria = if list.kind == RuleLimitListKind::Match {
        r#"AND r."criteria" IS NULL"#
    } else {
        ""
    };
    let sql = format!(
        r#"SELECT r."_id" AS "ruleId", r."projectId" AS "projectId",
                  r."isEnabled" AS "isEnabled", r."emptiedLimits" AS "emptiedLimits"
             FROM {rules} r
            WHERE r."_id" = ANY($2) {without_criteria}
              AND NOT EXISTS (
                SELECT 1 FROM {join} k
                  JOIN {records} t ON t."_id" = k.{record}
                 WHERE k.{rule} = r."_id"
                   AND t."deletedAt" IS NULL
                   AND NOT (k.{record} = ANY($1)))"#,
        rules = quote(list.rule_table),
        join = quote(list.join_table),
        records = quote(list.record_table),
        record = quote(&list.record_column),
        rule = quote(&list.rule_column),
    );
    let rows = sqlx::query(built_sql(&sql))
        .bind(record_ids)
        .bind(rule_ids)
        .fetch_all(pool)
        .await
        .map_err(database_error)?;
    rows.iter().map(rule_state).collect()
}

/// Whether the rule's list holds a record that is not deleted.
async fn holds_record(pool: &PgPool, list: &RuleLimitList, rule_id: Uuid) -> Result<bool, DbError> {
    let sql = format!(
        r#"SELECT 1 AS "held" FROM {join} k
             JOIN {records} t ON t."_id" = k.{record}
            WHERE k.{rule} = $1 AND t."deletedAt" IS NULL
            LIMIT 1"#,
        join = quote(list.join_table),
        records = quote(list.record_table),
        record = quote(&list.record_column),
        rule = quote(&list.rule_column),
    );
    let row = sqlx::query(built_sql(&sql))
        .bind(rule_id)
        .fetch_optional(pool)
        .await
        .map_err(database_error)?;
    Ok(row.is_some())
}

/// The records' names, by id.
async fn read_names(
    pool: &PgPool,
    record_table: &str,
    record_ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, DbError> {
    let has_name =
        find_table(record_table).is_some_and(|table| find_column(table, "name").is_some());
    if !has_name {
        return Ok(HashMap::new());
    }
    let sql = format!(
        r#"SELECT "_id", "name"::text AS "name" FROM {} WHERE "_id" = ANY($1)"#,
        quote(record_table)
    );
    let rows = sqlx::query(built_sql(&sql))
        .bind(record_ids)
        .fetch_all(pool)
        .await
        .map_err(database_error)?;
    let mut names = HashMap::new();
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(database_error)?;
        let name: Option<String> = row.try_get("name").map_err(database_error)?;
        names.insert(id, name.unwrap_or_default());
    }
    Ok(names)
}

fn rule_state(row: &sqlx::postgres::PgRow) -> Result<RuleState, DbError> {
    let note: Option<Value> = row.try_get("emptiedLimits").map_err(database_error)?;
    Ok(RuleState {
        rule_id: row.try_get("ruleId").map_err(database_error)?,
        project_id: row.try_get("projectId").map_err(database_error)?,
        is_enabled: row.try_get("isEnabled").map_err(database_error)?,
        emptied_limits: note.unwrap_or(Value::Null),
    })
}

fn add_entry(
    to_note: &mut Vec<RuleToNote>,
    rule_table: &'static str,
    state: RuleState,
    entry: RuleEmptiedLimit,
) {
    if let Some(existing) = to_note
        .iter_mut()
        .find(|rule| rule.rule_table == rule_table && rule.state.rule_id == state.rule_id)
    {
        existing.entries.push(entry);
        return;
    }
    to_note.push(RuleToNote {
        rule_table,
        state,
        entries: vec![entry],
    });
}

/// Switches each rule off and writes its note: what it held before, with the new entries. One
/// statement a rule, each only while the rule still holds the note it was read with, so a note
/// written meanwhile is never lost - such a rule is read again and written once more.
async fn write_notes(
    pool: &PgPool,
    to_note: Vec<RuleToNote>,
) -> Result<Vec<RuleNotedByDelete>, DbError> {
    let mut noted = Vec::new();
    for rule in to_note {
        let mut state = rule.state.clone();
        for _attempt in 0..3 {
            let written = add_rule_emptied_limits(&state.emptied_limits, &rule.entries);
            let written_json =
                Value::Array(written.iter().map(RuleEmptiedLimit::to_json).collect());
            let before = (!state.emptied_limits.is_null()).then(|| state.emptied_limits.clone());
            let sql = format!(
                r#"UPDATE {} SET "isEnabled" = false, "emptiedLimits" = $2::jsonb,
                       "version" = "version" + 1, "updatedAt" = now()
                    WHERE "_id" = $1 AND "emptiedLimits" IS NOT DISTINCT FROM $3::jsonb
                RETURNING "_id""#,
                quote(rule.rule_table)
            );
            let updated = sqlx::query(built_sql(&sql))
                .bind(state.rule_id)
                .bind(&written_json)
                .bind(before)
                .fetch_optional(pool)
                .await
                .map_err(database_error)?;
            if updated.is_some() {
                noted.push(RuleNotedByDelete {
                    rule_table: rule.rule_table,
                    rule_id: state.rule_id,
                    project_id: state.project_id,
                    was_enabled: state.is_enabled,
                    emptied_limits_before: state.emptied_limits.clone(),
                    emptied_limits_written: written,
                });
                break;
            }
            let sql = format!(
                r#"SELECT "_id" AS "ruleId", "projectId" AS "projectId",
                          "isEnabled" AS "isEnabled", "emptiedLimits" AS "emptiedLimits"
                     FROM {} WHERE "_id" = $1"#,
                quote(rule.rule_table)
            );
            let reread = sqlx::query(built_sql(&sql))
                .bind(state.rule_id)
                .fetch_optional(pool)
                .await
                .map_err(database_error)?;
            // The rule is gone: nothing to switch off.
            let Some(reread) = reread else {
                break;
            };
            state = RuleState {
                // Whether this switched it off is decided by what it was read as first.
                is_enabled: rule.state.is_enabled,
                ..rule_state(&reread)?
            };
        }
    }
    Ok(noted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emptied_limits_parsing_building_merging_and_refusal_wording() {
        assert!(read_rule_emptied_limits(&Value::Null).is_empty());
        let parsed = read_rule_emptied_limits(&json!([
            "not-an-object",
            { "list": "", "names": [], "count": 1, "deletedAt": "2026-01-01T00:00:00Z", "switchedOff": true },
            { "list": "monitors", "names": [123], "count": 1, "deletedAt": "2026-01-01T00:00:00Z", "switchedOff": true },
            { "list": "monitors", "names": ["API"], "count": 2, "deletedAt": "2026-01-01T00:00:00Z", "switchedOff": false }
        ]));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].list, "monitors");
        assert_eq!(parsed[0].count, 2);

        // Long names are truncated with ellipsis, sorted case-insensitively, capped to max names.
        let long_name = "x".repeat(RULE_EMPTIED_LIMIT_MAX_NAME_LENGTH + 20);
        let built = build_rule_emptied_limit(
            "monitors",
            &[
                "  ".to_string(),
                "beta".to_string(),
                "Alpha".to_string(),
                "alpha".to_string(),
                long_name.clone(),
                "gamma".to_string(),
                "delta".to_string(),
                "epsilon".to_string(),
            ],
            Utc::now(),
            true,
        );
        assert_eq!(built.names.len(), RULE_EMPTIED_LIMIT_MAX_NAMES);
        assert_eq!(built.count, 8);
        assert!(entry_name(&long_name).ends_with('\u{2026}'));

        // add_rule_emptied_limits preserves switched_off if either old or new was true.
        let existing_json = Value::Array(vec![built.to_json()]);
        let second = RuleEmptiedLimit {
            list: "monitors".to_string(),
            names: vec!["Only".to_string()],
            count: 1,
            deleted_at: "2026-02-03T04:05:06.000Z".to_string(),
            switched_off: false,
        };
        let merged = add_rule_emptied_limits(&existing_json, &[second]);
        assert_eq!(merged.len(), 1);
        assert!(merged[0].switched_off);
        assert_eq!(merged[0].names, vec!["Only".to_string()]);

        // describe_rule_emptied_limit_names across 0 (1 vs plural), 1, 2, >count
        let empty_one = RuleEmptiedLimit {
            list: "monitors".to_string(),
            names: Vec::new(),
            count: 1,
            deleted_at: "2026-02-03T04:05:06.000Z".to_string(),
            switched_off: true,
        };
        assert_eq!(describe_rule_emptied_limit_names(&empty_one), "1 record");
        let empty_many = RuleEmptiedLimit {
            count: 3,
            ..empty_one.clone()
        };
        assert_eq!(describe_rule_emptied_limit_names(&empty_many), "3 records");
        let single = RuleEmptiedLimit {
            names: vec!["Checkout".to_string()],
            count: 1,
            ..empty_one.clone()
        };
        assert_eq!(describe_rule_emptied_limit_names(&single), "Checkout");
        let pair = RuleEmptiedLimit {
            names: vec!["Checkout".to_string(), "Billing".to_string()],
            count: 2,
            ..empty_one.clone()
        };
        assert_eq!(
            describe_rule_emptied_limit_names(&pair),
            "Checkout and Billing"
        );
        let more = RuleEmptiedLimit {
            names: vec!["Checkout".to_string(), "Billing".to_string()],
            count: 5,
            ..empty_one
        };
        assert_eq!(
            describe_rule_emptied_limit_names(&more),
            "Checkout, Billing and 3 more"
        );

        let list = RuleLimitList {
            rule_table: "IncidentGroupingRule",
            list: "monitors",
            kind: RuleLimitListKind::Match,
            title: "Monitors",
            join_table: "IncidentGroupingRuleMonitor",
            rule_column: "incidentGroupingRuleId".to_string(),
            record_column: "monitorId".to_string(),
            record_table: "Monitor",
        };
        let refusal = switch_on_refusal(&list, &more);
        assert!(refusal.contains("2026-02-03"));
        assert!(refusal.contains("Checkout, Billing and 3 more"));
        assert!(refusal.contains("monitors"));
    }

    #[test]
    fn match_and_scope_lists_cover_every_rule_with_emptied_limits() {
        // Many-to-many relations on rule tables that describe rule *actions/outputs* rather than
        // match or scope limits (emptying them does not widen what the rule matches).
        const NON_LIMIT_M2M_RELATIONS: &[&str] = &[
            "commandRunners",
            "creatorTeams",
            "episodeLabels",
            "episodeMemberRoles",
            "episodeOwnerTeams",
            "episodeOwnerUsers",
            "labelsToAdd",
            "onCallDutyPolicies",
            "ownerTeams",
            "ownerUsers",
            "postmortemTemplates",
            "runbooks",
        ];

        let mut covered: HashSet<(&str, &str)> = HashSet::new();
        for &(table_name, lists) in MATCH_LISTS.iter().chain(SCOPE_LISTS.iter()) {
            let table = find_table(table_name);
            assert!(
                table.is_some(),
                "{table_name} in MATCH_LISTS/SCOPE_LISTS is missing from schema IR"
            );
            for &list in lists {
                assert!(
                    covered.insert((table_name, list)),
                    "duplicate ({table_name}, {list}) in MATCH_LISTS/SCOPE_LISTS"
                );
            }
        }

        let mut checked_tables = 0usize;
        for table in ou_schema_ir::pg_tables() {
            if table.find_column("emptiedLimits").is_none() {
                continue;
            }
            checked_tables += 1;
            for rel in table.relations() {
                if rel.relation_type != "many-to-many" {
                    continue;
                }
                let listed = covered.contains(&(table.table_name, rel.property_name));
                let is_action = NON_LIMIT_M2M_RELATIONS.contains(&rel.property_name);
                assert!(
                    listed || is_action,
                    "rule table {} has many-to-many relation {} that is neither in MATCH_LISTS/SCOPE_LISTS nor NON_LIMIT_M2M_RELATIONS",
                    table.table_name,
                    rel.property_name
                );
            }
        }
        assert!(checked_tables >= 95);
    }
}

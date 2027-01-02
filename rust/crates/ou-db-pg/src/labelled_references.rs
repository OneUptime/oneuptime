//! The labelled records a row of a model without labels of its own names: Node's
//! `ReadPermission.getLabelledReferences`. The label rule weighs such a row by the labels of the
//! records it names - a note by its incident, an AI run by its monitor, an on-call time log by its
//! schedule - on a read, a create, a change and a delete.
//!
//! A row may belong to a record that carries no labels either: a note of a security case, a report
//! about a table. It follows that one ([`followed_references`]): the incident the case names, the
//! data store the table is in.

use crate::metadata::{find_column, find_table, parent_access_rule};
use crate::owned_scope::owned_through;
use crate::rbac::{label_join_of, labelled_parent_list};
use crate::record_actor::is_decided_by_server;
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// Where the records of a model that carries labels hold them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelJoin {
    /// The join table (`"IncidentLabel"`).
    pub join_table: String,
    /// Its column naming the record.
    pub source_fk: String,
    /// Its column naming the label.
    pub target_fk: String,
}

impl LabelJoin {
    /// `None` for a model that carries no labels.
    pub fn of(table: &PgTableDescriptor) -> Option<Self> {
        let (join_table, source_fk, target_fk) = label_join_of(table)?;
        Some(Self {
            join_table,
            source_fk,
            target_fk,
        })
    }
}

/// A column of a model without labels of its own that names a labelled record, and the labels of
/// each kind of record it may name: one for a relation's key, each resource kind's for an owner
/// key, and every labelled model's for an id whose name does not say what it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LabelledReference {
    pub(crate) column: &'static str,
    pub(crate) kinds: Vec<LabelJoin>,
    /// The tables of those kinds, in the same order: what a read for everyone who may see a
    /// subject weighs the row by (`read_audience`).
    pub(crate) tables: Vec<&'static str>,
    /// Whether the column's name says nothing of what it names, so it may name a record of any
    /// kind that carries labels (Node's `anyKindColumns`).
    pub(crate) of_any_kind: bool,
}

/// Plain id columns, by `Table.column`, that name a record carrying no labels although their
/// names do not say which (Node's `PLAIN_COLUMNS_NAMING_UNLABELLED_RECORDS`).
const NAMING_UNLABELLED_RECORDS: &[&str] = &[
    "Project.requireSsoWithSsoProviderId",
    "McpOAuthGrant.ssoProviderId",
    "KubernetesAiAgent.registeredWithIngestionKeyId",
    "ResourceAiAgent.registeredWithIngestionKeyId",
    "GlobalConfig.instanceId",
    "UserNotificationEmailRollupItem.rollupBatchId",
    "NetworkDeviceDiscoveryImport.retryOfImportId",
    "MonitorTemplateChange.retryOfChangeId",
    "AIRun.codeTaskId",
    "IncidentPostmortemActionItem.codeTaskId",
    "DataSecurityIssueGroup.codeTaskId",
    "DataSecurityIssue.codeFixTaskId",
    "SecurityCase.aiSuggestedPlaybookId",
    "AuditLogExport.cursorEntryId",
    "OnCallDutyPolicyExecutionLog.testPageSeverityId",
    "OnCallDutyPolicyExecutionLog.testPageFireDrillId",
    "Project.securityCaseAiHoldBelowPriorityId",
    "TelemetryUsageBilling.billingReportId",
    "SecurityBlockEnforcement.connectionId",
];

/// Plain id columns naming a labelled record the row is not about: a measurement's backfill
/// cursor (Node's `PLAIN_COLUMNS_NAMING_RECORDS_THE_ROW_IS_NOT_ABOUT`).
const NAMING_RECORDS_THE_ROW_IS_NOT_ABOUT: &[&str] = &[
    "IncidentMeasurement.backfillCursorId",
    "AlertMeasurement.backfillCursorId",
    "ScheduledMaintenanceMeasurement.backfillCursorId",
];

/// Keys, by table and column, of a record without labels that a row belongs to although it is
/// neither read nor owned through it: the case that a block was made for, the run of a runbook that
/// a runner's job is a step of, the tables that a comparison reads.
const FOLLOWED: &[(&str, &str, &str)] = &[
    ("DataAssetLineage", "upstreamDataAssetId", "DataAsset"),
    ("DataReconciliation", "sourceDataAssetId", "DataAsset"),
    ("DataReconciliation", "targetDataAssetId", "DataAsset"),
    (
        "RunnerJob",
        "autoRemediationSuggestionId",
        "AutoRemediationSuggestion",
    ),
    ("RunnerJob", "runbookExecutionId", "RunbookExecution"),
    (
        "SecurityAutomaticResponseAction",
        "securityCaseId",
        "SecurityCase",
    ),
    ("SecurityBlock", "securityCaseId", "SecurityCase"),
    (
        "SecurityBlockEnforcement",
        "securityBlockId",
        "SecurityBlock",
    ),
];

/// How many records without labels are followed one after the other, so that models naming each
/// other come to an end. Two are the most today: what enforces a block, the block, its case.
const MOST_FOLLOWED: usize = 4;

/// Every model's references, worked out once: the schema does not change while the server runs.
static REFERENCES: LazyLock<HashMap<&'static str, Vec<LabelledReference>>> = LazyLock::new(|| {
    let labels = LabelledModels::read();
    pg_tables()
        .iter()
        .filter(|table| table.access_control_column.is_none())
        .map(|table| (table.table_name, labels.named_by(table)))
        .filter(|(_, references)| !references.is_empty())
        .collect()
});

/// The columns of `table`'s rows that name labelled records, by which the label rule weighs a
/// row. None for a model that carries labels of its own, or whose rows name no labelled record.
pub(crate) fn labelled_references(table: &PgTableDescriptor) -> &'static [LabelledReference] {
    REFERENCES
        .get(table.table_name)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// A column of a model without labels of its own that names the record a row belongs to, which
/// carries no labels either and leads to one that does.
#[derive(Debug, Clone)]
pub(crate) struct FollowedReference {
    pub(crate) column: &'static str,
    /// The table of the record it names.
    pub(crate) table: &'static PgTableDescriptor,
    /// What that record follows in its turn.
    pub(crate) through: Vec<FollowedReference>,
}

/// Every model's followed references, worked out once.
static FOLLOWED_REFERENCES: LazyLock<HashMap<&'static str, Vec<FollowedReference>>> =
    LazyLock::new(|| {
        pg_tables()
            .iter()
            .map(|table| (table.table_name, followed_by(table, MOST_FOLLOWED)))
            .filter(|(_, followed)| !followed.is_empty())
            .collect()
    });

/// The columns of `table`'s rows that name a record without labels of its own whose labelled
/// records the row carries the labels of, beside those it names itself
/// ([`labelled_references`]). None for a model that carries labels of its own, or whose rows
/// belong to no such record.
pub(crate) fn followed_references(table: &PgTableDescriptor) -> &'static [FollowedReference] {
    FOLLOWED_REFERENCES
        .get(table.table_name)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The records a row of `table` follows, `steps` of them after each other at most: the one it is
/// read through, the one it takes its owners from, and those [`FOLLOWED`] names.
fn followed_by(table: &'static PgTableDescriptor, steps: usize) -> Vec<FollowedReference> {
    if steps == 0 || table.access_control_column.is_some() {
        return Vec::new();
    }
    let parent = parent_access_rule(table).and_then(|rule| {
        let key = find_column(table, &rule.parent_fk_column)?;
        Some((key.name, find_table(&rule.parent_table)?))
    });
    // A row whose key may name a record of several kinds names what that one is about itself: an
    // AI insight about a table, the table's data store.
    let owner = owned_through(table.table_name)
        .filter(|model| !model.is_list)
        .into_iter()
        .flat_map(|model| {
            model.keys().filter_map(move |key| {
                let mut kinds = model.kinds_named_by(key);
                let (Some(kind), None) = (kinds.next(), kinds.next()) else {
                    return None;
                };
                Some((key, find_table(kind)?))
            })
        });
    let listed = FOLLOWED
        .iter()
        .filter(|(of, _, _)| *of == table.table_name)
        .filter_map(|(_, column, named)| Some((*column, find_table(named)?)));
    let mut followed: Vec<FollowedReference> = Vec::new();
    for (column, named) in parent.into_iter().chain(owner).chain(listed) {
        let is_known = followed.iter().any(|known| known.column == column);
        if is_known || named.access_control_column.is_some() {
            continue;
        }
        let through = followed_by(named, steps - 1);
        let names_a_labelled_record = !labelled_references(named).is_empty()
            || labelled_parent_list(named).is_some()
            || !through.is_empty();
        if names_a_labelled_record {
            followed.push(FollowedReference {
                column,
                table: named,
                through,
            });
        }
    }
    followed
}

/// The models a column can name.
struct LabelledModels {
    /// Every model by its table's name in lower case, the longest first.
    by_name: Vec<(String, &'static PgTableDescriptor)>,
    /// The labels of every model that carries any.
    all: Vec<LabelJoin>,
    /// Those models' tables, in the same order.
    all_tables: Vec<&'static str>,
}

impl LabelledModels {
    fn read() -> Self {
        let mut by_name: Vec<(String, &'static PgTableDescriptor)> = pg_tables()
            .iter()
            .map(|table| (table.table_name.to_lowercase(), table))
            .collect();
        by_name.sort_by(|(a, _), (b, _)| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        let labelled: Vec<(&'static str, LabelJoin)> = pg_tables()
            .iter()
            .filter_map(|table| LabelJoin::of(table).map(|labels| (table.table_name, labels)))
            .collect();
        Self {
            by_name,
            all: labelled.iter().map(|(_, labels)| labels.clone()).collect(),
            all_tables: labelled.iter().map(|(table, _)| *table).collect(),
        }
    }

    /// The model a plain id column's name ends with - `currentActiveAlertId` names an `Alert` -
    /// on a word boundary, longest name first (Node's `getModelNamedByColumn`).
    fn model_named_by(&self, column: &str) -> Option<&'static PgTableDescriptor> {
        let base = column.strip_suffix("Id")?;
        let lower = base.to_lowercase();
        self.by_name
            .iter()
            .find(|(name, _)| {
                lower.ends_with(name.as_str())
                    && base
                        .get(base.len() - name.len()..)
                        .is_some_and(|word| word.len() == base.len() || starts_a_word(word))
            })
            .map(|(_, table)| *table)
    }

    /// Node's `getLabelledReferences`: a many-to-one relation's key, to the relation's model; the
    /// owner key, to each kind of resource it can name; and a plain id column, to the model its
    /// name ends with - or to every model that carries labels, when its name says nothing.
    fn named_by(&self, table: &'static PgTableDescriptor) -> Vec<LabelledReference> {
        let mut references: Vec<LabelledReference> = Vec::new();
        let mut keys: HashSet<&'static str> = HashSet::new();
        let mut add = |column: &'static str, named: Option<&'static PgTableDescriptor>| {
            let Some((named, labels)) =
                named.and_then(|named| LabelJoin::of(named).map(|labels| (named, labels)))
            else {
                return;
            };
            match references
                .iter_mut()
                .find(|reference| reference.column == column)
            {
                Some(reference) if !reference.kinds.contains(&labels) => {
                    reference.kinds.push(labels);
                    reference.tables.push(named.table_name);
                }
                Some(_) => {}
                None => references.push(LabelledReference {
                    column,
                    kinds: vec![labels],
                    tables: vec![named.table_name],
                    of_any_kind: false,
                }),
            }
        };
        for relation in table.relations() {
            if let Some(key) = relation.join_column {
                keys.insert(key);
                add(key, find_table(relation.target_table));
            }
        }
        // The labels of a list of parents are read off the list (`parent_list_rule`).
        if let Some(owned) = owned_through(table.table_name).filter(|owned| !owned.is_list) {
            for key in owned.keys() {
                keys.insert(key);
                for kind in owned.kinds_named_by(key) {
                    add(key, find_table(kind));
                }
            }
        }
        let mut of_any_kind: Vec<&'static str> = Vec::new();
        for column in table.columns() {
            let is_plain_id = column.column_type == Some("Object ID")
                && column.name.ends_with("Id")
                && !keys.contains(column.name)
                && !is_decided_by_server(column.name);
            let qualified = format!("{}.{}", table.table_name, column.name);
            if !is_plain_id
                || NAMING_UNLABELLED_RECORDS.contains(&qualified.as_str())
                || NAMING_RECORDS_THE_ROW_IS_NOT_ABOUT.contains(&qualified.as_str())
            {
                continue;
            }
            match self.model_named_by(column.name) {
                Some(named) => add(column.name, Some(named)),
                None => of_any_kind.push(column.name),
            }
        }
        references.extend(of_any_kind.into_iter().map(|column| LabelledReference {
            column,
            kinds: self.all.clone(),
            tables: self.all_tables.clone(),
            of_any_kind: true,
        }));
        references
    }
}

/// Whether `word` starts with a capital letter: a name in a column's begins there.
fn starts_a_word(word: &str) -> bool {
    word.chars()
        .next()
        .is_some_and(|first| first.to_lowercase().next() != Some(first))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::target_table_of;
    use std::collections::BTreeSet;

    fn columns(table: &str) -> Result<Vec<(&'static str, usize)>, String> {
        let table = find_table(table).ok_or_else(|| format!("no table {table}"))?;
        Ok(labelled_references(table)
            .iter()
            .map(|reference| (reference.column, reference.kinds.len()))
            .collect())
    }

    /// A row is weighed by every labelled record it names: through a relation, its owner key, an
    /// id whose name says what it names, and one that may name a record of any kind.
    #[test]
    fn a_row_is_weighed_by_every_labelled_record_it_names() -> Result<(), String> {
        assert_eq!(columns("IncidentInternalNote")?, [("incidentId", 1)]);
        // Plain ids: the run's monitor, incidents, alerts and agent - not the code task it
        // opened, which is another run.
        let run = columns("AIRun")?;
        for column in [
            "monitorId",
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "followUpForAlertId",
            "aiAgentId",
        ] {
            assert!(run.contains(&(column, 1)), "{column}: {run:?}");
        }
        assert!(!run.iter().any(|(column, _)| *column == "codeTaskId"));
        let time_log = columns("OnCallDutyPolicyTimeLog")?;
        assert!(time_log.contains(&("onCallDutyPolicyId", 1)));
        assert!(time_log.contains(&("onCallDutyPolicyScheduleId", 1)));
        // A resource of any kind: every model that carries labels.
        let item = columns("InventoryItem")?;
        let labelled = pg_tables()
            .iter()
            .filter(|table| table.access_control_column.is_some())
            .count();
        assert!(item.contains(&("resourceId", labelled)), "{item:?}");
        // Labels of its own, and none named at all.
        assert_eq!(columns("Incident")?, []);
        assert_eq!(columns("IncidentState")?, []);
        // The row is not about the record its backfill stands at.
        let measurement = columns("IncidentMeasurement")?;
        assert!(!measurement
            .iter()
            .any(|(column, _)| *column == "backfillCursorId"));
        Ok(())
    }

    /// What a row follows, each as `column -> table (what that one follows)`.
    fn shown(followed: &[FollowedReference]) -> Vec<String> {
        let show = |reference: &FollowedReference| {
            let to = format!("{} -> {}", reference.column, reference.table.table_name);
            match shown(&reference.through)[..] {
                [] => to,
                ref through => format!("{to} ({})", through.join(", ")),
            }
        };
        followed.iter().map(show).collect()
    }

    /// A row follows the record without labels that it belongs to, to the labelled one that this
    /// one names.
    #[test]
    fn a_row_follows_the_unlabelled_record_it_belongs_to() -> Result<(), String> {
        let case = "securityCaseId -> SecurityCase";
        let of_the_block = format!("securityBlockId -> SecurityBlock ({case})");
        for (table, expected) in [
            // The record it is read through.
            ("SecurityCaseNote", vec![case]),
            // The one it takes its owners from, and both of a pair.
            ("DataIssueReport", vec!["dataAssetId -> DataAsset"]),
            (
                "NetworkSiteLink",
                vec!["fromSiteId -> NetworkSite", "toSiteId -> NetworkSite"],
            ),
            // One it is neither read nor owned through, and the one that one follows.
            ("SecurityBlock", vec![case]),
            ("SecurityBlockEnforcement", vec![of_the_block.as_str()]),
            // Its labels are its own, its parent carries labels, its key may name a record of
            // several kinds, and it belongs to the project.
            ("Incident", vec![]),
            ("IncidentInternalNote", vec![]),
            ("AIInsight", vec![]),
            ("IncidentState", vec![]),
        ] {
            let followed = find_table(table).map(followed_references).ok_or(table)?;
            assert_eq!(shown(followed), expected, "{table}");
        }
        Ok(())
    }

    /// Models without labels that name no labelled record but one that does, and do not follow it.
    const FOLLOWING_NONE: [&str; 6] = [
        // Both are read by who may read the conversation or the run (`ai_conversation_privacy`,
        // `ai_run_privacy`).
        "AIConversationMessage",
        "AIRunEvent",
        // The monitor is the one that watches the tool's refreshes: the dashboards are not about it.
        "DataDashboard",
        // Its inventory item names the device itself, which carries no labels.
        "ManagedDevice",
        // A rule is the project's, whichever site it gives devices to.
        "NetworkSiteAssignmentRule",
        // Its hook reads the exceptions as its reader does.
        "TelemetryExceptionActivity",
    ];

    /// No row is left without the labels of what it belongs to: one follows the record without
    /// labels that it is read or owned through, and one that names no labelled record itself
    /// follows a record that does.
    #[test]
    fn no_row_is_left_without_the_labels_of_what_it_belongs_to() {
        let models = LabelledModels::read();
        let names_a_labelled_one = |table: &PgTableDescriptor| {
            !labelled_references(table).is_empty() || labelled_parent_list(table).is_some()
        };
        let leads_to_one = |table: &PgTableDescriptor| {
            table.access_control_column.is_none()
                && (names_a_labelled_one(table) || !followed_references(table).is_empty())
        };
        let mut following_none = BTreeSet::new();
        for table in pg_tables()
            .iter()
            .filter(|table| table.access_control_column.is_none())
        {
            let followed = followed_references(table);
            if let Some(parent) = parent_access_rule(table) {
                let is_followed = followed
                    .iter()
                    .any(|reference| reference.column == parent.parent_fk_column);
                let leads_on = find_table(&parent.parent_table).is_some_and(leads_to_one);
                assert_eq!(is_followed, leads_on, "{}", table.table_name);
            }
            let keys: HashSet<&str> = table
                .relations()
                .iter()
                .filter_map(|relation| relation.join_column)
                .collect();
            let by_key = table
                .relations()
                .iter()
                .filter(|relation| relation.join_column.is_some())
                .filter_map(target_table_of);
            let by_name = table
                .columns()
                .iter()
                .filter(|column| column.column_type == Some("Object ID"))
                .filter(|column| !keys.contains(column.name) && !is_decided_by_server(column.name))
                .filter_map(|column| models.model_named_by(column.name));
            let has_readers = !table.read_permissions().is_empty();
            if has_readers
                && followed.is_empty()
                && !names_a_labelled_one(table)
                && by_key.chain(by_name).any(leads_to_one)
            {
                following_none.insert(table.table_name);
            }
        }
        assert_eq!(following_none, BTreeSet::from(FOLLOWING_NONE));
    }

    #[test]
    fn every_listed_key_names_the_record_it_says_and_is_followed() -> Result<(), String> {
        for (table, column, named) in FOLLOWED {
            let place = format!("{table}.{column}");
            let table = find_table(table).ok_or_else(|| place.clone())?;
            assert!(find_column(table, column).is_some(), "{place}");
            for relation in table.relations() {
                if relation.join_column == Some(*column) {
                    assert_eq!(relation.target_table, *named, "{place}");
                }
            }
            let is_followed = followed_references(table)
                .iter()
                .any(|followed| followed.column == *column && followed.table.table_name == *named);
            assert!(is_followed, "{place}");
        }
        Ok(())
    }

    /// A key that may name a record of any kind may name one that carries no labels, or the very row
    /// that follows: a permission limited to labels would reach no such row, whatever the labels. The
    /// one that is followed names the resource a fix is for, and each kind of those carries labels.
    #[test]
    fn no_followed_record_names_one_that_carries_no_labels() -> Result<(), String> {
        fn find(followed: &[FollowedReference], of_any_kind: &mut BTreeSet<&'static str>) {
            for reference in followed {
                let named = labelled_references(reference.table);
                if named.iter().any(|reference| reference.of_any_kind) {
                    of_any_kind.insert(reference.table.table_name);
                }
                find(&reference.through, of_any_kind);
            }
        }
        let mut of_any_kind = BTreeSet::new();
        for table in pg_tables() {
            find(followed_references(table), &mut of_any_kind);
        }
        let fixes = "AutoRemediationSuggestion";
        assert_eq!(of_any_kind, BTreeSet::from([fixes]));
        let kinds = find_table(fixes)
            .and_then(|table| find_column(table, "resourceType"))
            .map(|column| column.allowed_values())
            .ok_or(fixes)?;
        assert!(!kinds.is_empty());
        for kind in kinds {
            let table = match *kind {
                "AwsAccount" | "AzureSubscription" | "GoogleCloudProject" => "CloudAccount",
                other => other,
            };
            let labels = find_table(table).and_then(|table| table.access_control_column);
            assert!(labels.is_some(), "{kind}");
        }
        Ok(())
    }

    /// The most that are followed one after the other cuts no way to a labelled record short.
    #[test]
    fn every_way_to_a_labelled_record_is_followed_to_its_end() {
        fn longest(followed: &[FollowedReference]) -> usize {
            followed
                .iter()
                .map(|reference| 1 + longest(&reference.through))
                .max()
                .unwrap_or_default()
        }
        let most = pg_tables()
            .iter()
            .map(|table| longest(&followed_by(table, MOST_FOLLOWED + 1)))
            .max();
        assert_eq!(most, Some(2));
        assert!(most < Some(MOST_FOLLOWED));
    }

    /// The model a column names starts a word of its name, and the longest name wins.
    #[test]
    fn a_columns_name_says_which_model_it_names() {
        let models = LabelledModels::read();
        let named = |column: &str| models.model_named_by(column).map(|table| table.table_name);
        assert_eq!(named("monitorId"), Some("Monitor"));
        assert_eq!(named("currentActiveAlertId"), Some("Alert"));
        assert_eq!(
            named("onCallDutyPolicyScheduleId"),
            Some("OnCallDutyPolicySchedule")
        );
        assert_eq!(named("aiAgentId"), Some("AIAgent"));
        assert_eq!(named("resourceId"), None);
        assert_eq!(named("premonitorId"), None);
        assert_eq!(named("monitor"), None);
    }
}

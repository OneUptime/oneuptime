//! The labelled records a row of a model without labels of its own names: Node's
//! `ReadPermission.getLabelledReferences`. The label rule weighs such a row by the labels of the
//! records it names - a note by its incident, an AI run by its monitor, an on-call time log by its
//! schedule - on a read, a create, a change and a delete.

use crate::metadata::{find_table, SYSTEM_SERVER_OWNED_COLUMNS};
use crate::owned_scope::owned_through;
use crate::rbac::label_join_of;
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
];

/// Plain id columns naming a labelled record the row is not about: a measurement's backfill
/// cursor (Node's `PLAIN_COLUMNS_NAMING_RECORDS_THE_ROW_IS_NOT_ABOUT`).
const NAMING_RECORDS_THE_ROW_IS_NOT_ABOUT: &[&str] = &[
    "IncidentMeasurement.backfillCursorId",
    "AlertMeasurement.backfillCursorId",
    "ScheduledMaintenanceMeasurement.backfillCursorId",
];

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
                for parent in owned.parents {
                    add(key, find_table(parent));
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

/// Node's `UserAttribution.isDecidedByServer`, of a column's name: who did something to the row
/// (`archivedByUserId`), and what created or last changed it.
fn is_decided_by_server(column: &str) -> bool {
    column.ends_with("ByUserId") || SYSTEM_SERVER_OWNED_COLUMNS.contains(&column)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Who did something to a row, and what created it, is no record the row is about.
    #[test]
    fn who_acted_is_no_record_the_row_is_about() {
        for column in [
            "createdByUserId",
            "archivedByUserId",
            "createdByActorId",
            "lastModifiedByActorId",
        ] {
            assert!(is_decided_by_server(column), "{column}");
        }
        assert!(!is_decided_by_server("userId"));
        assert!(!is_decided_by_server("monitorId"));
    }
}

//! Whether a record is a private incident, alert or episode, or part of one, read as Node's
//! `DatabaseService.getPrivateRecordIds` reads it (`PrivateRecordPermission`,
//! `Common/Types/PrivateRecord/PrivateRecordParts.ts`). A workflow starts on neither (#8914):
//! its steps see no private record, and the event that starts it hands the run what an update
//! changed.
//!
//! A record is private when its own `isPrivate` is set; a part of one, when the private record
//! its key column names is private, and not deleted. Parts are the models Node reads through a
//! private record (`@CanAccessIfCanReadOn(<relation>)`, [`READ_THROUGH`]) and those
//! `ALSO_PART_OF` names by their keys ([`ALSO_PART_OF`]). The row itself is read whether it is
//! deleted or not, as Node reads it (`_findBy(…, withDeleted)`), so a soft-deleted note still
//! says whose it was.

use ou_schema_ir::PgTableDescriptor;
use sqlx::PgPool;

/// `PRIVATE_RECORD_TABLES`: the records that can be private.
pub const PRIVATE_RECORD_KINDS: [&str; 4] =
    ["Incident", "Alert", "IncidentEpisode", "AlertEpisode"];

/// The models Node reads through a private record, by the relation their
/// `@CanAccessIfCanReadOn` names.
pub const READ_THROUGH: &[(&str, &str)] = &[
    ("AlertEpisodeFeed", "alertEpisode"),
    ("AlertEpisodeInternalNote", "alertEpisode"),
    ("AlertEpisodeMember", "alert"),
    ("AlertEpisodeOwnerTeam", "alertEpisode"),
    ("AlertEpisodeOwnerUser", "alertEpisode"),
    ("AlertEpisodeStateTimeline", "alertEpisode"),
    ("AlertFeed", "alert"),
    ("AlertInternalNote", "alert"),
    ("AlertMeasurementValue", "alert"),
    ("AlertOwnerTeam", "alert"),
    ("AlertOwnerUser", "alert"),
    ("AlertStateTimeline", "alert"),
    ("AlertVideoCall", "alert"),
    ("IncidentAlert", "incident"),
    ("IncidentEpisodeFeed", "incidentEpisode"),
    ("IncidentEpisodeInternalNote", "incidentEpisode"),
    ("IncidentEpisodeMember", "incident"),
    ("IncidentEpisodeOwnerTeam", "incidentEpisode"),
    ("IncidentEpisodeOwnerUser", "incidentEpisode"),
    ("IncidentEpisodePublicNote", "incidentEpisode"),
    ("IncidentEpisodeRoleMember", "incidentEpisode"),
    ("IncidentEpisodeStateTimeline", "incidentEpisode"),
    ("IncidentFeed", "incident"),
    ("IncidentInternalNote", "incident"),
    ("IncidentMeasurementValue", "incident"),
    ("IncidentMember", "incident"),
    ("IncidentOwnerTeam", "incident"),
    ("IncidentOwnerUser", "incident"),
    ("IncidentPostmortemActionItem", "incident"),
    ("IncidentPostmortemComment", "incident"),
    ("IncidentPostmortemVersion", "incident"),
    ("IncidentPublicNote", "incident"),
    ("IncidentSla", "incident"),
    ("IncidentStateTimeline", "incident"),
    ("IncidentVideoCall", "incident"),
];

/// `ALSO_PART_OF`: the models that are part of a private record through keys of their own,
/// besides the record they are read through.
pub const ALSO_PART_OF: &[(&str, &[&str])] = &[
    ("AlertEpisodeMember", &["alertEpisodeId"]),
    ("IncidentEpisodeMember", &["incidentEpisodeId"]),
    ("IncidentAlert", &["alertId"]),
    (
        "OnCallDutyPolicyExecutionLog",
        &[
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "triggeredByIncidentEpisodeId",
            "triggeredByAlertEpisodeId",
        ],
    ),
    (
        "OnCallDutyPolicyExecutionLogTimeline",
        &[
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "triggeredByIncidentEpisodeId",
            "triggeredByAlertEpisodeId",
        ],
    ),
    ("RunbookExecution", &["incidentId", "alertId"]),
    ("AutoRemediationSuggestion", &["incidentId", "alertId"]),
    ("CallLog", &["incidentId", "alertId"]),
    ("EmailLog", &["incidentId", "alertId"]),
    ("LlmLog", &["incidentId", "alertId"]),
    ("PushNotificationLog", &["incidentId", "alertId"]),
    ("SmsLog", &["incidentId", "alertId"]),
    ("TelegramLog", &["incidentId", "alertId"]),
    ("WebhookLog", &["incidentId", "alertId"]),
    ("WhatsAppLog", &["incidentId", "alertId"]),
    (
        "WorkspaceNotificationLog",
        &[
            "incidentId",
            "alertId",
            "incidentEpisodeId",
            "alertEpisodeId",
        ],
    ),
];

/// A column that says which private record a row is, or is part of (`PrivateRecordColumn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivateRecordColumn {
    /// The private record's table.
    pub record_table: &'static str,
    /// The row's column naming the record: `_id` for the record itself.
    pub column: &'static str,
    /// Whether the row is the record itself (`isRecord`): its own `isPrivate` says.
    pub is_record: bool,
}

/// `PrivateRecordPermission.getPrivateRecordColumns`: the record itself, or the record it is
/// read through, then each record `ALSO_PART_OF` names it part of by a key.
pub fn private_record_columns(table: &PgTableDescriptor) -> Vec<PrivateRecordColumn> {
    let mut columns = Vec::new();
    if PRIVATE_RECORD_KINDS.contains(&table.table_name) {
        columns.push(PrivateRecordColumn {
            record_table: table.table_name,
            column: "_id",
            is_record: true,
        });
    }
    let read_through = READ_THROUGH
        .iter()
        .filter(|(name, _)| *name == table.table_name)
        .filter_map(|(_, relation)| part_column(table, |property, _| property == *relation));
    columns.extend(read_through);
    let keys = ALSO_PART_OF
        .iter()
        .filter(|(name, _)| *name == table.table_name)
        .flat_map(|(_, keys)| keys.iter());
    columns.extend(
        keys.filter_map(|key| part_column(table, |_, join_column| join_column == Some(*key))),
    );
    columns
}

/// The key column of `table`'s many-to-one relation to a private record that `is_it` picks,
/// by the relation's property and its join column.
fn part_column(
    table: &PgTableDescriptor,
    is_it: impl Fn(&str, Option<&str>) -> bool,
) -> Option<PrivateRecordColumn> {
    table
        .relations()
        .iter()
        .filter(|relation| {
            relation.relation_type == "many-to-one"
                && PRIVATE_RECORD_KINDS.contains(&relation.target_table)
        })
        .find(|relation| is_it(relation.property_name, relation.join_column))
        .and_then(|relation| {
            Some(PrivateRecordColumn {
                record_table: relation.target_table,
                column: relation.join_column?,
                is_record: false,
            })
        })
}

/// `DatabaseService.isAboutPrivateRecord`: whether row `id` of `table` is a private record,
/// or part of one, as the database holds it now, its deleted row included. A row that is not
/// there hands a run nothing but its id, and is let through, as Node lets it.
pub async fn is_about_private_record(
    pool: &PgPool,
    table: &PgTableDescriptor,
    id: &str,
) -> Result<bool, sqlx::Error> {
    let columns = private_record_columns(table);
    if columns.is_empty() {
        return Ok(false);
    }
    // Every name here is the schema's own, never the caller's.
    let checks: Vec<String> = columns
        .iter()
        .map(|column| {
            if column.is_record {
                return "part.\"isPrivate\" IS TRUE".to_string();
            }
            format!(
                "EXISTS (SELECT 1 FROM \"{record}\" AS whole WHERE whole.\"_id\" = part.\"{key}\" \
                 AND whole.\"isPrivate\" = true AND whole.\"deletedAt\" IS NULL)",
                record = column.record_table,
                key = column.column,
            )
        })
        .collect();
    let sql = format!(
        "SELECT ({checks}) AS is_private FROM \"{table}\" AS part WHERE part.\"_id\" = $1::uuid",
        checks = checks.join(" OR "),
        table = table.table_name,
    );
    let is_private: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(is_private == Some(true))
}

#[cfg(test)]
mod schema_guard_tests {
    use super::*;
    use ou_schema_ir::pg_tables;
    use std::collections::BTreeSet;

    #[test]
    fn read_through_matches_every_schema_table_reading_through_a_private_record() {
        let listed: BTreeSet<(&str, &str)> = READ_THROUGH.iter().copied().collect();
        assert_eq!(
            listed.len(),
            READ_THROUGH.len(),
            "duplicate in READ_THROUGH"
        );

        let mut expected: BTreeSet<(&str, &str)> = BTreeSet::new();
        for table in pg_tables() {
            let Some(rel_name) = table.can_access_if_can_read_on else {
                continue;
            };
            let targets_private = table.relations().iter().any(|r| {
                r.property_name == rel_name && PRIVATE_RECORD_KINDS.contains(&r.target_table)
            });
            if targets_private {
                expected.insert((table.table_name, rel_name));
            }
        }
        assert_eq!(
            listed, expected,
            "READ_THROUGH must match every table with @CanAccessIfCanReadOn targeting a private record"
        );
    }

    #[test]
    fn also_part_of_accounts_for_every_other_table_with_fk_to_a_private_record() {
        // Tables with a foreign key to Incident/Alert/Episode that are independent records rather
        // than privacy-inheriting parts of the linked private record.
        const NON_PART_PRIVATE_FK_TABLES: &[&str] = &[
            "AIConversation",
            "AutoRemediationDecision",
            "DataAlert",
            "DataSecurityIssue",
            "FormSubmission",
            "IncidentPostmortemDocument",
            "IncidentPostmortemDocumentEdit",
            "RumSessionPin",
            "RumSessionReplayView",
            "SecurityCase",
            "UserOnCallLog",
            "UserOnCallLogTimeline",
        ];

        let read_through_tables: BTreeSet<&str> = READ_THROUGH.iter().map(|&(t, _)| t).collect();
        let also_tables: BTreeSet<&str> = ALSO_PART_OF.iter().map(|&(t, _)| t).collect();
        let non_part: BTreeSet<&str> = NON_PART_PRIVATE_FK_TABLES.iter().copied().collect();
        assert!(
            also_tables.is_disjoint(&non_part),
            "table appears in both ALSO_PART_OF and NON_PART_PRIVATE_FK_TABLES"
        );

        let mut schema_other_fk: BTreeSet<&str> = BTreeSet::new();
        for table in pg_tables() {
            if PRIVATE_RECORD_KINDS.contains(&table.table_name)
                || read_through_tables.contains(table.table_name)
            {
                continue;
            }
            let has_fk = table.relations().iter().any(|r| {
                r.relation_type == "many-to-one"
                    && PRIVATE_RECORD_KINDS.contains(&r.target_table)
                    && r.join_column.is_some()
            });
            if has_fk {
                schema_other_fk.insert(table.table_name);
            }
        }
        let covered: BTreeSet<&str> = also_tables
            .iter()
            .copied()
            .filter(|t| !read_through_tables.contains(t))
            .chain(non_part.iter().copied())
            .collect();
        assert_eq!(
            covered, schema_other_fk,
            "ALSO_PART_OF is out of step with tables holding FKs to private records"
        );
    }
}

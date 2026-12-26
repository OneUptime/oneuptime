//! Alerts and incidents from security matches, as Node's `SecurityEvent/SecurityEventAlerting.ts`
//! opens them for the detection rules and the threat-intel matcher: one open record per match's
//! fingerprint (`seriesFingerprint`), so a still-firing rule updates nothing and a resolved one
//! opens a fresh record. Each record is created through its table's hooks, so its number, its
//! on-call policies, its owners and its workspace channels are as any alert's or incident's, and
//! linked to the exact OneUptime resources (`Host`, `DockerHost`, `PodmanHost`,
//! `KubernetesCluster`, `OpenStackCloud`, `NetworkDevice`, `CloudResource`, `Service`) its
//! entities and event log sources name ([`crate::security_entity_links::read_match_affected_resources`]).

use crate::security_data_hooks::common::{id_of, table};
use crate::security_entity_links::{read_match_affected_resources, EventConnectionWindow};
use crate::security_signals::entities::SecurityEntity;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{CreateBy, InteractionProps, PgRow, PgService};
use ou_model_hooks::state_order;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

const LIMIT_PER_PROJECT: i64 = 10_000;

/// A match that opens an alert or an incident (`AlertableMatch`).
#[derive(Debug, Clone, Default)]
pub struct AlertableMatch {
    /// Stable dedupe key, e.g. `detection-rule:<id>:<hash>`.
    pub fingerprint: String,
    /// The keys the same match had before (#11130).
    pub former_fingerprints: Vec<String>,
    /// The record's title.
    pub title: String,
    /// Its description.
    pub description: String,
    /// Its root cause.
    pub root_cause: String,
    /// What the match is about.
    pub entities: Vec<SecurityEntity>,
    /// The resources the record is about, by its relation to them: `cloudResources`,
    /// `databaseServers`, `services` (`affectedResources`).
    pub affected_resources: Map<String, Value>,
}

/// The open record of a match (`DedupedRecordOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRecord {
    /// The match's fingerprint.
    pub fingerprint: String,
    /// The alert or incident.
    pub record_id: Uuid,
    /// Whether this call opened it.
    pub is_new: bool,
}

/// Which record a match opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityRecordKind {
    /// An alert.
    Alert,
    /// An incident.
    Incident,
}

impl SecurityRecordKind {
    fn table_name(self) -> &'static str {
        match self {
            Self::Alert => "Alert",
            Self::Incident => "Incident",
        }
    }

    fn state_table(self) -> &'static str {
        match self {
            Self::Alert => "AlertState",
            Self::Incident => "IncidentState",
        }
    }

    fn state_column(self) -> &'static str {
        match self {
            Self::Alert => "currentAlertStateId",
            Self::Incident => "currentIncidentStateId",
        }
    }

    fn severity_column(self) -> &'static str {
        match self {
            Self::Alert => "alertSeverityId",
            Self::Incident => "incidentSeverityId",
        }
    }

    fn severity_table(self) -> &'static str {
        match self {
            Self::Alert => "AlertSeverity",
            Self::Incident => "IncidentSeverity",
        }
    }
}

/// The project's states of `kind` that are not resolved: below its resolved state
/// (`getUnresolvedAlertStateIds`, `getUnresolvedIncidentStateIds`).
pub(crate) async fn unresolved_state_ids(
    service: &PgService,
    kind: SecurityRecordKind,
    project_id: Uuid,
) -> Result<Vec<String>, String> {
    let state_table = kind.state_table();
    let definition = state_order::state_list_of_table(state_table)
        .ok_or_else(|| format!("No state list is defined for {state_table}."))?;
    let found = service
        .find_by(
            table(state_table).map_err(|e| e.to_string())?,
            Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]),
            Some(&Map::from_iter(
                [
                    "_id",
                    "order",
                    "isCreatedState",
                    "isAcknowledgedState",
                    "isResolvedState",
                    "isArchived",
                ]
                .map(|c| (c.to_string(), Value::Bool(true))),
            )),
            None,
            0,
            200,
            &InteractionProps::root(),
            false,
        )
        .await
        .map_err(|e| format!("The {state_table} rows could not be read: {e}"))?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|row| state_order::to_state_list_row(definition, row))
        .collect();
    Ok(state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isResolvedState")
                && state_order::reached_built_in(definition, &rows, row) != Some("isResolvedState")
        })
        .map(|row| row.id)
        .collect())
}

/// Every key a batch's open records are looked up by (`getMatchLookupFingerprints`).
fn lookup_fingerprints(matches: &[AlertableMatch]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for m in matches {
        for key in std::iter::once(&m.fingerprint).chain(m.former_fingerprints.iter()) {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
    }
    keys
}

/// [`open_deduped_records_with_outcomes`], for a caller that only counts: how many it opened.
pub async fn open_deduped_records(
    service: &PgService,
    pool: &PgPool,
    kind: SecurityRecordKind,
    project_id: Uuid,
    severity_id: Uuid,
    matches: &[AlertableMatch],
    log_label: &str,
) -> u64 {
    open_deduped_records_with_links(
        service,
        pool,
        None,
        kind,
        project_id,
        severity_id,
        matches,
        None,
        log_label,
    )
    .await
}

/// [`open_deduped_records_with_outcomes_and_links`], for a caller that only counts: how many it
/// opened, linking each new alert or incident to the exact records its entities and event log
/// sources name in `event_window`.
#[allow(clippy::too_many_arguments)]
pub async fn open_deduped_records_with_links(
    service: &PgService,
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    kind: SecurityRecordKind,
    project_id: Uuid,
    severity_id: Uuid,
    matches: &[AlertableMatch],
    event_window: Option<EventConnectionWindow>,
    log_label: &str,
) -> u64 {
    open_deduped_records_with_outcomes_and_links(
        service,
        pool,
        clickhouse,
        kind,
        project_id,
        severity_id,
        matches,
        event_window,
        log_label,
    )
    .await
    .iter()
    .map(|record| u64::from(record.is_new))
    .sum()
}

/// Opens a record of `kind` for each match with none open, at `severity_id`; a match whose
/// fingerprint has an open record opens nothing (`openDedupedAlertsWithOutcomes`,
/// `openDedupedIncidentsWithOutcomes`). A create that fails is logged and the rest go on.
/// Returns the open record of each match that has one now, newly opened or not.
pub async fn open_deduped_records_with_outcomes(
    service: &PgService,
    pool: &PgPool,
    kind: SecurityRecordKind,
    project_id: Uuid,
    severity_id: Uuid,
    matches: &[AlertableMatch],
    log_label: &str,
) -> Vec<OpenRecord> {
    open_deduped_records_with_outcomes_and_links(
        service,
        pool,
        None,
        kind,
        project_id,
        severity_id,
        matches,
        None,
        log_label,
    )
    .await
}

/// Opens deduped alerts or incidents and links each newly opened record to its match's
/// `affected_resources` plus every exact OneUptime resource named by its `entities` and
/// event log sources in `event_window`.
#[allow(clippy::too_many_arguments)]
pub async fn open_deduped_records_with_outcomes_and_links(
    service: &PgService,
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    kind: SecurityRecordKind,
    project_id: Uuid,
    severity_id: Uuid,
    matches: &[AlertableMatch],
    event_window: Option<EventConnectionWindow>,
    log_label: &str,
) -> Vec<OpenRecord> {
    if matches.is_empty() {
        return Vec::new();
    }
    let unresolved = match unresolved_state_ids(service, kind, project_id).await {
        Ok(ids) => ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect::<Vec<Uuid>>(),
        Err(error) => {
            tracing::error!(%project_id, error = %error, "{log_label}: the open records could not be read; none is opened");
            return Vec::new();
        }
    };
    let sql = format!(
        r#"SELECT "_id", "seriesFingerprint" FROM "{}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "seriesFingerprint" = ANY($2) AND "{}" = ANY($3)
           LIMIT $4"#,
        kind.table_name(),
        kind.state_column()
    );
    let open: HashMap<String, Uuid> = match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(lookup_fingerprints(matches))
        .bind(&unresolved)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| {
                let fingerprint: Option<String> = row.try_get("seriesFingerprint").ok()?;
                Some((fingerprint?, row.try_get("_id").ok()?))
            })
            .collect(),
        Err(error) => {
            tracing::error!(%project_id, error = %error, "{log_label}: the open records could not be read; none is opened");
            return Vec::new();
        }
    };
    let Ok(record_table) = table(kind.table_name()) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for m in matches {
        let is_open = std::iter::once(&m.fingerprint)
            .chain(&m.former_fingerprints)
            .find_map(|key| open.get(key));
        if let Some(record_id) = is_open {
            records.push(OpenRecord {
                fingerprint: m.fingerprint.clone(),
                record_id: *record_id,
                is_new: false,
            });
            continue;
        }
        // Read only for a match that opens a record: an already-open record keeps its links.
        let mut data: PgRow = read_match_affected_resources(
            pool,
            clickhouse,
            project_id,
            &m.affected_resources,
            &m.entities,
            event_window,
        )
        .await;
        data.insert("projectId".into(), json!(project_id.to_string()));
        data.insert("title".into(), json!(m.title));
        data.insert("description".into(), json!(m.description));
        data.insert(
            kind.severity_column().into(),
            json!(severity_id.to_string()),
        );
        data.insert("seriesFingerprint".into(), json!(m.fingerprint));
        data.insert("isCreatedAutomatically".into(), json!(true));
        data.insert("rootCause".into(), json!(m.root_cause));
        match service
            .create_with(record_table, CreateBy::new(data, InteractionProps::root()))
            .await
        {
            Ok(created) => {
                let record_id = id_of(&created.record, "_id");
                if let Some(record_id) = record_id.and_then(|id| Uuid::parse_str(&id).ok()) {
                    records.push(OpenRecord {
                        fingerprint: m.fingerprint.clone(),
                        record_id,
                        is_new: true,
                    });
                }
            }
            Err(error) => {
                let what = kind.table_name().to_lowercase();
                tracing::error!(%project_id, error = %error, "{log_label}: failed creating {what}");
            }
        }
    }
    records
}

/// A project severity, as [`pick_severity_by_precedence`] weighs it.
#[derive(Debug, Clone)]
pub struct ProjectSeverity {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Whether it is archived.
    pub is_archived: bool,
}

/// The severity a record opens at: the explicit one when it is still the project's, else the
/// live one named as the source's label, else the most severe for a severe source and the least
/// for any other (`pickSeverityByPrecedence`). `severities` come in the project's order.
pub fn pick_severity_by_precedence(
    severities: &[ProjectSeverity],
    explicit: Option<Uuid>,
    label: &str,
    is_severe: bool,
) -> Option<Uuid> {
    if severities.is_empty() {
        return None;
    }
    if let Some(explicit) = explicit {
        if severities.iter().any(|s| s.id == explicit) {
            return Some(explicit);
        }
    }
    let live: Vec<&ProjectSeverity> = severities.iter().filter(|s| !s.is_archived).collect();
    if live.is_empty() {
        return None;
    }
    if let Some(named) = live
        .iter()
        .find(|s| s.name.to_lowercase() == label.to_lowercase())
    {
        return Some(named.id);
    }
    let chosen = if is_severe { live.first() } else { live.last() };
    chosen.map(|s| s.id)
}

/// The severity of `kind` a record of the project opens at (`resolveAlertSeverityIdForProject`,
/// `resolveIncidentSeverityIdForProject`).
pub async fn resolve_severity_id(
    pool: &PgPool,
    kind: SecurityRecordKind,
    project_id: Uuid,
    explicit: Option<Uuid>,
    label: &str,
    is_severe: bool,
) -> Result<Option<Uuid>, String> {
    let sql = format!(
        r#"SELECT "_id", "name", "isArchived" FROM "{}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
           LIMIT $2"#,
        kind.severity_table()
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("The project's severities could not be read: {e}"))?;
    let severities: Vec<ProjectSeverity> = rows
        .iter()
        .filter_map(|row| {
            Some(ProjectSeverity {
                id: row.try_get("_id").ok()?,
                name: row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                is_archived: row
                    .try_get::<Option<bool>, _>("isArchived")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
            })
        })
        .collect();
    Ok(pick_severity_by_precedence(
        &severities,
        explicit,
        label,
        is_severe,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn severity(name: &str, archived: bool) -> ProjectSeverity {
        ProjectSeverity {
            id: Uuid::new_v4(),
            name: name.to_string(),
            is_archived: archived,
        }
    }

    #[test]
    fn a_severity_is_picked_explicit_then_by_name_then_by_rank() {
        let critical = severity("Critical", false);
        let high = severity("High", false);
        let low = severity("Low", false);
        let archived = severity("Medium", true);
        let all = vec![
            critical.clone(),
            high.clone(),
            archived.clone(),
            low.clone(),
        ];
        assert_eq!(
            pick_severity_by_precedence(&all, Some(archived.id), "medium", false),
            Some(archived.id)
        );
        assert_eq!(
            pick_severity_by_precedence(&all, None, "HIGH", false),
            Some(high.id)
        );
        assert_eq!(
            pick_severity_by_precedence(&all, None, "medium", true),
            Some(critical.id)
        );
        assert_eq!(
            pick_severity_by_precedence(&all, None, "medium", false),
            Some(low.id)
        );
        assert_eq!(pick_severity_by_precedence(&[], None, "x", true), None);
    }
}

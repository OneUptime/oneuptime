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
use crate::security_kept_matches::Failure;
use crate::security_signals::entities::SecurityEntity;
use chrono::{DateTime, Utc};
use ou_config::automatic_records::AutomaticRecord;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{CreateBy, InteractionProps, PgRow, PgService};
use ou_model_hooks::state_order;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

const LIMIT_PER_PROJECT: i64 = 10_000;
/// `Alert.title` and `Incident.title` are `character varying(500)`.
const MAX_RECORD_TITLE_LENGTH: usize = 500;

fn cut_record_title(title: &str) -> String {
    if title.chars().count() <= MAX_RECORD_TITLE_LENGTH {
        return title.to_string();
    }
    let kept: String = title
        .chars()
        .take(MAX_RECORD_TITLE_LENGTH.saturating_sub(1))
        .collect();
    format!("{kept}…")
}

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

impl From<SecurityRecordKind> for AutomaticRecord {
    fn from(kind: SecurityRecordKind) -> Self {
        match kind {
            SecurityRecordKind::Alert => Self::Alert,
            SecurityRecordKind::Incident => Self::Incident,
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

/// The matches to open records of one kind for.
#[derive(Debug, Clone, Copy)]
pub struct RecordsToOpen<'a> {
    /// Which records.
    pub kind: SecurityRecordKind,
    /// The project.
    pub project_id: Uuid,
    /// The severity they open at.
    pub severity_id: Uuid,
    /// What matched.
    pub matches: &'a [AlertableMatch],
    /// When its events happened: whose log sources a new record is linked to.
    pub event_window: Option<EventConnectionWindow>,
    /// For matches that are judged again: when they were first. A record that was opened since is
    /// theirs, also once somebody resolved or deleted it.
    pub first_judged_at: Option<DateTime<Utc>>,
    /// Who opens them, in the server's log.
    pub log_label: &'a str,
}

/// What became of the matches of [`open_deduped_records`].
#[derive(Debug, Default)]
pub struct DedupedRecords {
    /// The record of each match that has one now, newly opened or not. One that somebody deleted
    /// is none, and none is opened in its place.
    pub open: Vec<OpenRecord>,
    /// The fingerprint of each whose record could not be opened, and why.
    pub unwritten: Vec<(String, Failure)>,
}

impl DedupedRecords {
    /// How many it opened.
    pub fn opened(&self) -> u64 {
        self.open
            .iter()
            .map(|record| u64::from(record.is_new))
            .sum()
    }
}

/// The record each of the matches has already, by its fingerprint, and whether it is there still:
/// the open one, or for matches that are judged again one that was opened since they first were.
async fn read_records(
    service: &PgService,
    pool: &PgPool,
    to_open: &RecordsToOpen<'_>,
) -> Result<HashMap<String, (Uuid, bool)>, String> {
    let kind = to_open.kind;
    let unresolved: Vec<Uuid> = unresolved_state_ids(service, kind, to_open.project_id)
        .await?
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let sql = format!(
        r#"SELECT DISTINCT ON ("seriesFingerprint") "seriesFingerprint", "_id", "isThere"
           FROM (SELECT "seriesFingerprint", "_id", "createdAt", "deletedAt" IS NULL AS "isThere",
                        "deletedAt" IS NULL AND "{state}" = ANY($3) AS "isOpen"
                 FROM "{table}"
                 WHERE "projectId" = $1 AND "seriesFingerprint" = ANY($2)) records
           WHERE "isOpen" OR "createdAt" >= $4
           ORDER BY "seriesFingerprint", "isOpen" DESC, "isThere" DESC, "createdAt" DESC"#,
        table = kind.table_name(),
        state = kind.state_column()
    );
    let records: Vec<(String, Uuid, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(to_open.project_id)
        .bind(lookup_fingerprints(to_open.matches))
        .bind(&unresolved)
        .bind(to_open.first_judged_at)
        .fetch_all(pool)
        .await
        .map_err(|error| format!("The open records could not be read: {error}"))?;
    Ok(records
        .into_iter()
        .map(|(fingerprint, id, is_there)| (fingerprint, (id, is_there)))
        .collect())
}

/// Opens a record of a kind for each match with none open, linked to the match's
/// `affected_resources` and to every OneUptime resource its entities and the log sources of its
/// events name; a match whose fingerprint has an open record opens nothing
/// (`openDedupedAlertsWithOutcomes`, `openDedupedIncidentsWithOutcomes`). Each match is tried,
/// whatever became of the others, and what failed is logged and returned. While this server opens
/// none of the kind by itself a match without one gets none, and is not among what failed: it
/// opens its record when it is found again after that.
pub async fn open_deduped_records(
    deps: &ExecutorDeps,
    clickhouse: Option<&ClickHouseClient>,
    to_open: &RecordsToOpen<'_>,
) -> DedupedRecords {
    let (service, pool) = (deps.service.as_ref(), &deps.pool);
    let &RecordsToOpen {
        kind,
        project_id,
        severity_id,
        matches,
        event_window,
        log_label,
        ..
    } = to_open;
    if matches.is_empty() {
        return DedupedRecords::default();
    }
    let read = async {
        let record_table = table(kind.table_name()).map_err(|error| error.to_string())?;
        let records = read_records(service, pool, to_open).await?;
        Ok::<_, String>((records, record_table))
    };
    let (records, record_table) = match read.await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%project_id, %error, "{log_label}: none of the {kind:?} records is opened");
            let unwritten = matches
                .iter()
                .map(|m| (m.fingerprint.clone(), Failure::from(error.clone())));
            return DedupedRecords {
                open: Vec::new(),
                unwritten: unwritten.collect(),
            };
        }
    };
    let opens = deps.env.opens_automatically(kind.into());
    let mut done = DedupedRecords::default();
    for m in matches {
        let has_one = std::iter::once(&m.fingerprint)
            .chain(&m.former_fingerprints)
            .find_map(|key| records.get(key));
        if let Some(&(record_id, is_there)) = has_one {
            if is_there {
                done.open.push(OpenRecord {
                    fingerprint: m.fingerprint.clone(),
                    record_id,
                    is_new: false,
                });
            }
            continue;
        }
        if !opens {
            tracing::debug!(%project_id, %m.fingerprint, "{log_label}: no {kind:?} is opened, as this server opens none by itself");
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
        data.insert("title".into(), json!(cut_record_title(&m.title)));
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
                    done.open.push(OpenRecord {
                        fingerprint: m.fingerprint.clone(),
                        record_id,
                        is_new: true,
                    });
                }
            }
            Err(error) => {
                let what = format!(
                    "The {} could not be opened",
                    kind.table_name().to_lowercase()
                );
                let failure = Failure::of_write(&what, &error);
                tracing::error!(%project_id, error = %failure, "{log_label}");
                done.unwritten.push((m.fingerprint.clone(), failure));
            }
        }
    }
    done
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

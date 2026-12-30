//! What a security case's triage starts from (Node's `SecurityCaseAIContextBuilder.read`): the
//! case and everything the project knows around it, read once.
//!
//! The case, its latest detections, the OneUptime records its entities are with what is happening
//! on them, where its values appear in the logs and traces, the incident it declared, the protected
//! entities, the playbooks that are on, the latest notes and the risk of its entities. The case
//! must exist; everything around it is enrichment, and a read of it that fails leaves its part out.
//!
//! Everyone who may see the case reads its triage, so every read here is made for them
//! ([`ReadAudience`]): what an owner or a label sets apart from any of them - a host, a monitor, an
//! incident open on one, the logs that name the case's address - is left out, as the case's
//! Connected Signals page leaves it out for each person who opens it.

use crate::security_case_connections::connections::{
    connections_for_case, SecurityConnectionsJson,
};
use crate::security_case_connections::telemetry::{
    telemetry_mentions_for_case, SecurityTelemetryMentionsJson,
};
use crate::security_case_connections::{
    SecurityConnectionCertainty, SecurityConnectionKind, SecurityConnectionReason,
};
use crate::security_data_hooks::common::{date_of, id_of, object, select, table, truthy_text_of};
use crate::security_entity_risk::recorder::risk_settings;
use crate::security_entity_risk::score::{
    entity_risk_key, read_contributions, risk_entities, Contribution,
};
use crate::security_protected_entities::ProtectedEntityRule;
use crate::security_signals::entities::{read_security_entities, SecurityEntity};
use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::feed::{user_text, FEED_NOBODY_NAMED};
use ou_model_hooks::security_playbook::playbook_action;
use ou_model_hooks::security_playbook_steps::{parse_steps, steps_in_words};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::Future;
use uuid::Uuid;

/// `MAX_TRIAGE_DETECTIONS`.
const MAX_DETECTIONS: u32 = 15;
/// `MAX_TRIAGE_NOTES`.
const MAX_NOTES: u32 = 5;
/// `MAX_TRIAGE_PLAYBOOKS`.
const MAX_PLAYBOOKS: u32 = 25;
/// `MAX_TRIAGE_LINKED_HOSTS`.
const MAX_LINKED_HOSTS: usize = 10;
/// `MAX_TRIAGE_ENTITY_RISKS`: the most of the case's entities whose risk is read.
const MAX_ENTITY_RISKS: usize = 10;
/// `MAX_TRIAGE_RISK_SOURCES`: the most sources said for each.
const MAX_RISK_SOURCES: usize = 8;
/// The most protected entities read.
const MAX_PROTECTED_ENTITIES: u32 = 500;
/// The most teams, and the most people, named as the owners of one host.
const MAX_OWNERS: u32 = 10;

/// Why the case itself could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FactsError {
    /// The case is gone: no other attempt finds it.
    CaseGone,
    /// The read failed.
    Failed(String),
}

impl std::fmt::Display for FactsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CaseGone => f.write_str(
                "Security case not found - it may have been deleted after the triage was queued.",
            ),
            Self::Failed(error) => f.write_str(error),
        }
    }
}

/// One of the project's own hosts the case's entities are (`TriageLinkedHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LinkedHost {
    pub(super) id: String,
    pub(super) name: String,
    /// The case entity it was found by.
    pub(super) matched_by: String,
    /// How sure the connection is, and why.
    pub(super) certainty: SecurityConnectionCertainty,
    pub(super) reason: SecurityConnectionReason,
    pub(super) os_type: Option<String>,
    pub(super) last_seen_at: Option<DateTime<Utc>>,
    pub(super) owner_teams: Vec<String>,
    pub(super) owner_users: Vec<String>,
}

/// A playbook that is on, which the triage may suggest (`TriagePlaybook`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OfferedPlaybook {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) trigger: Option<String>,
    /// Its steps in a line.
    pub(super) steps: String,
}

/// A note somebody of the team wrote on the case (`TriageNote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TeamNote {
    pub(super) author: String,
    pub(super) note: String,
    pub(super) posted_at: Option<DateTime<Utc>>,
}

/// The risk of one of the case's users, hosts or addresses: what every rule, feed and product
/// found about it this week adds up to, against the project's threshold (`TriageEntityRisk`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RiskOfEntity {
    pub(super) entity: SecurityEntity,
    pub(super) score: i64,
    pub(super) threshold: i64,
    pub(super) criticality: Option<String>,
    pub(super) sources: Vec<Contribution>,
}

/// What a triage starts from (`SecurityCaseTriageData`).
#[derive(Debug, Clone, Default)]
pub(super) struct CaseFacts {
    /// The case, with the names of its status and priority.
    pub(super) case: PgRow,
    /// Its detections, the latest first.
    pub(super) detections: Vec<PgRow>,
    pub(super) detection_total: usize,
    pub(super) linked_hosts: Vec<LinkedHost>,
    /// Everything in OneUptime its entities are, hosts included, with what is happening on each;
    /// none when it could not be read.
    pub(super) connections: Option<SecurityConnectionsJson>,
    /// Where its values appear in the logs and traces of its window; none when they could not be
    /// searched.
    pub(super) telemetry_mentions: Option<SecurityTelemetryMentionsJson>,
    /// The incident it declared, with the names of its state and severity.
    pub(super) incident: Option<PgRow>,
    pub(super) protected_entities: Vec<ProtectedEntityRule>,
    pub(super) playbooks: Vec<OfferedPlaybook>,
    pub(super) notes: Vec<TeamNote>,
    pub(super) entity_risks: Vec<RiskOfEntity>,
}

/// Reads a case's facts for its readers.
#[derive(Debug, Clone, Copy)]
pub(super) struct FactsReader<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) service: &'a PgService,
    pub(super) clickhouse: Option<&'a ClickHouseClient>,
    pub(super) project_id: Uuid,
    pub(super) case_id: Uuid,
    /// OneUptime's own reads, held to what everyone who may see the case may read.
    pub(super) props: &'a InteractionProps,
}

impl FactsReader<'_> {
    /// `SecurityCaseAIContextBuilder.read`.
    pub(super) async fn read(&self, now: DateTime<Utc>) -> Result<CaseFacts, FactsError> {
        let case = self
            .case()
            .await
            .map_err(|error| FactsError::Failed(error.to_string()))?
            .ok_or(FactsError::CaseGone)?;
        let detections = self
            .detections()
            .await
            .map_err(|error| FactsError::Failed(error.to_string()))?;
        let counted = case.get("detectionCount").and_then(Value::as_u64);
        let detection_total = counted
            .and_then(|count| usize::try_from(count).ok())
            .unwrap_or_default()
            .max(detections.len());
        let entities = read_security_entities(case.get("entities"));
        let incident_id = id_of(&case, "incidentId");
        let connections = self
            .enrichment(
                "what its entities are in OneUptime",
                connections_for_case(
                    self.pool,
                    self.service,
                    self.clickhouse,
                    self.project_id,
                    self.case_id,
                    self.props,
                    now,
                ),
            )
            .await;
        Ok(CaseFacts {
            linked_hosts: self
                .enrichment(
                    "the OneUptime hosts",
                    self.linked_hosts(connections.as_ref()),
                )
                .await,
            connections,
            telemetry_mentions: self
                .enrichment(
                    "where its values appear in the logs and traces",
                    telemetry_mentions_for_case(
                        self.pool,
                        self.service,
                        self.clickhouse,
                        self.project_id,
                        self.case_id,
                        self.props,
                        now,
                    ),
                )
                .await,
            incident: self
                .enrichment("the declared incident", self.incident(incident_id))
                .await,
            protected_entities: self
                .enrichment("the protected entities", self.protected_entities())
                .await,
            playbooks: self.enrichment("the playbooks", self.playbooks()).await,
            notes: self.enrichment("the notes", self.notes()).await,
            entity_risks: self
                .enrichment("the risk of its entities", self.entity_risks(&entities))
                .await,
            case,
            detections,
            detection_total,
        })
    }

    /// What `read` gives, or nothing when it fails: the triage goes on without it.
    async fn enrichment<T: Default>(
        &self,
        what: &str,
        read: impl Future<Output = Result<T, DbError>>,
    ) -> T {
        read.await.unwrap_or_else(|error| {
            tracing::error!(security_case_id = %self.case_id, "AI: could not read {what} of a security case; triaging it without them: {error}");
            T::default()
        })
    }

    /// Up to `limit` rows of `table_name`, held to the project and to who reads them.
    async fn rows(
        &self,
        table_name: &str,
        mut query: Map<String, Value>,
        columns: &Map<String, Value>,
        sort: Option<(&str, &str)>,
        limit: u32,
    ) -> Result<Vec<PgRow>, DbError> {
        query.insert("projectId".to_string(), json!(self.project_id.to_string()));
        let sort = sort.map(|(column, direction)| object([(column, json!(direction))]));
        let found = self
            .service
            .find_by(
                table(table_name)?,
                query,
                Some(columns),
                sort.as_ref(),
                0,
                limit,
                self.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// The rows about the case, as [`Self::rows`] reads them.
    async fn rows_of_case(
        &self,
        table_name: &str,
        columns: &Map<String, Value>,
        latest_by: &str,
        limit: u32,
    ) -> Result<Vec<PgRow>, DbError> {
        let of_case = object([("securityCaseId", json!(self.case_id.to_string()))]);
        self.rows(
            table_name,
            of_case,
            columns,
            Some((latest_by, "DESC")),
            limit,
        )
        .await
    }

    async fn case(&self) -> Result<Option<PgRow>, DbError> {
        let mut columns = select(&[
            "_id",
            "caseNumberWithPrefix",
            "title",
            "description",
            "source",
            "groupingKey",
            "entities",
            "mitreTactics",
            "mitreTechniques",
            "detectionCount",
            "firstDetectedAt",
            "lastDetectedAt",
            "createdAt",
            "incidentId",
        ]);
        columns.extend(named(["securityCaseStatus", "securityCasePriority"]));
        let query = object([("_id", json!(self.case_id.to_string()))]);
        let found = self.rows("SecurityCase", query, &columns, None, 1).await?;
        Ok(found.into_iter().next())
    }

    async fn detections(&self) -> Result<Vec<PgRow>, DbError> {
        let columns = select(&[
            "title",
            "description",
            "severity",
            "source",
            "ruleName",
            "entities",
            "eventCount",
            "fireCount",
            "firstSeenAt",
            "lastSeenAt",
            "sampleMessage",
        ]);
        self.rows_of_case("SecurityDetection", &columns, "lastSeenAt", MAX_DETECTIONS)
            .await
    }

    /// The project's own hosts among what the case's entities are, with what each is and who owns
    /// it (`readLinkedHosts`): from the case's connections, so the triage and the case's page say
    /// the same.
    async fn linked_hosts(
        &self,
        connections: Option<&SecurityConnectionsJson>,
    ) -> Result<Vec<LinkedHost>, DbError> {
        let mut linked = Vec::new();
        for resource in connections
            .into_iter()
            .flat_map(|connections| &connections.resources)
            .filter(|resource| resource.kind == SecurityConnectionKind::Host)
        {
            let Some(found_by) = resource.matches.first() else {
                continue;
            };
            linked.push(LinkedHost {
                id: resource.id.clone(),
                name: resource.name.clone(),
                matched_by: found_by.entity_value.clone(),
                certainty: resource.certainty,
                reason: found_by.reason,
                os_type: None,
                last_seen_at: None,
                owner_teams: Vec::new(),
                owner_users: Vec::new(),
            });
            if linked.len() == MAX_LINKED_HOSTS {
                break;
            }
        }
        if linked.is_empty() {
            return Ok(linked);
        }
        let ids: Vec<&str> = linked.iter().map(|host| host.id.as_str()).collect();
        let hosts = self
            .rows(
                "Host",
                object([("_id", json!({ "_type": "Includes", "value": ids }))]),
                &select(&["_id", "name", "hostIdentifier", "osType", "lastSeenAt"]),
                None,
                u32::try_from(MAX_LINKED_HOSTS).unwrap_or(u32::MAX),
            )
            .await?;
        let hosts: HashMap<String, PgRow> = hosts
            .into_iter()
            .filter_map(|host| Some((id_of(&host, "_id")?, host)))
            .collect();
        let mut names = PeopleNames::default();
        for host in &mut linked {
            if let Some(row) = hosts.get(&host.id) {
                let name =
                    truthy_text_of(row, "name").or_else(|| truthy_text_of(row, "hostIdentifier"));
                if let Some(name) = name {
                    host.name = name.to_string();
                }
                host.os_type = truthy_text_of(row, "osType").map(str::to_string);
                host.last_seen_at = row.get("lastSeenAt").and_then(date_of);
            }
            (host.owner_teams, host.owner_users) = self.host_owners(&host.id, &mut names).await?;
        }
        Ok(linked)
    }

    /// Who owns a host: its teams, and its people as every feed line names people
    /// (`readHostOwners`), never by an address: OneUptime AI repeats what it reads.
    async fn host_owners(
        &self,
        host_id: &str,
        names: &mut PeopleNames,
    ) -> Result<(Vec<String>, Vec<String>), DbError> {
        let of_host = || object([("hostId", json!(host_id))]);
        let teams = self
            .rows(
                "HostOwnerTeam",
                of_host(),
                &named(["team"]).collect(),
                None,
                MAX_OWNERS,
            )
            .await?
            .iter()
            .filter_map(|owner| name_of(owner, "team"))
            .map(str::to_string)
            .collect();
        let owners = self
            .rows(
                "HostOwnerUser",
                of_host(),
                &select(&["userId"]),
                None,
                MAX_OWNERS,
            )
            .await?;
        let mut users = Vec::new();
        for user_id in owners.iter().filter_map(|owner| id_of(owner, "userId")) {
            let name = names.of(self.service, self.project_id, &user_id).await?;
            if !name.is_empty() {
                users.push(name);
            }
        }
        Ok((teams, users))
    }

    /// The incident the case declared, one of its own, whoever owns it.
    async fn incident(&self, id: Option<String>) -> Result<Option<PgRow>, DbError> {
        let Some(id) = id else {
            return Ok(None);
        };
        let mut columns = select(&["incidentNumberWithPrefix", "title"]);
        columns.extend(named(["currentIncidentState", "incidentSeverity"]));
        let query = object([("_id", json!(id))]);
        let found = self.rows("Incident", query, &columns, None, 1).await?;
        Ok(found.into_iter().next())
    }

    async fn protected_entities(&self) -> Result<Vec<ProtectedEntityRule>, DbError> {
        let rows = self
            .rows(
                "SecurityProtectedEntity",
                Map::new(),
                &select(&["entityType", "value"]),
                None,
                MAX_PROTECTED_ENTITIES,
            )
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some(ProtectedEntityRule {
                    entity_type: truthy_text_of(row, "entityType")?.to_string(),
                    value: truthy_text_of(row, "value")?.to_string(),
                })
            })
            .collect())
    }

    async fn playbooks(&self) -> Result<Vec<OfferedPlaybook>, DbError> {
        let rows = self
            .rows(
                "SecurityPlaybook",
                object([("isEnabled", json!(true))]),
                &select(&["_id", "name", "description", "trigger", "steps"]),
                Some(("name", "ASC")),
                MAX_PLAYBOOKS,
            )
            .await?;
        let text = |row: &PgRow, column: &str| truthy_text_of(row, column).map(str::to_string);
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some(OfferedPlaybook {
                    id: Uuid::parse_str(&id_of(row, "_id")?).ok()?,
                    name: text(row, "name").unwrap_or_default(),
                    description: text(row, "description"),
                    trigger: text(row, "trigger"),
                    steps: parse_steps(row.get("steps"), playbook_action).map_or_else(
                        |_| "(its steps could not be read)".to_string(),
                        |steps| steps_in_words(&steps),
                    ),
                })
            })
            .collect())
    }

    async fn notes(&self) -> Result<Vec<TeamNote>, DbError> {
        let columns = select(&["note", "createdAt", "createdByUserId"]);
        let rows = self
            .rows_of_case("SecurityCaseNote", &columns, "createdAt", MAX_NOTES)
            .await?;
        let mut names = PeopleNames::default();
        let mut notes = Vec::new();
        for row in &rows {
            let author = match id_of(row, "createdByUserId") {
                Some(user_id) => names.of(self.service, self.project_id, &user_id).await?,
                None => String::new(),
            };
            notes.push(TeamNote {
                // Whoever wrote a note on the case is a teammate.
                author: if author.is_empty() || author == FEED_NOBODY_NAMED {
                    "A teammate".to_string()
                } else {
                    author
                },
                note: truthy_text_of(row, "note").unwrap_or_default().to_string(),
                posted_at: row.get("createdAt").and_then(date_of),
            });
        }
        Ok(notes)
    }

    /// How risky the case's users, hosts and addresses are across everything the project found
    /// about them this week (`readEntityRisks`): often more than the case's own detections say.
    async fn entity_risks(
        &self,
        entities: &[SecurityEntity],
    ) -> Result<Vec<RiskOfEntity>, DbError> {
        let entities: Vec<(String, String)> = entities
            .iter()
            .map(|entity| (entity.entity_type.clone(), entity.value.clone()))
            .collect();
        let keys: Vec<String> = risk_entities(&entities)
            .iter()
            .take(MAX_ENTITY_RISKS)
            .map(|(_, value)| entity_risk_key(value))
            .collect();
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self
            .rows(
                "SecurityEntityRisk",
                object([("entityKey", json!({ "_type": "Includes", "value": keys }))]),
                &select(&[
                    "entityType",
                    "entityValue",
                    "riskScore",
                    "criticality",
                    "contributions",
                ]),
                Some(("riskScore", "DESC")),
                u32::try_from(MAX_ENTITY_RISKS).unwrap_or(u32::MAX),
            )
            .await?;
        let score_of = |row: &PgRow| row.get("riskScore").and_then(Value::as_i64).unwrap_or(0);
        let scored: Vec<PgRow> = rows.into_iter().filter(|row| score_of(row) > 0).collect();
        if scored.is_empty() {
            return Ok(Vec::new());
        }
        let settings = risk_settings(self.pool, self.project_id).await;
        let threshold = settings.map_err(DbError::Database)?.threshold;
        Ok(scored
            .iter()
            .map(|row| {
                let mut sources = read_contributions(row.get("contributions"));
                sources.truncate(MAX_RISK_SOURCES);
                RiskOfEntity {
                    entity: SecurityEntity::new(
                        truthy_text_of(row, "entityType").unwrap_or("Entity"),
                        truthy_text_of(row, "entityValue").unwrap_or_default(),
                    ),
                    score: score_of(row),
                    threshold,
                    criticality: truthy_text_of(row, "criticality").map(str::to_string),
                    sources,
                }
            })
            .collect())
    }
}

/// Selects the name of each record `relations` names.
fn named<const N: usize>(relations: [&str; N]) -> impl Iterator<Item = (String, Value)> + '_ {
    relations
        .into_iter()
        .map(|relation| (relation.to_string(), json!({ "name": true })))
}

/// The name of the record `row` names under `relation`, when it has one.
pub(super) fn name_of<'a>(row: &'a PgRow, relation: &str) -> Option<&'a str> {
    row.get(relation)?
        .get("name")?
        .as_str()
        .filter(|name| !name.is_empty())
}

/// People as every feed line names them (`FeedPersonName.readNames`), each read once.
#[derive(Debug, Default)]
struct PeopleNames(HashMap<String, String>);

impl PeopleNames {
    async fn of(
        &mut self,
        service: &PgService,
        project_id: Uuid,
        user_id: &str,
    ) -> Result<String, DbError> {
        if let Some(name) = self.0.get(user_id) {
            return Ok(name.clone());
        }
        let name = user_text(service, user_id, Some(&project_id.to_string())).await?;
        self.0.insert(user_id.to_string(), name.clone());
        Ok(name)
    }
}

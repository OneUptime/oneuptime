//! Which owner rules will run for an incident, alert or episode that does not exist yet, and
//! whom they will add (`POST /<event>/owner-rule-preview`; Node's `OwnerRulePreviewRoute`,
//! `OwnerRulePreviewBuilder` and `Types/Rules/OwnerRulePreview`).
//!
//! The create forms say it on their review step: each owner rule that matches what has been
//! filled in - by its name - and the people and teams it will add. The draft - the event as its
//! create form holds it - is made into the record the create would write, in the caller's
//! project and with the caller as its creator, and handed to the owner rule engine's plan
//! (`rules::plan_owner_rules_for_subject`), the very plan the create carries out
//! (`rules::apply_owner_rules`). Nothing is written.
//!
//! What the caller learns is bounded:
//!
//! - only someone who may read the event's owner rules may ask: the answer is those rules, by
//!   name;
//! - every record the draft names must be the project's - another project's id is refused, not
//!   looked up - and each resource one that the caller may create the event with;
//! - the answer is ids: the Dashboard names the people and teams by reading them with the
//!   caller's own permissions, as every owners list does.
//!
//! The rules' Creator's Teams are never added by this server's engine (it reads them as a
//! condition on who created the record), so no rule here names a creator's team: the answer
//! says what the engine does, and #14771 tracks the engine's difference from Node's.

use crate::incidents_api::is_uuid_text;
use crate::rules::{
    draft_rule_subject, plan_owner_rules_for_subject, DraftRuleRecord, RuleRecordKind,
};
use crate::state::{holds_any_permission, DomainError};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The most ids one list of a draft may name: more than any form offers
/// (`OwnerRulePreview.maxIdsPerList`).
pub const MAX_IDS_PER_LIST: usize = 100;

/// Node's refusal of a caller who may not read the event's owner rules.
pub const PREVIEW_REFUSAL: &str = "You do not have permission to see which owner rules would run. You need a permission that can read the owner rules.";

/// The answer to a severity that is not the project's, or is none.
const INCIDENT_SEVERITY_NOT_FOUND: &str = "This incident severity was not found in this project.";
const ALERT_SEVERITY_NOT_FOUND: &str = "This alert severity was not found in this project.";

/// The events whose create forms ask (`OwnerRulePreviewEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerRulePreviewEvent {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
}

impl OwnerRulePreviewEvent {
    /// Every event, in Node's order.
    pub const ALL: [Self; 4] = [
        Self::Incident,
        Self::Alert,
        Self::IncidentEpisode,
        Self::AlertEpisode,
    ];

    /// The event API's own path, under `/api`: `"/incident"`.
    pub const fn api_path(self) -> &'static str {
        match self {
            Self::Incident => "/incident",
            Self::Alert => "/alert",
            Self::IncidentEpisode => "/incident-episode",
            Self::AlertEpisode => "/alert-episode",
        }
    }

    /// The table of the event itself.
    const fn record_table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::AlertEpisode => "AlertEpisode",
        }
    }

    /// The rules it shows: who may read them may ask.
    const fn rule_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentOwnerRule",
            Self::Alert => "AlertOwnerRule",
            Self::IncidentEpisode => "IncidentEpisodeOwnerRule",
            Self::AlertEpisode => "AlertEpisodeOwnerRule",
        }
    }

    /// Whether the event has monitors and other resources rules match on.
    const fn has_resources(self) -> bool {
        matches!(self, Self::Incident | Self::Alert)
    }

    /// Whether it has one monitor at most (an alert).
    const fn has_one_monitor(self) -> bool {
        matches!(self, Self::Alert)
    }

    /// The severities of the event, and the answer to one not found.
    const fn severity(self) -> (&'static str, &'static str) {
        match self {
            Self::Incident | Self::IncidentEpisode => {
                ("IncidentSeverity", INCIDENT_SEVERITY_NOT_FOUND)
            }
            Self::Alert | Self::AlertEpisode => ("AlertSeverity", ALERT_SEVERITY_NOT_FOUND),
        }
    }

    const fn rule_kind(self) -> RuleRecordKind {
        match self {
            Self::Incident => RuleRecordKind::Incident,
            Self::Alert => RuleRecordKind::Alert,
            Self::IncidentEpisode => RuleRecordKind::IncidentEpisode,
            Self::AlertEpisode => RuleRecordKind::AlertEpisode,
        }
    }
}

/// The event as the create form holds it (`OwnerRulePreviewDraft`): what an owner rule matches
/// on and inherits from. Every id is the project's, in lower case; a list the event does not
/// have (an episode's monitors) is left empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRulePreviewDraft {
    pub title: String,
    pub description: String,
    pub severity_id: Option<String>,
    pub label_ids: Vec<String>,
    pub monitor_ids: Vec<String>,
    pub host_ids: Vec<String>,
    pub kubernetes_cluster_ids: Vec<String>,
    pub docker_host_ids: Vec<String>,
    pub podman_host_ids: Vec<String>,
    pub service_ids: Vec<String>,
}

/// One list of the draft: its key, how an answer names its records, their table, the event's own
/// list of them, and whether only an event with resources reads it.
#[derive(Debug)]
struct DraftList {
    key: &'static str,
    name: &'static str,
    table: &'static str,
    column: &'static str,
    is_resource: bool,
}

/// The draft's id lists, in the order every event reads them
/// (`OWNER_RULE_PREVIEW_DRAFT_LISTS`).
const DRAFT_LISTS: [DraftList; 7] = [
    DraftList {
        key: "labelIds",
        name: "labels",
        table: "Label",
        column: "labels",
        is_resource: false,
    },
    DraftList {
        key: "monitorIds",
        name: "monitors",
        table: "Monitor",
        column: "monitors",
        is_resource: true,
    },
    DraftList {
        key: "hostIds",
        name: "hosts",
        table: "Host",
        column: "hosts",
        is_resource: true,
    },
    DraftList {
        key: "kubernetesClusterIds",
        name: "Kubernetes clusters",
        table: "KubernetesCluster",
        column: "kubernetesClusters",
        is_resource: true,
    },
    DraftList {
        key: "dockerHostIds",
        name: "Docker hosts",
        table: "DockerHost",
        column: "dockerHosts",
        is_resource: true,
    },
    DraftList {
        key: "podmanHostIds",
        name: "Podman hosts",
        table: "PodmanHost",
        column: "podmanHosts",
        is_resource: true,
    },
    DraftList {
        key: "serviceIds",
        name: "services",
        table: "Service",
        column: "services",
        is_resource: true,
    },
];

impl OwnerRulePreviewDraft {
    fn list(&self, key: &str) -> &[String] {
        match key {
            "labelIds" => &self.label_ids,
            "monitorIds" => &self.monitor_ids,
            "hostIds" => &self.host_ids,
            "kubernetesClusterIds" => &self.kubernetes_cluster_ids,
            "dockerHostIds" => &self.docker_host_ids,
            "podmanHostIds" => &self.podman_host_ids,
            "serviceIds" => &self.service_ids,
            _ => &[],
        }
    }

    fn list_mut(&mut self, key: &str) -> Option<&mut Vec<String>> {
        match key {
            "labelIds" => Some(&mut self.label_ids),
            "monitorIds" => Some(&mut self.monitor_ids),
            "hostIds" => Some(&mut self.host_ids),
            "kubernetesClusterIds" => Some(&mut self.kubernetes_cluster_ids),
            "dockerHostIds" => Some(&mut self.docker_host_ids),
            "podmanHostIds" => Some(&mut self.podman_host_ids),
            "serviceIds" => Some(&mut self.service_ids),
            _ => None,
        }
    }
}

/// Refuses a caller who may not read the event's owner rules (`assertCallerMayPreview`): the
/// answer names them. Read the way every permission check reads it: an allow row for one of
/// the rules' read permissions, and no block with no labels on any of them. A master admin
/// may ask.
pub fn assert_caller_may_preview(
    props: &InteractionProps,
    project_id: &str,
    event: OwnerRulePreviewEvent,
) -> Result<(), DomainError> {
    if props.is_master_admin {
        return Ok(());
    }
    let rules = find_table(event.rule_table()).ok_or_else(|| {
        DomainError::Internal(format!("{} table metadata missing", event.rule_table()))
    })?;
    if holds_any_permission(props, project_id, rules.read_permissions()) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(PREVIEW_REFUSAL.to_string()))
}

/// JavaScript's `trim()`.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// Text where text is asked for: none is "".
fn parse_text(value: Option<&Value>, name: &str) -> Result<String, DomainError> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(_) => Err(DomainError::BadData(format!("{name} must be text."))),
    }
}

/// An id as text, checked, in lower case.
fn parse_id(value: &Value, name: &str) -> Result<String, DomainError> {
    let id = value.as_str().map(js_trim).unwrap_or_default();
    if id.is_empty() || !is_uuid_text(id) {
        return Err(DomainError::BadData(format!("{name} must be a valid ID.")));
    }
    Ok(id.to_lowercase())
}

/// A list of ids, each once, in the order sent.
fn parse_ids(value: Option<&Value>, name: &str) -> Result<Vec<String>, DomainError> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(DomainError::BadData(format!(
                "{name} must be a list of IDs."
            )))
        }
    };
    if items.len() > MAX_IDS_PER_LIST {
        return Err(DomainError::BadData(format!(
            "{name} can list at most {MAX_IDS_PER_LIST} IDs."
        )));
    }
    let mut ids: Vec<String> = Vec::new();
    for item in items {
        let id = parse_id(item, name)?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// The request body as a draft, or refused (`parseDraft`): text where text is asked for, ids
/// that are ids, and no more of them than any form sends. A list the event does not have - an
/// episode's monitors - is not read.
pub fn parse_draft(
    body: &Map<String, Value>,
    event: OwnerRulePreviewEvent,
) -> Result<OwnerRulePreviewDraft, DomainError> {
    let mut draft = OwnerRulePreviewDraft {
        title: parse_text(body.get("title"), "title")?,
        description: parse_text(body.get("description"), "description")?,
        ..OwnerRulePreviewDraft::default()
    };
    match body.get("severityId") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) if text.is_empty() => {}
        Some(value) => draft.severity_id = Some(parse_id(value, "severityId")?),
    }
    for list in &DRAFT_LISTS {
        if list.is_resource && !event.has_resources() {
            continue;
        }
        let ids = parse_ids(body.get(list.key), list.key)?;
        if let Some(into) = draft.list_mut(list.key) {
            *into = ids;
        }
    }
    if event.has_one_monitor() && draft.monitor_ids.len() > 1 {
        return Err(DomainError::BadData(
            "An alert has one monitor at most.".to_string(),
        ));
    }
    Ok(draft)
}

/// Every record the draft names is the project's, read as OneUptime, and each resource one that
/// the caller may create the event with: an id of another project's record, of none, or of one
/// they may not name is refused in the same words, before any rule is read.
async fn assert_draft_may_be_created(
    (service, pool): (&PgService, &PgPool),
    event: OwnerRulePreviewEvent,
    project_id: Uuid,
    props: &InteractionProps,
    draft: &OwnerRulePreviewDraft,
) -> Result<(), DomainError> {
    for list in &DRAFT_LISTS {
        let ids = draft.list(list.key);
        if ids.is_empty() {
            continue;
        }
        let not_found = format!(
            "One or more of these {} were not found in this project.",
            list.name
        );
        assert_in_project(pool, list.table, ids, project_id, &not_found).await?;
        if list.is_resource {
            let named = match ids {
                [monitor] if event.has_one_monitor() && list.table == "Monitor" => {
                    ("monitorId", json!(monitor))
                }
                _ => (list.column, json!(ids)),
            };
            assert_may_be_named(service, event.record_table(), named, props, &not_found).await?;
        }
    }
    if let Some(severity_id) = &draft.severity_id {
        let (table, not_found) = event.severity();
        assert_in_project(
            pool,
            table,
            std::slice::from_ref(severity_id),
            project_id,
            not_found,
        )
        .await?;
    }
    Ok(())
}

/// The caller may create a record of `table_name` that names these records in its own list or
/// field of them ([`PgService::check_named_records_of`]), or `not_found` is the answer.
pub(crate) async fn assert_may_be_named(
    service: &PgService,
    table_name: &str,
    (column, ids): (&str, Value),
    props: &InteractionProps,
    not_found: &str,
) -> Result<(), DomainError> {
    let table = find_table(table_name)
        .ok_or_else(|| DomainError::Internal(format!("{table_name} table metadata missing")))?;
    let named = Map::from_iter([(column.to_string(), ids)]);
    match service.check_named_records_of(table, &named, props).await {
        Err(DbError::BadData(_)) => Err(DomainError::BadData(not_found.to_string())),
        checked => Ok(checked?),
    }
}

/// Every one of `ids` is a live record of `table` in `project_id`, or `not_found` is the
/// answer.
async fn assert_in_project(
    pool: &PgPool,
    table: &'static str,
    ids: &[String],
    project_id: Uuid,
    not_found: &str,
) -> Result<(), DomainError> {
    let wanted = uuids(ids);
    let found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table}"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(&wanted)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|error| crate::pg::pg_failed(table, error))?;
    if wanted.len() == ids.len() && wanted.iter().all(|id| found.contains(id)) {
        return Ok(());
    }
    Err(DomainError::BadData(not_found.to_string()))
}

/// The ids, read as ids (each was checked as the draft was read).
fn uuids(ids: &[String]) -> Vec<Uuid> {
    ids.iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect()
}

/// Each rule that would add someone to the event the draft describes, and who, with the caller
/// as its creator (`OwnerRulePreviewBuilder.build`): `{ rules: [...] }`, in the order the rules
/// run. Every record the draft names must be the project's, and each resource one that the
/// caller may create the event with.
pub async fn build_owner_rule_preview(
    service: &PgService,
    pool: &PgPool,
    event: OwnerRulePreviewEvent,
    project_id: Uuid,
    props: &InteractionProps,
    draft: &OwnerRulePreviewDraft,
) -> Result<Value, DomainError> {
    assert_draft_may_be_created((service, pool), event, project_id, props, draft).await?;

    // The person asking is the creator of an incident or an alert; an API key creates none.
    let created_by_user_id = match event {
        OwnerRulePreviewEvent::Incident | OwnerRulePreviewEvent::Alert => props
            .user_id
            .as_deref()
            .and_then(|user_id| Uuid::parse_str(user_id.trim()).ok()),
        OwnerRulePreviewEvent::IncidentEpisode | OwnerRulePreviewEvent::AlertEpisode => None,
    };
    let subject = draft_rule_subject(
        pool,
        DraftRuleRecord {
            project_id,
            title: draft.title.clone(),
            description: draft.description.clone(),
            severity_id: draft
                .severity_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok()),
            created_by_user_id,
            label_ids: uuids(&draft.label_ids),
            monitor_ids: uuids(&draft.monitor_ids),
            host_ids: uuids(&draft.host_ids),
            k8s_cluster_ids: uuids(&draft.kubernetes_cluster_ids),
            docker_host_ids: uuids(&draft.docker_host_ids),
            podman_host_ids: uuids(&draft.podman_host_ids),
            service_ids: uuids(&draft.service_ids),
        },
    )
    .await?;

    let plan = plan_owner_rules_for_subject(pool, event.rule_kind(), &subject).await?;
    let rules: Vec<Value> = plan
        .entries
        .iter()
        .filter(|entry| !entry.user_ids.is_empty() || !entry.team_ids.is_empty())
        .map(|entry| {
            json!({
                "ruleId": entry.rule_id.to_string(),
                "ruleName": entry.rule_name,
                "userIds": entry.user_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
                "teamIds": entry.team_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
                "creatorTeamIds": entry.creator_team_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
                "notifiesOwners": entry.notify,
            })
        })
        .collect();
    Ok(json!({ "rules": rules }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "10272000-0000-4000-8000-0000000000a1";
    const OTHER: &str = "10272000-0000-4000-8000-0000000000a2";

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn refused(result: Result<OwnerRulePreviewDraft, DomainError>) -> String {
        match result {
            Err(DomainError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_draft_is_read_as_the_form_sends_it() -> Result<(), DomainError> {
        let draft = parse_draft(
            &body(json!({
                "title": "Checkout down",
                "description": null,
                "severityId": format!(" {} ", ID.to_uppercase()),
                "labelIds": [ID, ID.to_uppercase(), OTHER],
                "monitorIds": [OTHER],
                "serviceIds": null,
            })),
            OwnerRulePreviewEvent::Incident,
        )?;
        assert_eq!(draft.title, "Checkout down");
        assert_eq!(draft.description, "");
        assert_eq!(draft.severity_id.as_deref(), Some(ID));
        assert_eq!(draft.label_ids, vec![ID.to_string(), OTHER.to_string()]);
        assert_eq!(draft.monitor_ids, vec![OTHER.to_string()]);
        assert!(draft.service_ids.is_empty());

        // An episode has no monitors: the list is not read, whatever it holds.
        let episode = parse_draft(
            &body(json!({ "severityId": "", "monitorIds": "not read" })),
            OwnerRulePreviewEvent::IncidentEpisode,
        )?;
        assert_eq!(episode, OwnerRulePreviewDraft::default());
        Ok(())
    }

    #[test]
    fn a_draft_is_refused_in_nodes_words() {
        let incident = OwnerRulePreviewEvent::Incident;
        assert_eq!(
            refused(parse_draft(&body(json!({ "title": 5 })), incident)),
            "title must be text."
        );
        assert_eq!(
            refused(parse_draft(&body(json!({ "description": [] })), incident)),
            "description must be text."
        );
        assert_eq!(
            refused(parse_draft(&body(json!({ "severityId": "  " })), incident)),
            "severityId must be a valid ID."
        );
        assert_eq!(
            refused(parse_draft(&body(json!({ "hostIds": ID })), incident)),
            "hostIds must be a list of IDs."
        );
        assert_eq!(
            refused(parse_draft(&body(json!({ "labelIds": [ID, 7] })), incident)),
            "labelIds must be a valid ID."
        );
        let many: Vec<String> = (0..=MAX_IDS_PER_LIST).map(|_| ID.to_string()).collect();
        assert_eq!(
            refused(parse_draft(&body(json!({ "serviceIds": many })), incident)),
            "serviceIds can list at most 100 IDs."
        );
        assert_eq!(
            refused(parse_draft(
                &body(json!({ "monitorIds": [ID, OTHER] })),
                OwnerRulePreviewEvent::Alert
            )),
            "An alert has one monitor at most."
        );
    }
}

//! Exact OneUptime records a security case names, linked onto an incident it declares or an alert
//! a playbook pages with (`SecurityConnections.readIncidentLinks`,
//! `SecurityConnectedRecords.resolve`, `SecurityConnectionMatch.ts`).
//!
//! Only **exact** connections among the kinds an incident or alert lists in Affected Resources
//! (`Host`, `DockerHost`, `PodmanHost`, `KubernetesCluster`, `OpenStackCloud`, `NetworkDevice`,
//! `CloudResource`, `Service`) are returned: a possible match (short host name, untyped `Other`
//! entity, private IP address, or address held by multiple records) is never linked.
//!
//! All resolution delegates to the canonical [`crate::security_case_connections`] engine.

use crate::security_case_connections::connections::read_incident_links;
use crate::security_case_connections::SecurityConnectionKind;
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use chrono::Utc;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessaging, WorkspaceRecord};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

pub use crate::security_case_connections::match_rules::is_host_name_like;
pub use ou_security::log_parsers::client_address_trust::canonical_address;
pub use ou_security::log_parsers::helpers::{
    get_resource_id_match_key as resource_id_match_key, is_cloud_resource_id_like,
};

/// A case's timeline event type for a declared incident (`SecurityCaseFeedEventType.IncidentDeclared`).
pub const EVENT_INCIDENT_DECLARED: &str = "IncidentDeclared";

/// Fallback label when a security case has no number or title yet (`"Security case"`).
const SECURITY_CASE_FALLBACK: &str = "Security case";

/// A kind of OneUptime record an incident or alert can be linked to
/// (`CONNECTION_KIND_AFFECTED_RESOURCES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkedResourceKind {
    Host,
    DockerHost,
    PodmanHost,
    KubernetesCluster,
    OpenStackCloud,
    NetworkDevice,
    CloudResource,
    Service,
}

impl LinkedResourceKind {
    const fn to_connection_kind(self) -> SecurityConnectionKind {
        match self {
            Self::Host => SecurityConnectionKind::Host,
            Self::DockerHost => SecurityConnectionKind::DockerHost,
            Self::PodmanHost => SecurityConnectionKind::PodmanHost,
            Self::KubernetesCluster => SecurityConnectionKind::KubernetesCluster,
            Self::OpenStackCloud => SecurityConnectionKind::OpenStackCloud,
            Self::NetworkDevice => SecurityConnectionKind::NetworkDevice,
            Self::CloudResource => SecurityConnectionKind::CloudResource,
            Self::Service => SecurityConnectionKind::Service,
        }
    }

    const fn from_connection_kind(kind: SecurityConnectionKind) -> Option<Self> {
        match kind {
            SecurityConnectionKind::Host => Some(Self::Host),
            SecurityConnectionKind::DockerHost => Some(Self::DockerHost),
            SecurityConnectionKind::PodmanHost => Some(Self::PodmanHost),
            SecurityConnectionKind::KubernetesCluster => Some(Self::KubernetesCluster),
            SecurityConnectionKind::OpenStackCloud => Some(Self::OpenStackCloud),
            SecurityConnectionKind::NetworkDevice => Some(Self::NetworkDevice),
            SecurityConnectionKind::CloudResource => Some(Self::CloudResource),
            SecurityConnectionKind::Service => Some(Self::Service),
            SecurityConnectionKind::ServerlessFunction
            | SecurityConnectionKind::Monitor
            | SecurityConnectionKind::User
            | SecurityConnectionKind::InventoryItem => None,
        }
    }

    /// The relation column on `Incident` and `Alert` (`RECORD_RELATION_COLUMNS`).
    pub const fn relation_column(self) -> &'static str {
        match self.to_connection_kind().affected_resource_relation() {
            Some(column) => column,
            None => "services",
        }
    }

    /// How one record is called in a sentence (`SECURITY_CONNECTION_KIND_NOUNS`).
    pub const fn noun(self) -> &'static str {
        self.to_connection_kind().noun()
    }
}

/// One exact record a case names, ready to be linked onto an `Incident` or `Alert`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedCaseResource {
    /// What kind of record it is.
    pub kind: LinkedResourceKind,
    /// Its OneUptime ID.
    pub id: Uuid,
    /// Its display name.
    pub name: String,
}

/// Attaches `linked` onto an `Incident` or `Alert` record map about to be created
/// (`linkRecordToConnectedRecords`).
pub fn apply_linked_resources(record: &mut Map<String, Value>, linked: &[LinkedCaseResource]) {
    let mut by_relation: BTreeMap<&'static str, Vec<Uuid>> = BTreeMap::new();
    for item in linked {
        let ids = by_relation.entry(item.kind.relation_column()).or_default();
        if !ids.contains(&item.id) {
            ids.push(item.id);
        }
    }
    for (relation, ids) in by_relation {
        if !ids.is_empty() {
            let refs: Vec<Value> = ids.into_iter().map(|id| json!({ "_id": id })).collect();
            record.insert(relation.to_string(), Value::Array(refs));
        }
    }
}

/// The first feed item of an incident declared from a security case
/// (`incidentDeclaredFromCaseMarkdown`).
pub fn incident_declared_from_case_markdown(
    case_number: &str,
    case_url: &str,
    linked: &[LinkedCaseResource],
) -> MarkdownText {
    let declared = FeedMarkdown::template(
        &["🛡️ Declared from security case [", "](", ")."],
        &[MarkdownArg::Text(case_number), MarkdownArg::Text(case_url)],
    );
    if linked.is_empty() {
        return declared;
    }
    let items: Vec<MarkdownText> = linked
        .iter()
        .map(|record| {
            FeedMarkdown::template(
                &["", " **", "**"],
                &[
                    MarkdownArg::Text(record.kind.noun()),
                    MarkdownArg::Text(&record.name),
                ],
            )
        })
        .collect();
    let item_args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&item_args, ", ");
    FeedMarkdown::template(
        &["", " Resources affected, as the case names them: ", "."],
        &[
            MarkdownArg::Markdown(&declared),
            MarkdownArg::Markdown(&joined),
        ],
    )
}

/// Reads the exact OneUptime records `case_id` is connected to, among the kinds an incident or
/// alert lists (`SecurityConnections.readIncidentLinks`). Runs as OneUptime (root).
///
/// # Errors
///
/// When the security case row itself cannot be read from Postgres. Enrichment queries that fail
/// log an error and leave out only the kind that failed, matching Node's `Collector.read`.
pub async fn read_case_incident_links(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<Vec<LinkedCaseResource>, String> {
    let records = read_incident_links(pool, clickhouse, project_id, case_id, Utc::now())
        .await
        .map_err(|error| format!("Could not read security case for incident links: {error}"))?;
    Ok(records
        .into_iter()
        .filter_map(|record| {
            let kind = LinkedResourceKind::from_connection_kind(record.kind)?;
            let id = Uuid::parse_str(&record.id).ok()?;
            Some(LinkedCaseResource {
                kind,
                id,
                name: record.name,
            })
        })
        .collect())
}

/// Errors returned by [`declare_incident_for_case`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclareIncidentError {
    /// Validation or business rule refusal (HTTP 400).
    BadData(String),
    /// Caller lacks permission to create the incident or link its records (HTTP 403/422).
    NotAuthorized(String),
    /// Database or unexpected internal error (HTTP 500).
    Internal(String),
    /// A failure in words meant for the person, with the exception that says it.
    Failed(ExceptionCode, String),
}

impl std::fmt::Display for DeclareIncidentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadData(msg)
            | Self::NotAuthorized(msg)
            | Self::Internal(msg)
            | Self::Failed(_, msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DeclareIncidentError {}

/// Inputs for declaring a OneUptime `Incident` from a `SecurityCase`
/// (`SecurityPlaybookActions.declareIncidentForCase`).
pub struct DeclareIncidentForCase<'a> {
    /// PostgreSQL pool.
    pub pool: &'a PgPool,
    /// Hooked `PgService` (runs `Incident` `on_before_create` / `on_create_success` hooks).
    pub service: &'a PgService,
    /// Optional ClickHouse client for resolving case-connected telemetry resources.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Workspace messaging dispatcher for incident feed notifications.
    pub workspace_messaging: Arc<dyn WorkspaceMessaging>,
    /// Dashboard base URL for bidirectional links between case and incident.
    pub dashboard_url: DashboardUrl,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Security case ID.
    pub case_id: Uuid,
    /// Case number with prefix (falls back to `"Security case"` when empty).
    pub case_number: &'a str,
    /// Case title (falls back to `"Security case"` when empty).
    pub case_title: &'a str,
    /// Case description (empty when absent).
    pub case_description: &'a str,
    /// Validated `IncidentSeverity._id` in `project_id`.
    pub incident_severity_id: Uuid,
    /// Optional `OnCallDutyPolicy._id` values (validated to belong to `project_id`).
    pub on_call_duty_policy_ids: &'a [Uuid],
    /// Caller props when declared interactively from the API (`check_caller_may_create`);
    /// `None` when declared automatically by a playbook or AI.
    pub declared_by: Option<&'a InteractionProps>,
    /// User declaring the incident (`createdByUserId` + feed attribution); `None` when automatic.
    pub actor_user_id: Option<Uuid>,
    /// Optional actor suffix for the case timeline line (e.g., ` (playbook **Triage**)`).
    pub timeline_by: Option<MarkdownText>,
}

impl std::fmt::Debug for DeclareIncidentForCase<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeclareIncidentForCase")
            .field("project_id", &self.project_id)
            .field("case_id", &self.case_id)
            .field("incident_severity_id", &self.incident_severity_id)
            .field("on_call_duty_policy_ids", &self.on_call_duty_policy_ids)
            .field("has_declared_by", &self.declared_by.is_some())
            .field("actor_user_id", &self.actor_user_id)
            .finish_non_exhaustive()
    }
}

/// Result of [`declare_incident_for_case`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredIncident {
    /// Newly created `Incident._id`.
    pub incident_id: Uuid,
    /// Formatted incident number (e.g., `INC-7` or `#7`).
    pub incident_number: String,
}

fn map_declare_db_error(err: DbError) -> DeclareIncidentError {
    match err {
        DbError::BadData(msg)
        | DbError::NameTaken { message: msg, .. }
        | DbError::ValueTaken { message: msg, .. }
        | DbError::ReauthenticationRequired { message: msg, .. } => {
            DeclareIncidentError::BadData(msg)
        }
        DbError::NotAuthorized(msg) => DeclareIncidentError::NotAuthorized(msg),
        DbError::Database(why) => DeclareIncidentError::Internal(why),
        said => DeclareIncidentError::Failed(said.exception_code(), said.to_string()),
    }
}

/// Validates that every policy UUID exists in `project_id` and is not deleted, returning
/// deduplicated policy UUIDs in input order.
async fn validate_project_on_call_policies(
    pool: &PgPool,
    project_id: Uuid,
    policy_ids: &[Uuid],
) -> Result<Vec<Uuid>, DeclareIncidentError> {
    if policy_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut unique = Vec::with_capacity(policy_ids.len());
    let mut seen = HashSet::with_capacity(policy_ids.len());
    for &id in policy_ids {
        if seen.insert(id) {
            unique.push(id);
        }
    }
    let found: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "OnCallDutyPolicy"
           WHERE "_id" = ANY($1)
             AND "projectId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(&unique)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DeclareIncidentError::Internal(e.to_string()))?;

    if found.len() != unique.len() {
        return Err(DeclareIncidentError::BadData(
            "One or more on-call duty policies do not exist in this project.".to_string(),
        ));
    }
    Ok(unique)
}

/// Declares a OneUptime `Incident` for a `SecurityCase` through `PgService::create` so every
/// `Incident` model hook fires (`on_before_create`, `on_create_success`, on-call policies,
/// feeds, workflows, and exact case-linked resources), links `SecurityCase.incidentId` atomically,
/// and records both the case timeline and incident feed entries
/// (`SecurityPlaybookActions.declareIncidentForCase`).
pub async fn declare_incident_for_case(
    req: &DeclareIncidentForCase<'_>,
) -> Result<DeclaredIncident, DeclareIncidentError> {
    let policies =
        validate_project_on_call_policies(req.pool, req.project_id, req.on_call_duty_policy_ids)
            .await?;

    let case_number = if req.case_number.trim().is_empty() {
        SECURITY_CASE_FALLBACK
    } else {
        req.case_number.trim()
    };
    let case_title = if req.case_title.trim().is_empty() {
        SECURITY_CASE_FALLBACK
    } else {
        req.case_title.trim()
    };
    let case_url = req.dashboard_url.add_route(&format!(
        "/{}/security-events/cases/{}",
        req.project_id, req.case_id
    ));

    let declared = FeedMarkdown::template(
        &["Declared from security case [", "](", ")."],
        &[MarkdownArg::Text(case_number), MarkdownArg::Text(&case_url)],
    );
    let description = if req.case_description.trim().is_empty() {
        declared
    } else {
        let own = FeedMarkdown::as_markdown(req.case_description);
        FeedMarkdown::template(
            &["", "\n\n", ""],
            &[
                MarkdownArg::Markdown(&declared),
                MarkdownArg::Markdown(&own),
            ],
        )
    };

    let linked = match read_case_incident_links(
        req.pool,
        req.clickhouse,
        req.project_id,
        req.case_id,
    )
    .await
    {
        Ok(linked) => linked,
        Err(error) => {
            tracing::error!(
                case_id = %req.case_id,
                "Security case incident declaration: what case {case_number} names could not be read; the incident is declared without them: {error}"
            );
            Vec::new()
        }
    };

    let incidents_table = find_table("Incident").ok_or_else(|| {
        DeclareIncidentError::Internal("The Incident table is not known.".to_string())
    })?;

    let build_incident = || -> Map<String, Value> {
        let mut record = Map::from_iter([
            ("projectId".to_string(), json!(req.project_id)),
            (
                "title".to_string(),
                json!(format!("{case_number}: {case_title}")
                    .chars()
                    .take(500)
                    .collect::<String>()),
            ),
            (
                "incidentSeverityId".to_string(),
                json!(req.incident_severity_id),
            ),
            ("description".to_string(), json!(description.as_str())),
        ]);
        apply_linked_resources(&mut record, &linked);
        if !policies.is_empty() {
            let refs: Vec<Value> = policies.iter().map(|id| json!({ "_id": id })).collect();
            record.insert("onCallDutyPolicies".to_string(), Value::Array(refs));
        }
        record
    };

    // Interactive declaration checks caller's create permissions, labels, owners, and readability
    // of every linked record and on-call policy BEFORE creating the incident as root.
    if let Some(caller_props) = req.declared_by {
        req.service
            .check_caller_may_create(incidents_table, build_incident(), caller_props)
            .await
            .map_err(map_declare_db_error)?;
    }

    let mut create_record = build_incident();
    if let Some(uid) = req.actor_user_id {
        create_record.insert("createdByUserId".to_string(), json!(uid));
    } else {
        create_record.insert("isCreatedAutomatically".to_string(), json!(true));
    }

    let created = req
        .service
        .create(
            incidents_table,
            create_record,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .map_err(map_declare_db_error)?;

    let incident_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id).ok())
        .ok_or_else(|| {
            DeclareIncidentError::Internal("The incident was declared without an id.".to_string())
        })?;

    let numbered: Option<(Option<String>, Option<i64>)> = sqlx::query_as(
        r#"SELECT "incidentNumberWithPrefix", "incidentNumber"::bigint FROM "Incident"
           WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_optional(req.pool)
    .await
    .map_err(|error| {
        DeclareIncidentError::Internal(format!("The incident's number could not be read: {error}"))
    })?;
    let incident_number = match numbered {
        Some((Some(prefixed), _)) if !prefixed.is_empty() => prefixed,
        Some((_, Some(number))) => format!("#{number}"),
        _ => "the incident".to_string(),
    };

    // Targeted single-column atomic CAS on SecurityCase (never overwrites evidence or AI actions!).
    let linked_rows = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "incidentId" = $1,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $2
             AND "projectId" = $3
             AND "incidentId" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(req.case_id)
    .bind(req.project_id)
    .execute(req.pool)
    .await
    .map_err(|error| {
        DeclareIncidentError::Internal(format!("The case could not keep its incident: {error}"))
    })?;

    if linked_rows.rows_affected() == 0 {
        // Another request won the race: soft-delete our orphaned incident best-effort.
        let mut root_ignore = InteractionProps::root();
        root_ignore.ignore_hooks = true;
        if let Err(err) = req
            .service
            .delete_one_by_id(incidents_table, incident_id, false, &root_ignore)
            .await
        {
            tracing::warn!(
                %incident_id,
                case_id = %req.case_id,
                error = %err,
                "Failed to clean up duplicate incident after SecurityCase.incidentId CAS race"
            );
        }
        return Err(DeclareIncidentError::BadData(
            "An incident is already declared for this case.".to_string(),
        ));
    }

    let incident_url = req
        .dashboard_url
        .add_route(&format!("/{}/incidents/{incident_id}", req.project_id));
    let by = req.timeline_by.clone().unwrap_or_default();
    let case_line = FeedMarkdown::template(
        &["🚨 Declared incident [", "](", ")", "."],
        &[
            MarkdownArg::Text(&incident_number),
            MarkdownArg::Text(&incident_url),
            MarkdownArg::Markdown(&by),
        ],
    );
    let actor_str = req.actor_user_id.map(|u| u.to_string());
    create_security_case_feed_item(
        req.service,
        &SecurityCaseFeedItem {
            project_id: &req.project_id.to_string(),
            security_case_id: &req.case_id.to_string(),
            feed_info_in_markdown: case_line.as_str(),
            event_type: EVENT_INCIDENT_DECLARED,
            more_information_in_markdown: None,
            display_color: None,
            user_id: actor_str.as_deref(),
            posted_at: None,
        },
    )
    .await;

    let from_case = incident_declared_from_case_markdown(case_number, &case_url, &linked);
    let feeds = RecordFeeds::new(
        req.dashboard_url.clone(),
        Arc::clone(&req.workspace_messaging),
    );
    let ws_record = WorkspaceRecord::new(
        req.project_id.to_string(),
        WorkspaceEventType::Incident,
        incident_id.to_string(),
    );
    let mut entry = RecordEntry::new(
        IncidentFeedEventType::INCIDENT_UPDATED.as_str(),
        from_case.as_str(),
    );
    if let Some(uid) = actor_str.as_deref() {
        entry = entry.by_user(uid);
    }
    if !feeds.write(req.service, &ws_record, entry).await {
        tracing::warn!(
            %incident_id,
            case_id = %req.case_id,
            "IncidentFeed entry was not written after declaring incident from security case"
        );
    }

    Ok(DeclaredIncident {
        incident_id,
        incident_number,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_case_connections::match_rules::read_cloud_endpoint_hosts;

    #[test]
    fn canonical_address_and_endpoints_match_node_rules() {
        assert_eq!(
            canonical_address("::ffff:203.0.113.9"),
            Some("203.0.113.9".to_string())
        );
        assert_eq!(
            canonical_address("2001:0DB8::7"),
            Some("2001:db8:0:0:0:0:0:7".to_string())
        );
        let (names, addresses) = read_cloud_endpoint_hosts(Some(&json!([
            "https://Shop.Acme.Example:443/admin",
            "203.0.113.10",
            "127.0.0.1"
        ])));
        assert_eq!(names, vec!["shop.acme.example"]);
        assert_eq!(addresses, vec!["203.0.113.10"]);
    }

    #[test]
    fn incident_declared_from_case_markdown_lists_linked_resources() {
        let empty = incident_declared_from_case_markdown("SEC-1", "https://app.test/case/1", &[]);
        assert_eq!(
            empty.as_str(),
            "🛡️ Declared from security case [SEC-1](https://app.test/case/1)."
        );

        let linked = vec![
            LinkedCaseResource {
                kind: LinkedResourceKind::Host,
                id: Uuid::new_v4(),
                name: "web-1".to_string(),
            },
            LinkedCaseResource {
                kind: LinkedResourceKind::KubernetesCluster,
                id: Uuid::new_v4(),
                name: "prod-k8s".to_string(),
            },
            LinkedCaseResource {
                kind: LinkedResourceKind::Service,
                id: Uuid::new_v4(),
                name: "checkout".to_string(),
            },
        ];
        let with_links =
            incident_declared_from_case_markdown("SEC-1", "https://app.test/case/1", &linked);
        assert_eq!(
            with_links.as_str(),
            "🛡️ Declared from security case [SEC-1](https://app.test/case/1). Resources affected, as the case names them: Host **web-1**, Kubernetes cluster **prod-k8s**, Service **checkout**."
        );
    }

    #[test]
    fn apply_linked_resources_deduplicates_per_relation_column() {
        let host_id = Uuid::new_v4();
        let svc_id = Uuid::new_v4();
        let mut record = Map::new();
        apply_linked_resources(
            &mut record,
            &[
                LinkedCaseResource {
                    kind: LinkedResourceKind::Host,
                    id: host_id,
                    name: "web-1".to_string(),
                },
                LinkedCaseResource {
                    kind: LinkedResourceKind::Host,
                    id: host_id,
                    name: "web-1".to_string(),
                },
                LinkedCaseResource {
                    kind: LinkedResourceKind::Service,
                    id: svc_id,
                    name: "checkout".to_string(),
                },
            ],
        );
        assert_eq!(record.get("hosts"), Some(&json!([{ "_id": host_id }])));
        assert_eq!(record.get("services"), Some(&json!([{ "_id": svc_id }])));
    }

    #[test]
    fn map_declare_db_error_keeps_payment_required_status() {
        let mapped = map_declare_db_error(DbError::PaymentRequired("Upgrade plan.".to_string()));
        assert!(matches!(
            mapped,
            DeclareIncidentError::Failed(
                ou_wire::ExceptionCode::PaymentRequiredException,
                ref msg
            ) if msg == "Upgrade plan."
        ));
        let cases = [
            (
                DbError::NotAuthenticated("login".into()),
                ou_wire::ExceptionCode::NotAuthenticatedException,
            ),
            (
                DbError::Forbidden("blocked".into()),
                ou_wire::ExceptionCode::ForbiddenException,
            ),
            (
                DbError::NotFound("gone".into()),
                ou_wire::ExceptionCode::NotFoundException,
            ),
            (
                DbError::TenantNotFound("tenant".into()),
                ou_wire::ExceptionCode::TenantNotFoundException,
            ),
            (
                DbError::SsoRequired("sso".into()),
                ou_wire::ExceptionCode::SsoAuthorizationException,
            ),
            (
                DbError::Conflict("conflict".into()),
                ou_wire::ExceptionCode::ConflictException,
            ),
            (
                DbError::TooManyRequestsWithRetryAfter {
                    message: "slow".into(),
                    retry_after_secs: 10,
                },
                ou_wire::ExceptionCode::TooManyRequestsException,
            ),
        ];
        for (err, expected_code) in cases {
            assert!(
                matches!(
                    map_declare_db_error(err),
                    DeclareIncidentError::Failed(code, _) if code == expected_code
                ),
                "expected {expected_code:?}"
            );
        }
    }
}

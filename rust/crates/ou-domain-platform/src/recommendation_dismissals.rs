//! What a project hid of what OneUptime suggests to it: the monitors recommended for a resource, the
//! checks suggested for a table, the databases it could connect, and Setup Health's findings.
//!
//! - `POST /recommendation-dismissal/read`: what was hidden of the suggestions about some records.
//! - `POST /recommendation-dismissal/dismiss`: hides one for everyone in the project.
//! - `POST /recommendation-dismissal/restore`: shows it again.
//!
//! The record a suggestion is about decides who may. Whoever opens it reads what was hidden there,
//! and whoever may do what the suggestion asks for - create the monitor, add the check, connect the
//! database, change the record - hides it and brings it back. The table's own lists hold nobody who
//! has a role in one product only, and could not: every product's suggestions are kept in it.
//! Whoever those lists do let in may do all three here too, and whoever a team blocks there may not.
//! A record the caller cannot open is answered as one that is not there.
//!
//! [`Suggested::of`] is the one list of what is suggested about what. Data Observability's issues
//! are kept in the same table and have routes of their own, as a dismissal of one is over once its
//! problem is ([`issue_dismissals`]).
//!
//! [`issue_dismissals`]: crate::data_observability::issue_dismissals

use crate::caller_guard::{CallerGuard, Check};
use crate::data_observability::read_scope::{
    any_of, db, is_refusal, query, readable_ids, row, table, DatabaseReach, DatabaseUse,
};
use crate::served_route::{route, Call};
use crate::state::PlatformDomainState;
use axum::routing::post;
use axum::Router;
use ou_db_pg::table_permission::{
    check_model_permissions, check_table_level_block_permissions, missing_permission_refusal,
    ModelPermissions,
};
use ou_db_pg::{CreateBy, DatabaseRequestType, DbError, DeleteBy, InteractionProps, PgService};
use ou_domain_incidents::setup_health::model::RecordKind;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The table dismissals are kept in.
const DISMISSALS: &str = "RecommendationDismissal";
/// The most records one request asks about.
const MAX_RECORDS: usize = 1_000;
/// What a suggestion about a record that is not there, or not the caller's to open, is refused with.
const NOT_FOUND: &str = "This resource was not found.";
/// What somebody whose permission is limited to other records is told.
const NOT_REACHED: &str = "Your permissions do not reach this record.";

/// Anybody who names a project: whether they open the record decides the rest.
const READS: CallerGuard = CallerGuard::thrown(&[Check::SignedIn, Check::TenantScoped]);
/// The same, with a credential that may write.
const CHANGES: CallerGuard =
    CallerGuard::thrown(&[Check::SignedIn, Check::TenantScoped, Check::CanWrite]);

/// Mounts the routes.
pub(crate) fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/recommendation-dismissal/read", post(post_read))
        .route("/recommendation-dismissal/dismiss", post(post_dismiss))
        .route("/recommendation-dismissal/restore", post(post_restore))
}

/// What a suggestion is about, and so how somebody opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subject {
    /// A record of this table, as its own page reads it.
    Record(&'static str),
    /// A database, by the tables Data Observability reads of it.
    Database,
    /// A custom domain, of the table `domains`, by the page it leads to: its column `page` names
    /// one of the table `pages`.
    Domain {
        domains: &'static str,
        page: &'static str,
        pages: &'static str,
    },
    /// Somebody who is on call, whom everybody who reads the on-call policies is told of.
    Responder,
    /// The project itself.
    Project,
}

/// What doing as a suggestion says takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takes {
    /// To create a monitor.
    Monitor,
    /// To add a check to the table.
    Check,
    /// To connect the database.
    Connection,
    /// To change on-call policies.
    Policy,
    /// To change the record, of this table.
    Change(&'static str),
}

impl Takes {
    /// The table whose permissions it asks for, and for what.
    const fn permissions(self) -> (&'static str, DatabaseRequestType) {
        use DatabaseRequestType::{Create, Update};
        match self {
            Self::Monitor => ("Monitor", Create),
            Self::Check => ("DataCheck", Create),
            Self::Connection => ("DataAsset", Create),
            Self::Policy => ("OnCallDutyPolicy", Update),
            Self::Change(name) => (name, Update),
        }
    }
}

/// The resources monitors are recommended for (`MonitorRecommendationResourceType`).
const MONITORED: [(&str, Subject); 22] = [
    ("Ceph", Subject::Record("CephCluster")),
    ("CloudApp", Subject::Record("CloudApp")),
    ("CloudResource", Subject::Record("CloudResource")),
    ("DataPipeline", Subject::Record("DataPipeline")),
    ("DataStore", Subject::Database),
    ("DatabaseServer", Subject::Record("DatabaseServer")),
    (
        "DeviceManagementConnection",
        Subject::Record("DeviceManagementConnection"),
    ),
    ("Docker", Subject::Record("DockerHost")),
    ("DockerSwarm", Subject::Record("DockerSwarmCluster")),
    ("Host", Subject::Record("Host")),
    ("IoTDevice", Subject::Record("IoTFleet")),
    ("Kubernetes", Subject::Record("KubernetesCluster")),
    ("MessageQueue", Subject::Record("MessageQueue")),
    ("OpenStack", Subject::Record("OpenStackCloud")),
    ("Podman", Subject::Record("PodmanHost")),
    ("Proxmox", Subject::Record("ProxmoxCluster")),
    ("RumApplication", Subject::Record("RumApplication")),
    ("ServerlessFunction", Subject::Record("ServerlessFunction")),
    ("Service", Subject::Record("Service")),
    ("StorageArray", Subject::Record("StorageArray")),
    ("VMware", Subject::Record("VMwareVCenter")),
    ("XcpNg", Subject::Record("XcpNgPool")),
];

/// A kind of suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Suggested {
    subject: Subject,
    takes: Takes,
}

impl Suggested {
    /// What a suggestion of this kind (`RecommendationType`), kept under this kind of record, is
    /// about and takes; none that OneUptime does not make.
    fn of(kind: &str, kept_under: &str) -> Option<Self> {
        match kind {
            "Monitor" => MONITORED
                .iter()
                .find(|(resource, _)| *resource == kept_under)
                .map(|(_, subject)| Self {
                    subject: *subject,
                    takes: Takes::Monitor,
                }),
            "DataCheck" => (kept_under == "DataAsset").then_some(Self {
                subject: Subject::Record("DataAsset"),
                takes: Takes::Check,
            }),
            "DataSource" => (kept_under == "Project").then_some(Self {
                subject: Subject::Database,
                takes: Takes::Connection,
            }),
            "SetupHealth" => RecordKind::parse(kept_under).map(Self::of_finding),
            _ => None,
        }
    }

    /// Of a finding about this kind of record, opened as Setup Health tells of it.
    fn of_finding(kind: RecordKind) -> Self {
        let table_name = match kind {
            RecordKind::ProjectSmtpConfig => "ProjectSMTPConfig",
            kind => kind.as_str(),
        };
        let domain = |page, pages| Subject::Domain {
            domains: table_name,
            page,
            pages,
        };
        let subject = match kind {
            RecordKind::User => Subject::Responder,
            RecordKind::Project => Subject::Project,
            RecordKind::StatusPageDomain => domain("statusPageId", "StatusPage"),
            RecordKind::DashboardDomain => domain("dashboardId", "Dashboard"),
            RecordKind::FormDomain => domain("formId", "Form"),
            _ => Subject::Record(table_name),
        };
        let takes = match subject {
            Subject::Responder => Takes::Policy,
            _ => Takes::Change(table_name),
        };
        Self { subject, takes }
    }

    /// The one a request names.
    fn named(body: &Value) -> Result<Self, DbError> {
        let word = |name: &str| body.get(name).and_then(Value::as_str).unwrap_or_default();
        let (kind, kept_under) = (word("recommendationType"), word("resourceType"));
        Self::of(kind, kept_under).ok_or_else(|| {
            DbError::BadData(format!(
                "OneUptime suggests nothing of this kind: recommendationType \"{kind}\", resourceType \"{kept_under}\"."
            ))
        })
    }

    /// The record a suggestion is about: the one it is kept under, but for a database to connect,
    /// which it names itself and is kept under the project.
    fn record(self, project_id: Uuid, resource: Uuid, suggestion: &str) -> Option<Uuid> {
        match self.takes {
            Takes::Connection if resource == project_id => Uuid::parse_str(suggestion).ok(),
            Takes::Connection => None,
            _ => Some(resource),
        }
    }

    /// Of the project's records `ids` name, the ones the caller opens.
    async fn opened(self, call: &Call, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let opened = match self.subject {
            Subject::Record(name) => found(call, name, ids, &call.props).await,
            Subject::Database => opened_databases(call, ids).await,
            Subject::Domain {
                domains,
                page,
                pages,
            } => {
                let leads_to = pages_of(call, domains, page, ids).await?;
                let shown: Vec<Uuid> = leads_to.values().copied().collect();
                found(call, pages, &shown, &call.props).await.map(|shown| {
                    let of_shown = leads_to.iter().filter(|(_, page)| shown.contains(page));
                    of_shown.map(|(domain, _)| *domain).collect()
                })
            }
            Subject::Responder => {
                may_read(&call.props, "OnCallDutyPolicy").map(|()| ids.iter().copied().collect())
            }
            Subject::Project => {
                let itself = ids.iter().copied().filter(|id| *id == call.project_id);
                may_read(&call.props, "Project").map(|()| itself.collect())
            }
        };
        match opened {
            Err(refusal) if is_refusal(&refusal) => Ok(HashSet::new()),
            opened => opened,
        }
    }

    /// Refuses a caller who may not make this change of a suggestion about `record`.
    async fn assert_may(
        self,
        call: &Call,
        change: Change,
        record: Option<Uuid>,
    ) -> Result<(), DbError> {
        let not_found = || DbError::NotFound(NOT_FOUND.to_string());
        let record = record.ok_or_else(not_found)?;
        if !self.opened(call, &[record]).await?.contains(&record) {
            return Err(not_found());
        }
        refuse_who_is_blocked(&call.props, change.operation())?;
        if is_let_in(&call.props, change.operation())? {
            return Ok(());
        }
        let (name, operation) = self.takes.permissions();
        let asked = ModelPermissions::for_table(table(name)?);
        check_table_level_block_permissions(&asked, &call.props, operation)?;
        check_model_permissions(&asked, &call.props, operation).map_err(
            |refusal| match refusal {
                DbError::NotAuthorized(_) => DbError::NotAuthorized(missing_permission_refusal(
                    change.verb(),
                    "suggestions",
                    asked.permissions(operation),
                    None,
                )),
                other => other,
            },
        )?;
        if self.is_reached(call, record).await? {
            Ok(())
        } else {
            Err(DbError::NotAuthorized(NOT_REACHED.to_string()))
        }
    }

    /// Whether what the suggestion takes, which the caller holds, reaches this record: a role may
    /// be limited to some labels, or to what its holder owns.
    async fn is_reached(self, call: &Call, record: Uuid) -> Result<bool, DbError> {
        let (service, props) = (&call.service, &call.props);
        match self.takes {
            // Neither is a part of the record.
            Takes::Monitor | Takes::Policy => Ok(true),
            Takes::Check => {
                let (name, operation) = self.takes.permissions();
                let adds_checks = ModelPermissions::for_table(table(name)?).names(operation);
                let tables = table("DataAsset")?;
                let of_these = [record];
                let reached = service.ids_reached_by(tables, &of_these, props, &adds_checks);
                Ok(!reached.await?.is_empty())
            }
            Takes::Connection => databases(call).reaches(record, DatabaseUse::Connect).await,
            Takes::Change(name) => {
                let id = query([("_id", json!(true))]);
                let updatable = service.find_one_updatable_by_id(table(name)?, record, &id, props);
                Ok(updatable.await?.is_some())
            }
        }
    }
}

/// Hiding a suggestion, or bringing it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Dismiss,
    Restore,
}

impl Change {
    /// What it does to the dismissal.
    const fn operation(self) -> DatabaseRequestType {
        match self {
            Self::Dismiss => DatabaseRequestType::Create,
            Self::Restore => DatabaseRequestType::Delete,
        }
    }

    const fn verb(self) -> &'static str {
        match self {
            Self::Dismiss => "dismiss",
            Self::Restore => "restore",
        }
    }
}

/// Whether the dismissals' own list lets the caller do this, whatever the suggestion takes.
fn is_let_in(props: &InteractionProps, operation: DatabaseRequestType) -> Result<bool, DbError> {
    let dismissals = ModelPermissions::for_table(table(DISMISSALS)?);
    Ok(check_model_permissions(&dismissals, props, operation).is_ok())
}

/// Refuses a caller whom a team blocks from the dismissals - from reading them, or from this -
/// as the table refuses them, whatever else they hold.
fn refuse_who_is_blocked(
    props: &InteractionProps,
    operation: DatabaseRequestType,
) -> Result<(), DbError> {
    if props.is_master_admin {
        return Ok(());
    }
    let dismissals = ModelPermissions::for_table(table(DISMISSALS)?);
    check_table_level_block_permissions(&dismissals, props, DatabaseRequestType::Read)?;
    check_table_level_block_permissions(&dismissals, props, operation)
}

/// Refuses a caller who reads no record of this table.
fn may_read(props: &InteractionProps, name: &str) -> Result<(), DbError> {
    let records = ModelPermissions::for_table(table(name)?);
    check_model_permissions(&records, props, DatabaseRequestType::Read)
}

/// The project's records of a table that `props` read, of those `ids` name.
async fn found(
    call: &Call,
    name: &str,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashSet<Uuid>, DbError> {
    readable_ids(&call.service, name, call.project_id, ids, props).await
}

/// The databases the caller reaches.
fn databases(call: &Call) -> DatabaseReach<'_> {
    DatabaseReach::of(&call.service, call.project_id, &call.props, &call.principal)
}

/// Of these databases, the ones Data Observability shows the caller.
async fn opened_databases(call: &Call, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
    let mut known = found(call, "DataStore", ids, &InteractionProps::root()).await?;
    if let Some(readable) = databases(call).readable(ids).await? {
        known.retain(|id| readable.contains(id));
    }
    Ok(known)
}

/// The page each of these custom domains leads to.
async fn pages_of(
    call: &Call,
    domains: &str,
    page: &str,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Uuid>, DbError> {
    let found = call
        .service
        .find_by(
            table(domains)?,
            query([
                ("projectId", json!(call.project_id.to_string())),
                ("_id", any_of(ids.iter().copied())),
            ]),
            Some(&query([("_id", json!(true)), (page, json!(true))])),
            None,
            0,
            u32::try_from(ids.len()).unwrap_or(u32::MAX),
            &InteractionProps::root(),
            false,
        )
        .await?;
    let leads_to = |domain| Some((row::id(domain, "_id")?, row::id(domain, page)?));
    Ok(found.rows.iter().filter_map(leads_to).collect())
}

/// A dismissal about a record: its id, the suggestion, the record it is kept under and why.
type OfARecord = (Uuid, String, Uuid, Option<String>);
/// What a dismissal hides: the kind of suggestion, the kind of record it is kept under, the
/// suggestion and the record.
type Named = (String, Option<String>, String, Option<Uuid>);

/// The records a request asks about (`resourceIds`).
fn records_named(body: &Value) -> Result<Vec<Uuid>, DbError> {
    let refuse = |why: &str| DbError::BadData(why.to_string());
    let named = body.get("resourceIds").and_then(Value::as_array);
    let named = named.ok_or_else(|| refuse("Name the records: resourceIds."))?;
    if named.len() > MAX_RECORDS {
        return Err(refuse("Name at most 1000 records at a time."));
    }
    let id = |id: &Value| id.as_str().and_then(|id| Uuid::parse_str(id).ok());
    let ids: Option<Vec<Uuid>> = named.iter().map(id).collect();
    ids.ok_or_else(|| refuse("Name the records: resourceIds."))
}

/// Writes a dismissal down as this person's; `false` when somebody wrote the same one before.
pub(crate) async fn write_down(
    service: &PgService,
    as_whom: &InteractionProps,
    dismissal: Map<String, Value>,
) -> Result<bool, DbError> {
    let create = CreateBy::new(dismissal, as_whom.on_behalf_of());
    match service.create_with(table(DISMISSALS)?, create).await {
        Ok(_) => Ok(true),
        Err(DbError::ValueTaken { .. }) => Ok(false),
        Err(error) => Err(error),
    }
}

route!(
    /// `POST /recommendation-dismissal/read`: what was hidden of the suggestions of one kind
    /// (`recommendationType`, `resourceType`) about the records the caller opens of `resourceIds`.
    post_read,
    READS,
    |call| {
        let suggested = Suggested::named(&call.body)?;
        let records = records_named(&call.body)?;
        refuse_who_is_blocked(&call.props, DatabaseRequestType::Read)?;
        let kept: Vec<OfARecord> = sqlx::query_as(
            r#"SELECT "_id", "recommendationId", "resourceId", "dismissalReason"
               FROM "RecommendationDismissal"
               WHERE "projectId" = $1 AND "recommendationType" = $2 AND "resourceType" = $3
                 AND "resourceId" = ANY($4) AND "deletedAt" IS NULL
               ORDER BY "createdAt", "_id""#,
        )
        .bind(call.project_id)
        .bind(call.body["recommendationType"].as_str())
        .bind(call.body["resourceType"].as_str())
        .bind(&records)
        .fetch_all(&call.pool)
        .await
        .map_err(db)?;
        let about = |(_, suggestion, resource, _): &OfARecord| {
            suggested.record(call.project_id, *resource, suggestion)
        };
        let mut asked: Vec<Uuid> = kept.iter().filter_map(about).collect();
        asked.sort_unstable();
        asked.dedup();
        let opened = suggested.opened(&call, &asked).await?;
        let dismissals: Vec<Value> = kept
            .iter()
            .filter(|kept| about(kept).is_some_and(|record| opened.contains(&record)))
            .map(|(id, suggestion, resource, reason)| {
                json!({
                    "_id": id,
                    "recommendationId": suggestion,
                    "resourceId": resource,
                    "dismissalReason": reason,
                })
            })
            .collect();
        Ok(json!({ "dismissals": dismissals }))
    }
);

route!(
    /// `POST /recommendation-dismissal/dismiss`: hides the suggestion `recommendationId` about
    /// `resourceId`, with a `dismissalReason` when one is given. One hidden before stays as it is.
    post_dismiss,
    CHANGES,
    |call| {
        let suggested = Suggested::named(&call.body)?;
        let text = |name: &str| {
            let text = call.body.get(name).and_then(Value::as_str).map(str::trim);
            text.filter(|text| !text.is_empty())
        };
        let suggestion = text("recommendationId").ok_or_else(|| {
            DbError::BadData("Name the suggestion: recommendationId.".to_string())
        })?;
        let resource = call.body_id("resourceId", "Name the record: resourceId.")?;
        let record = suggested.record(call.project_id, resource, suggestion);
        suggested.assert_may(&call, Change::Dismiss, record).await?;
        let mut dismissal = query([
            ("projectId", json!(call.project_id.to_string())),
            (
                "recommendationType",
                call.body["recommendationType"].clone(),
            ),
            ("recommendationId", json!(suggestion)),
            ("resourceType", call.body["resourceType"].clone()),
            ("resourceId", json!(resource.to_string())),
        ]);
        if let Some(reason) = text("dismissalReason") {
            dismissal.insert("dismissalReason".to_string(), json!(reason));
        }
        write_down(&call.service, &call.props, dismissal).await?;
        Ok(json!({}))
    }
);

route!(
    /// `POST /recommendation-dismissal/restore`: shows a suggestion again by its `dismissalId`, and
    /// says whether there was one to restore (`isRestored`): somebody may have done it before, and
    /// one about a record the caller cannot open is not theirs to know of.
    post_restore,
    CHANGES,
    |call| {
        let id = call.body_id("dismissalId", "Name the dismissal: dismissalId.")?;
        let kept: Option<Named> = sqlx::query_as(
            r#"SELECT "recommendationType", "resourceType", "recommendationId", "resourceId"
               FROM "RecommendationDismissal"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(call.project_id)
        .fetch_optional(&call.pool)
        .await
        .map_err(db)?;
        let nothing = json!({ "isRestored": false });
        let Some((kind, kept_under, suggestion, resource)) = kept else {
            return Ok(nothing);
        };
        let Some(suggested) = Suggested::of(&kind, kept_under.as_deref().unwrap_or_default())
        else {
            return Ok(nothing);
        };
        let record =
            resource.and_then(|resource| suggested.record(call.project_id, resource, &suggestion));
        match suggested.assert_may(&call, Change::Restore, record).await {
            Err(DbError::NotFound(_)) => return Ok(nothing),
            may => may?,
        }
        let restored = DeleteBy::new(
            query([
                ("_id", json!(id.to_string())),
                ("projectId", json!(call.project_id.to_string())),
            ]),
            call.props.on_behalf_of(),
        );
        let restored = call.service.delete_by(table(DISMISSALS)?, restored).await?;
        Ok(json!({ "isRestored": restored > 0 }))
    }
);

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::find_column;

    /// Every kind of suggestion there is, by the kind of record it is kept under.
    fn every_kind() -> Vec<(&'static str, &'static str)> {
        let mut kinds = vec![("DataCheck", "DataAsset"), ("DataSource", "Project")];
        kinds.extend(MONITORED.map(|(resource, _)| ("Monitor", resource)));
        kinds.extend(
            RecordKind::ALL
                .iter()
                .map(|kind| ("SetupHealth", kind.as_str())),
        );
        kinds
    }

    /// The tables of the records a suggestion is about, and the one whose permissions it asks for.
    fn tables_of(Suggested { subject, takes }: Suggested) -> Vec<&'static str> {
        let mut names = vec![takes.permissions().0];
        match subject {
            Subject::Record(name) => names.push(name),
            Subject::Domain { domains, pages, .. } => names.extend([domains, pages]),
            Subject::Database => names.push("DataStore"),
            Subject::Responder | Subject::Project => {}
        }
        names
    }

    #[test]
    fn every_kind_of_suggestion_is_about_records_the_project_keeps() {
        let has = |name, column| table(name).is_ok_and(|of| find_column(of, column).is_some());
        for (kind, kept_under) in every_kind() {
            let named = json!({ "recommendationType": kind, "resourceType": kept_under });
            let suggested = Suggested::named(&named).ok();
            let names = suggested.map(tables_of).unwrap_or_default();
            assert!(!names.is_empty(), "{kind} {kept_under}");
            for name in names {
                assert!(has(name, "_id"), "{kind} {kept_under}: no table {name}");
                // An incident, an alert and their episodes can be. A suggestion about one would need
                // a test of its own in tests/data_routes/suggestion_dismissals.rs: whoever may not
                // see the record gets nothing here either, as its table's own read leaves it out.
                assert!(
                    !has(name, "isPrivate"),
                    "{kind} {kept_under}: {name} can be private"
                );
            }
            if let Some(Suggested {
                subject: Subject::Domain { domains, page, .. },
                ..
            }) = suggested
            {
                assert!(has(domains, page), "{domains}.{page}");
            }
        }
    }

    #[test]
    fn a_kind_nobody_suggests_is_refused() {
        for (kind, kept_under) in [
            ("Monitor", "KubernetesCluster"),
            ("Monitor", "Project"),
            ("DataCheck", "DataStore"),
            ("DataSource", "DataStore"),
            ("SetupHealth", "Incident"),
            // Dismissed by routes of its own.
            ("DataIssue", "DataAsset"),
            ("monitor", "Host"),
            ("", ""),
        ] {
            let named = json!({ "recommendationType": kind, "resourceType": kept_under });
            assert_eq!(Suggested::named(&named).err().map(|error| error.to_string()), Some(format!(
                "OneUptime suggests nothing of this kind: recommendationType \"{kind}\", resourceType \"{kept_under}\"."
            )));
        }
    }

    #[test]
    fn a_request_names_the_records_it_asks_about() {
        let record = Uuid::from_u128(7);
        let named = |ids: Value| records_named(&json!({ "resourceIds": ids }));
        assert_eq!(named(json!([record])).ok(), Some(vec![record]));
        assert_eq!(named(json!([])).ok(), Some(Vec::new()));
        let refusal = |ids: Value| named(ids).err().map(|error| error.to_string());
        for ids in [json!(null), json!(record), json!([record, "web-1"])] {
            assert_eq!(
                refusal(ids.clone()).as_deref(),
                Some("Name the records: resourceIds."),
                "{ids}"
            );
        }
        let too_many: Vec<Uuid> = (0..=1_000).map(Uuid::from_u128).collect();
        assert_eq!(
            refusal(json!(too_many)).as_deref(),
            Some("Name at most 1000 records at a time.")
        );
    }
}

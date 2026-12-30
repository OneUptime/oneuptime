//! Compliance on the project's page and on a resource's own pages (Node's `ResourceDataSecurity`
//! at `9d77202ce4e`, #9547, #9555, #9629).
//!
//! A Kubernetes cluster, a Docker or Podman host, a database, a cloud resource and a service each
//! show what Data Security says of the stores they hold ([`compliance::store_resources`]): their
//! Data Security page lists those stores, and their Compliance page scores every framework over
//! them, with what they turned off. The resource is read with the caller's own props, so one they
//! may not read is not found and nothing of its stores is said; the stores, their issues and the
//! project's settings are then read as the project's Compliance page reads them. Every read stays
//! in the caller's project and is bounded.

use super::compliance::{
    compliance_owner, database_platform, is_same_resource, read_scope_setting,
    resource_framework_scope, resource_kind, scope_exclusions, score_framework, DatabasePlacement,
    IssueInput, ResourceRef, ScopeSetting, ScopeStore, StoreInput, StorePlacement, FRAMEWORKS,
};
use super::kinds::is_declared_kind;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_database_agent::js::{js_trim, locale_compare};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most databases one cluster's or container host's stores are read for.
const MAX_PLATFORM_DATABASES: i64 = 1000;
/// The most of a project's stores compliance reads.
const MAX_STORES: i64 = 10_000;
/// The most open issues compliance reads.
const MAX_ISSUES: i64 = 20_000;
/// The most settings compliance reads.
const MAX_SETTINGS: i64 = 10_000;
/// `MAX_COMPLIANCE_TURNED_OFF`: the most of a framework's turned-off settings an answer lists.
pub const MAX_COMPLIANCE_TURNED_OFF: usize = 200;
/// `MAX_RESOURCE_SCOPE_STORES`: the most stores one resource's scope lists.
pub const MAX_RESOURCE_SCOPE_STORES: usize = 500;

/// What the resource routes answer for a resource the caller may not read, or that is not there.
pub const RESOURCE_NOT_FOUND: &str = "This resource could not be found.";

/// A monitored database's row: its id, and the cluster, Docker host and Podman host it runs on.
type ServerPlacementRow = (Uuid, Option<Uuid>, Option<Uuid>, Option<Uuid>);

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// A store as scoping and scoring read it (`ScopedStore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScopedStore {
    pub(crate) owner: Option<ResourceRef>,
    pub(crate) input: StoreInput,
}

/// A store's row, as the resource pages read it.
#[derive(Debug, Clone)]
pub(crate) struct StoreRow {
    pub(crate) id: Uuid,
    pub(crate) cloud_resource_id: Option<Uuid>,
    pub(crate) service_id: Option<Uuid>,
    pub(crate) database_server_id: Option<Uuid>,
    pub(crate) data_type_ids: Vec<String>,
    pub(crate) subject_countries: Vec<String>,
    pub(crate) is_evaluated: bool,
    pub(crate) is_last_use_known: bool,
}

type StoreTuple = (
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Value>,
    Option<Value>,
    bool,
    String,
    bool,
);

/// The texts of a JSON array; none of anything else.
fn texts(value: Option<Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

impl From<StoreTuple> for StoreRow {
    fn from(row: StoreTuple) -> Self {
        Self {
            id: row.0,
            cloud_resource_id: row.1,
            service_id: row.2,
            database_server_id: row.3,
            data_type_ids: texts(row.4),
            subject_countries: texts(row.5),
            is_evaluated: row.6,
            is_last_use_known: row.8,
        }
    }
}

const STORE_COLUMNS: &str = r#""_id", "cloudResourceId", "serviceId", "databaseServerId",
    "dataTypeIds", "subjectCountries",
    ("configurationReadAt" IS NOT NULL OR "contentScannedAt" IS NOT NULL) AS "isEvaluated",
    "kind", ("lastActivityAt" IS NOT NULL) AS "isLastUseKnown""#;

/// A setting that turns something off, with why and by whom, before its resource is named
/// (`TurnedOffSetting`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TurnedOffSetting {
    id: String,
    resource: ResourceRef,
    framework: String,
    requirement: Option<String>,
    note: String,
    turned_off_at: Option<String>,
    turned_off_by: Option<String>,
}

/// `getResourceKey`: one resource as a key.
fn resource_key(resource: &ResourceRef) -> String {
    format!("{}:{}", resource.kind, resource.id)
}

/// The table a resource kind is, and the column its pages name it by when it has no name.
fn resource_table(kind: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match kind {
        resource_kind::KUBERNETES_CLUSTER => ("KubernetesCluster", Some("clusterIdentifier")),
        resource_kind::DOCKER_HOST => ("DockerHost", Some("hostIdentifier")),
        resource_kind::PODMAN_HOST => ("PodmanHost", Some("hostIdentifier")),
        resource_kind::DATABASE_SERVER => ("DatabaseServer", Some("serverAddress")),
        resource_kind::CLOUD_RESOURCE => ("CloudResource", Some("providerResourceId")),
        resource_kind::SERVICE => ("Service", None),
        _ => return None,
    })
}

/// A text a row holds, when it is one and not empty.
fn text_of<'a>(row: &'a Map<String, Value>, column: Option<&str>) -> Option<&'a str> {
    row.get(column?)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// What the project's and a resource's Compliance pages read with.
#[derive(Debug, Clone, Copy)]
pub struct ResourceCompliance<'a> {
    /// The records' service, for the reader's own reads.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
}

impl ResourceCompliance<'_> {
    /// Some resources of one kind, by id, as `props` may read them, each with the name its pages
    /// give it (`readNamesOfKind`; `readResourceName` for one).
    async fn names_of_kind(
        &self,
        project_id: Uuid,
        kind: &str,
        ids: &[String],
        props: &InteractionProps,
    ) -> Result<HashMap<String, String>, DbError> {
        let mut names = HashMap::new();
        let Some((table_name, identifier)) = resource_table(kind) else {
            return Ok(names);
        };
        if ids.is_empty() {
            return Ok(names);
        }
        let table = find_table(table_name)
            .ok_or_else(|| DbError::Database(format!("{table_name} is not in the schema.")))?;
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        query.insert(
            "_id".to_string(),
            if let [id] = ids {
                json!(id)
            } else {
                json!({ "_type": "Includes", "value": ids })
            },
        );
        let mut select = Map::new();
        for column in ["_id", "name"].into_iter().chain(identifier) {
            select.insert(column.to_string(), json!(true));
        }
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                u32::try_from(ids.len()).unwrap_or(u32::MAX),
                props,
                false,
            )
            .await?;
        for row in &found.rows {
            let Some(id) = row.get("_id").and_then(Value::as_str) else {
                continue;
            };
            let name = text_of(row, Some("name"))
                .or_else(|| text_of(row, identifier))
                .unwrap_or(id);
            names.insert(id.to_string(), name.to_string());
        }
        Ok(names)
    }

    /// `readResourceName`: the resource, as the caller may read it - its name, or none when it is
    /// not this project's or not theirs to read.
    async fn resource_name(
        &self,
        project_id: Uuid,
        resource: &ResourceRef,
        props: &InteractionProps,
    ) -> Result<Option<String>, DbError> {
        Ok(self
            .names_of_kind(
                project_id,
                &resource.kind,
                std::slice::from_ref(&resource.id),
                props,
            )
            .await?
            .into_values()
            .next())
    }

    /// `findResourceStores`: the stores a resource's pages show, not archived, the riskiest
    /// first - its own, or, for a cluster or a container host, the stores of the databases
    /// running on it.
    async fn resource_stores(
        &self,
        project_id: Uuid,
        resource: &ResourceRef,
        limit: i64,
    ) -> Result<Vec<StoreRow>, DbError> {
        let Ok(id) = Uuid::parse_str(&resource.id) else {
            return Ok(Vec::new());
        };
        let ids: Vec<Uuid> = match resource.kind.as_str() {
            resource_kind::KUBERNETES_CLUSTER
            | resource_kind::DOCKER_HOST
            | resource_kind::PODMAN_HOST => {
                let column = match resource.kind.as_str() {
                    resource_kind::KUBERNETES_CLUSTER => "kubernetesClusterId",
                    resource_kind::DOCKER_HOST => "dockerHostId",
                    _ => "podmanHostId",
                };
                let servers: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "_id" FROM "DatabaseServer"
                       WHERE "projectId" = $1 AND "{column}" = $2 AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC LIMIT $3"#
                )))
                .bind(project_id)
                .bind(id)
                .bind(MAX_PLATFORM_DATABASES)
                .fetch_all(self.pool)
                .await
                .map_err(db)?;
                if servers.is_empty() {
                    return Ok(Vec::new());
                }
                servers
            }
            _ => vec![id],
        };
        let column = match resource.kind.as_str() {
            resource_kind::CLOUD_RESOURCE => "cloudResourceId",
            resource_kind::SERVICE => "serviceId",
            resource_kind::DATABASE_SERVER
            | resource_kind::KUBERNETES_CLUSTER
            | resource_kind::DOCKER_HOST
            | resource_kind::PODMAN_HOST => "databaseServerId",
            _ => return Ok(Vec::new()),
        };
        let rows: Vec<StoreTuple> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT {STORE_COLUMNS} FROM "DataStore"
               WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
                 AND "{column}" = ANY($2)
               ORDER BY "riskScore" DESC LIMIT $3"#
        )))
        .bind(project_id)
        .bind(&ids)
        .bind(limit)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(StoreRow::from).collect())
    }

    /// `toScopedStores`: each store with the resource its compliance is set on - a monitored
    /// database's platform is read once for all of them.
    pub(crate) async fn scoped_stores(
        &self,
        stores: &[StoreRow],
    ) -> Result<Vec<ScopedStore>, DbError> {
        let mut server_ids: Vec<Uuid> = Vec::new();
        let mut seen = HashSet::new();
        for id in stores.iter().filter_map(|store| store.database_server_id) {
            if seen.insert(id) {
                server_ids.push(id);
            }
        }
        let mut placements: HashMap<Uuid, DatabasePlacement> = HashMap::new();
        for chunk in server_ids.chunks(500) {
            let servers: Vec<ServerPlacementRow> = sqlx::query_as(
                r#"SELECT "_id", "kubernetesClusterId", "dockerHostId", "podmanHostId"
                   FROM "DatabaseServer" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC LIMIT 500"#,
            )
            .bind(chunk)
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
            for (id, cluster, docker, podman) in servers {
                placements.insert(
                    id,
                    DatabasePlacement {
                        kubernetes_cluster_id: cluster.map(|id| id.to_string()),
                        docker_host_id: docker.map(|id| id.to_string()),
                        podman_host_id: podman.map(|id| id.to_string()),
                    },
                );
            }
        }
        Ok(stores
            .iter()
            .map(|store| ScopedStore {
                owner: compliance_owner(&StorePlacement {
                    cloud_resource_id: store.cloud_resource_id.map(|id| id.to_string()),
                    service_id: store.service_id.map(|id| id.to_string()),
                    database_server_id: store.database_server_id.map(|id| id.to_string()),
                    database_server: store
                        .database_server_id
                        .and_then(|id| placements.get(&id).cloned()),
                }),
                input: input_of(store),
            })
            .collect())
    }

    /// `readProjectSettings`: what every resource of the project turned off or on, oldest
    /// first.
    pub(crate) async fn project_settings(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ScopeSetting>, DbError> {
        let rows: Vec<(String, Uuid, String, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT "resourceType", "resourceId", "framework", "requirement", "isEnabled"
               FROM "DataSecurityComplianceSetting"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC LIMIT $2"#,
        )
        .bind(project_id)
        .bind(MAX_SETTINGS)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .filter_map(|(kind, id, framework, requirement, is_enabled)| {
                read_scope_setting(
                    &kind,
                    &id.to_string(),
                    &framework,
                    requirement.as_deref(),
                    Some(is_enabled),
                )
            })
            .collect())
    }

    /// `readTurnedOffSettings`: what is turned off, with why and by whom (#9629) - every
    /// resource's of the project, or one resource's - the latest first. Read as OneUptime: the
    /// reader's right to see the resource is asked when it is named.
    async fn turned_off_settings(
        &self,
        project_id: Uuid,
        resource: Option<&ResourceRef>,
    ) -> Result<Vec<TurnedOffSetting>, DbError> {
        type Row = (
            Uuid,
            String,
            Uuid,
            String,
            Option<String>,
            Option<String>,
            Option<DateTime<Utc>>,
            Option<String>,
            Option<String>,
        );
        const SELECT: &str = r#"SELECT setting."_id", setting."resourceType", setting."resourceId",
                   setting."framework", setting."requirement", setting."note", setting."turnedOffAt",
                   person."name", person."email"
              FROM "DataSecurityComplianceSetting" setting
              LEFT JOIN "User" person
                ON person."_id" = setting."turnedOffByUserId" AND person."deletedAt" IS NULL
             WHERE setting."projectId" = $1 AND setting."isEnabled" = false
               AND setting."deletedAt" IS NULL"#;
        let rows: Vec<Row> = match resource {
            Some(resource) => {
                let Ok(id) = Uuid::parse_str(&resource.id) else {
                    return Ok(Vec::new());
                };
                sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    r#"{SELECT} AND setting."resourceType" = $2 AND setting."resourceId" = $3
                       ORDER BY setting."updatedAt" DESC LIMIT $4"#
                )))
                .bind(project_id)
                .bind(&resource.kind)
                .bind(id)
                .bind(MAX_SETTINGS)
                .fetch_all(self.pool)
                .await
            }
            None => {
                sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    r#"{SELECT} ORDER BY setting."updatedAt" DESC LIMIT $2"#
                )))
                .bind(project_id)
                .bind(MAX_SETTINGS)
                .fetch_all(self.pool)
                .await
            }
        }
        .map_err(db)?;
        let mut settings: Vec<TurnedOffSetting> = rows
            .into_iter()
            .filter_map(
                |(id, kind, resource_id, framework, requirement, note, at, name, email)| {
                    // Every row read is off: the query asked for no other.
                    let setting = read_scope_setting(
                        &kind,
                        &resource_id.to_string(),
                        &framework,
                        requirement.as_deref(),
                        Some(false),
                    )?;
                    let requirement = setting.requirement().to_string();
                    Some(TurnedOffSetting {
                        id: id.to_string(),
                        resource: setting.resource,
                        framework: setting.framework,
                        requirement: (!requirement.is_empty()).then_some(requirement),
                        note: js_trim(note.as_deref().unwrap_or_default()).to_string(),
                        turned_off_at: at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
                        turned_off_by: name
                            .filter(|name| !name.is_empty())
                            .or(email.filter(|email| !email.is_empty())),
                    })
                },
            )
            .collect();
        // The latest turned off first; one not known to have been goes last.
        settings.sort_by(|a, b| {
            locale_compare(
                b.turned_off_at.as_deref().unwrap_or_default(),
                a.turned_off_at.as_deref().unwrap_or_default(),
            )
        });
        Ok(settings)
    }

    /// `nameResources`: the resources settings name, as the reader may see them - each one that
    /// still exists, named when the reader may read it and by its kind alone (`""`) when not. One
    /// that no longer exists is left out: what it turned off turns nothing off now.
    async fn name_resources(
        &self,
        project_id: Uuid,
        resources: &[&ResourceRef],
        props: &InteractionProps,
    ) -> Result<HashMap<String, String>, DbError> {
        let mut kinds: Vec<(&str, Vec<String>)> = Vec::new();
        for resource in resources {
            let at = match kinds.iter().position(|(kind, _)| *kind == resource.kind) {
                Some(at) => at,
                None => {
                    kinds.push((resource.kind.as_str(), Vec::new()));
                    kinds.len() - 1
                }
            };
            if !kinds[at].1.contains(&resource.id) {
                kinds[at].1.push(resource.id.clone());
            }
        }
        let mut names = HashMap::new();
        for (kind, ids) in kinds {
            // Which exist, as OneUptime; which the reader may read, as the reader.
            let existing = self
                .names_of_kind(project_id, kind, &ids, &InteractionProps::root())
                .await?;
            let present: Vec<String> = ids
                .iter()
                .filter(|id| existing.contains_key(*id))
                .cloned()
                .collect();
            // Not the reader's to read: each is named by its kind alone.
            let readable = self
                .names_of_kind(project_id, kind, &present, props)
                .await
                .unwrap_or_default();
            for id in existing.keys() {
                names.insert(
                    resource_key(&ResourceRef::new(kind, id)),
                    readable.get(id).cloned().unwrap_or_default(),
                );
            }
        }
        Ok(names)
    }

    /// `readOpenIssues`: the open issues on some stores, or on every store of the project, as
    /// compliance scores them.
    async fn open_issues(
        &self,
        project_id: Uuid,
        store_ids: Option<&[Uuid]>,
    ) -> Result<Vec<IssueInput>, DbError> {
        const SELECT: &str = r#"SELECT "dataStoreId", "checkId" FROM "DataSecurityIssue"
             WHERE "projectId" = $1 AND "status" = 'Open' AND "deletedAt" IS NULL"#;
        let rows: Vec<(Uuid, String)> = match store_ids {
            Some([]) => return Ok(Vec::new()),
            Some(ids) => {
                sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    r#"{SELECT} AND "dataStoreId" = ANY($2) ORDER BY "createdAt" DESC LIMIT $3"#
                )))
                .bind(project_id)
                .bind(ids)
                .bind(MAX_ISSUES)
                .fetch_all(self.pool)
                .await
            }
            None => {
                sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    r#"{SELECT} ORDER BY "createdAt" DESC LIMIT $2"#
                )))
                .bind(project_id)
                .bind(MAX_ISSUES)
                .fetch_all(self.pool)
                .await
            }
        }
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|(store_id, check_id)| IssueInput {
                store_id: store_id.to_string(),
                check_id,
            })
            .collect())
    }

    /// `readComplianceOwner`: a database's compliance is set on the cluster or container host it
    /// runs on - that one, named as the caller may read it, or none when the resource owns its
    /// stores' compliance itself.
    async fn compliance_owner_of(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        resource: &ResourceRef,
        scoped: &[ScopedStore],
    ) -> Result<Option<Value>, DbError> {
        if resource.kind != resource_kind::DATABASE_SERVER {
            return Ok(None);
        }
        let mut platform = scoped
            .iter()
            .filter_map(|store| store.owner.as_ref())
            .find(|owner| {
                !is_same_resource(Some(owner), Some(resource))
                    && owner.kind != resource_kind::DATABASE_SERVER
            })
            .cloned();
        if platform.is_none() {
            // A database with no store yet still runs where it runs.
            let server: Option<(Option<Uuid>, Option<Uuid>, Option<Uuid>)> =
                match Uuid::parse_str(&resource.id) {
                    Ok(id) => sqlx::query_as(
                        r#"SELECT "kubernetesClusterId", "dockerHostId", "podmanHostId"
                           FROM "DatabaseServer"
                           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                    )
                    .bind(id)
                    .bind(project_id)
                    .fetch_optional(self.pool)
                    .await
                    .map_err(db)?,
                    Err(_) => None,
                };
            platform = database_platform(
                server
                    .map(|(cluster, docker, podman)| DatabasePlacement {
                        kubernetes_cluster_id: cluster.map(|id| id.to_string()),
                        docker_host_id: docker.map(|id| id.to_string()),
                        podman_host_id: podman.map(|id| id.to_string()),
                    })
                    .as_ref(),
            );
        }
        let Some(platform) = platform else {
            return Ok(None);
        };
        // Not the caller's to read: the page names it by its kind alone.
        let name = self
            .resource_name(project_id, &platform, props)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        Ok(Some(
            json!({ "kind": platform.kind, "id": platform.id, "name": name }),
        ))
    }

    /// `readScope`: what a resource's Data Security and Compliance pages read under - every
    /// store its pages show, the ones whose compliance it owns and, for a database on a cluster
    /// or a container host, where its compliance is set (`DataSecurityResourceScope`). None when
    /// the caller may not read the resource.
    pub async fn scope(
        &self,
        project_id: Uuid,
        resource: &ResourceRef,
        props: &InteractionProps,
    ) -> Result<Option<Value>, DbError> {
        let Some(name) = self.resource_name(project_id, resource, props).await? else {
            return Ok(None);
        };
        let stores = self
            .resource_stores(project_id, resource, MAX_RESOURCE_SCOPE_STORES as i64 + 1)
            .await?;
        let listed = &stores[..stores.len().min(MAX_RESOURCE_SCOPE_STORES)];
        let scoped = self.scoped_stores(listed).await?;
        let owned: Vec<String> = scoped
            .iter()
            .filter(|store| is_same_resource(store.owner.as_ref(), Some(resource)))
            .map(|store| store.input.id.clone())
            .collect();
        let owner = self
            .compliance_owner_of(project_id, props, resource, &scoped)
            .await?;
        Ok(Some(json!({
            "kind": resource.kind,
            "id": resource.id,
            "name": name,
            "dataStoreIds": scoped.iter().map(|store| store.input.id.clone()).collect::<Vec<_>>(),
            "ownedDataStoreIds": owned,
            "complianceOwner": owner,
            "isTruncated": stores.len() > MAX_RESOURCE_SCOPE_STORES,
        })))
    }

    /// `readCompliance`: a resource's Compliance page - every framework scored over the
    /// resource's stores, each with what its owner turned off, and what is turned off of each
    /// framework where the resource's compliance is set: on the resource itself, or, for a
    /// database running on a cluster or a container host, on that cluster or host
    /// (`DataSecurityResourceComplianceResponse`). None when the caller may not read the
    /// resource.
    pub async fn compliance(
        &self,
        project_id: Uuid,
        resource: &ResourceRef,
        props: &InteractionProps,
    ) -> Result<Option<Value>, DbError> {
        let Some(name) = self.resource_name(project_id, resource, props).await? else {
            return Ok(None);
        };
        let stores = self
            .resource_stores(project_id, resource, MAX_STORES)
            .await?;
        let scoped = self.scoped_stores(&stores).await?;
        let owner = self
            .compliance_owner_of(project_id, props, resource, &scoped)
            .await?;
        // Where what is turned off is set: here, or on the cluster or host the database runs on.
        let (settings_resource, settings_resource_name) = match &owner {
            Some(owner) => (
                ResourceRef::new(
                    owner["kind"].as_str().unwrap_or_default(),
                    owner["id"].as_str().unwrap_or_default(),
                ),
                owner["name"].as_str().unwrap_or_default().to_string(),
            ),
            None => (resource.clone(), name.clone()),
        };
        let settings = self.project_settings(project_id).await?;
        let store_ids: Vec<Uuid> = stores.iter().map(|store| store.id).collect();
        let issues = self.open_issues(project_id, Some(&store_ids)).await?;
        // Why each is off, and who turned it off when (#9629).
        let turned_off = self
            .turned_off_settings(project_id, Some(&settings_resource))
            .await?;
        let names = HashMap::from([(resource_key(&settings_resource), settings_resource_name)]);
        let frameworks: Vec<Map<String, Value>> = score_frameworks(&scoped, &issues, &settings)
            .into_iter()
            .map(|mut framework| {
                let scope = resource_framework_scope(
                    &settings_resource,
                    framework["framework"].as_str().unwrap_or_default(),
                    &settings,
                );
                framework.insert("isTurnedOff".to_string(), json!(scope.is_turned_off));
                framework.insert(
                    "turnedOffRequirements".to_string(),
                    json!(scope.turned_off_requirements),
                );
                framework
            })
            .collect();
        Ok(Some(json!({
            "kind": resource.kind,
            "id": resource.id,
            "name": name,
            "storeCount": scoped.len(),
            "complianceOwner": owner,
            "frameworks": with_turned_off(frameworks, &turned_off, &names),
        })))
    }

    /// `readProjectCompliance`: the project's Compliance page - every framework over every store
    /// of the project (not the stores OneUptime declares: no check applies to them), with what
    /// each store's resource turned off and, for the reader, each of those settings with why and
    /// by whom, its resource named as they may see it (#9629).
    pub async fn project_compliance(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Value, DbError> {
        let rows: Vec<StoreTuple> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT {STORE_COLUMNS} FROM "DataStore"
               WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT $2"#
        )))
        .bind(project_id)
        .bind(MAX_STORES)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let stores: Vec<StoreRow> = rows
            .into_iter()
            .filter(|row| !is_declared_kind(&row.7))
            .map(StoreRow::from)
            .collect();
        let issues = self.open_issues(project_id, None).await?;
        let settings = self.project_settings(project_id).await?;
        // With nothing turned off anywhere, no store's owner matters: the databases' placements
        // are read only when a setting needs them.
        let scoped = if settings.is_empty() {
            stores
                .iter()
                .map(|store| ScopedStore {
                    owner: None,
                    input: input_of(store),
                })
                .collect()
        } else {
            self.scoped_stores(&stores).await?
        };
        let frameworks = score_frameworks(&scoped, &issues, &settings);
        let turned_off = self.turned_off_settings(project_id, None).await?;
        let names = if turned_off.is_empty() {
            HashMap::new()
        } else {
            let resources: Vec<&ResourceRef> =
                turned_off.iter().map(|setting| &setting.resource).collect();
            self.name_resources(project_id, &resources, props).await?
        };
        Ok(json!({ "frameworks": with_turned_off(frameworks, &turned_off, &names) }))
    }
}

/// A store, as scoring reads it.
fn input_of(store: &StoreRow) -> StoreInput {
    StoreInput {
        id: store.id.to_string(),
        data_type_ids: store.data_type_ids.clone(),
        subject_countries: store.subject_countries.clone(),
        is_evaluated: store.is_evaluated,
        is_last_use_known: store.is_last_use_known,
    }
}

/// `scoreFrameworks`: every framework, scored over the stores given, with what their owners
/// turned off (`DataSecurityComplianceFramework`, before what is turned off of it is listed).
fn score_frameworks(
    stores: &[ScopedStore],
    issues: &[IssueInput],
    settings: &[ScopeSetting],
) -> Vec<Map<String, Value>> {
    let inputs: Vec<StoreInput> = stores.iter().map(|store| store.input.clone()).collect();
    let scope_stores: Vec<ScopeStore> = stores
        .iter()
        .map(|store| ScopeStore {
            id: store.input.id.clone(),
            owner: store.owner.clone(),
        })
        .collect();
    FRAMEWORKS
        .iter()
        .map(|info| {
            let result = score_framework(
                info.framework,
                &inputs,
                issues,
                &scope_exclusions(info.framework, &scope_stores, settings),
            );
            let mut framework = match serde_json::to_value(result) {
                Ok(Value::Object(framework)) => framework,
                _ => Map::new(),
            };
            framework.insert("fullName".to_string(), json!(info.full_name));
            framework.insert("scope".to_string(), json!(info.scope));
            framework
        })
        .collect()
}

/// `withTurnedOff`: each framework with what is turned off of it, named - the latest first, at
/// most [`MAX_COMPLIANCE_TURNED_OFF`], and none of a resource that is gone.
fn with_turned_off(
    frameworks: Vec<Map<String, Value>>,
    settings: &[TurnedOffSetting],
    names: &HashMap<String, String>,
) -> Vec<Value> {
    frameworks
        .into_iter()
        .map(|mut framework| {
            let of = framework
                .get("framework")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let mut turned_off: Vec<Value> = Vec::new();
            for setting in settings {
                if turned_off.len() >= MAX_COMPLIANCE_TURNED_OFF {
                    break;
                }
                let Some(name) = names.get(&resource_key(&setting.resource)) else {
                    continue;
                };
                if setting.framework != of {
                    continue;
                }
                turned_off.push(json!({
                    "id": setting.id,
                    "resource": {
                        "kind": setting.resource.kind,
                        "id": setting.resource.id,
                        "name": name,
                    },
                    "requirement": setting.requirement,
                    "note": setting.note,
                    "turnedOffAt": setting.turned_off_at,
                    "turnedOffBy": setting.turned_off_by,
                }));
            }
            framework.insert("turnedOff".to_string(), Value::Array(turned_off));
            Value::Object(framework)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(framework: &str, kind: &str, id: &str, at: Option<&str>) -> TurnedOffSetting {
        TurnedOffSetting {
            id: format!("{framework}-{id}"),
            resource: ResourceRef::new(kind, id),
            framework: framework.to_string(),
            requirement: None,
            note: String::new(),
            turned_off_at: at.map(str::to_string),
            turned_off_by: None,
        }
    }

    #[test]
    fn a_framework_lists_what_is_turned_off_of_it_of_resources_still_there() {
        let frameworks = vec![
            Map::from_iter([("framework".to_string(), json!("GDPR"))]),
            Map::from_iter([("framework".to_string(), json!("SOC 2"))]),
        ];
        let settings = [
            setting("GDPR", "Service", "a", Some("2026-12-02T00:00:00.000Z")),
            setting("GDPR", "Service", "gone", None),
            setting("SOC 2", "Service", "a", None),
        ];
        let names = HashMap::from([("Service:a".to_string(), "checkout".to_string())]);
        let listed = with_turned_off(frameworks, &settings, &names);
        assert_eq!(
            listed[0]["turnedOff"],
            json!([{
                "id": "GDPR-a",
                "resource": { "kind": "Service", "id": "a", "name": "checkout" },
                "requirement": null,
                "note": "",
                "turnedOffAt": "2026-12-02T00:00:00.000Z",
                "turnedOffBy": null,
            }])
        );
        assert_eq!(listed[1]["turnedOff"][0]["id"], "SOC 2-a");
        // At most MAX_COMPLIANCE_TURNED_OFF.
        let many: Vec<TurnedOffSetting> = (0..MAX_COMPLIANCE_TURNED_OFF + 5)
            .map(|_| setting("GDPR", "Service", "a", None))
            .collect();
        let listed = with_turned_off(
            vec![Map::from_iter([("framework".to_string(), json!("GDPR"))])],
            &many,
            &names,
        );
        assert_eq!(
            listed[0]["turnedOff"].as_array().map(Vec::len),
            Some(MAX_COMPLIANCE_TURNED_OFF)
        );
    }

    #[test]
    fn every_framework_is_scored_with_its_name_and_scope() {
        let scored = score_frameworks(&[], &[], &[]);
        assert_eq!(scored.len(), FRAMEWORKS.len());
        assert_eq!(scored[0]["framework"], "GDPR");
        assert_eq!(
            scored[0]["fullName"],
            "EU General Data Protection Regulation"
        );
        assert_eq!(scored[0]["scope"], "Stores that hold personal data.");
        assert_eq!(scored[0]["score"], Value::Null);
        assert_eq!(scored[0]["storesInScope"], 0);
        assert_eq!(scored[0]["requirements"][0]["status"], "Not evaluated");
        assert!(texts(Some(json!(["a", 1, "b"]))) == vec!["a", "b"]);
        assert!(texts(Some(json!("a"))).is_empty());
    }
}

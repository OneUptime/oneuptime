//! What points to a store's owners, read by plain code (Node's
//! `Server/Utils/AI/DataSecurity/Owners/DataStoreOwnerEvidenceReader.ts` and
//! `DataStoreOwnerSelects.ts` at `9d77202ce4e`).
//!
//! For one store with no owners, every place OneUptime already knows who owns it is read, and the
//! facts are handed to [`super::evidence`] to map to the project's people and teams:
//!
//! - its cloud tags (`DataStore.cloudTags`);
//! - the services seen using it in traces (`DataStoreAccess` rows of a service), and the service
//!   whose telemetry it is (`DataStore.serviceId`) - each with its owners;
//! - the code owners of the file that declares the store, in a repository connected to Code
//!   ([`read_code_owners`], cached per repository in [`CodeOwnersFileCache`]);
//! - who changed it, as the cloud's change log names them (the last 90 days of `ChangeEventV1`);
//! - the person who added it to OneUptime, when a person did.
//!
//! The project's people, teams and who of them can read data stores are read once for a run
//! ([`read_directory`]), and so is who changed each store the run reads: one read of the change
//! log for every [`MAX_STORES_PER_CHANGES_READ`] stores ([`read_changes_of_stores`]). A source
//! that cannot be read is left out and the rest still count: evidence that could not be read is
//! no evidence. Read as OneUptime, with the project scoped explicitly.

use super::evidence::{
    ChangeFact, CodeFact, Directory, Facts, Person, ReadGrant, ServiceFact, Team,
    MAX_OWNER_SERVICES,
};
use super::proposal::read_cloud_tags;
use crate::data_security::ai::dossier::jsonb_entries;
use crate::data_security::ai::input::{is_valid_uuid, StoreRecord};
use crate::data_security::grouping::{managed_as_code, Tags};
use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_code_host::code_owners::{code_owners_of_path, CodeOwnersFile};
use ou_code_host::declared_code::{
    best as get_best, is_declared_code_path, is_path_named_after, read_declared_code,
    repository_full_name, DeclaredCodeOwnerReason, DeclaredResource,
};
use ou_database_agent::js::{js_number, js_trim, utf16_prefix};
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    Statement,
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row as _};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Per-run cache of each repository's parsed CODEOWNERS file (`CodeOwnersFileCache`).
pub type CodeOwnersFileCache = HashMap<Uuid, Option<(String, CodeOwnersFile)>>;

/// How far back the change log is read for who changed a store (`OWNER_CHANGE_LOOKBACK_IN_DAYS`).
pub const OWNER_CHANGE_LOOKBACK_IN_DAYS: i64 = 90;
/// The most actors the change log read returns for a store (`MAX_CHANGE_ACTORS_READ`).
const MAX_CHANGE_ACTORS_READ: usize = 10;
/// How long the change log read may take before it stops (`CHANGE_LOG_READ_TIMEOUT_IN_SECONDS`).
const CHANGE_LOG_READ_TIMEOUT_IN_SECONDS: u32 = 30;
/// The most stores one read of the change log asks about (`MAX_STORES_PER_CHANGES_READ`).
pub const MAX_STORES_PER_CHANGES_READ: usize = 500;
/// The most rows one read of many stores' changes returns, for each store it asks about
/// (`MAX_CHANGE_ROWS_PER_STORE`).
pub const MAX_CHANGE_ROWS_PER_STORE: usize = 100;
/// The most rows of one kind read for a project (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// A store, as the owners work reads it (`DataStoreForOwnerPlan`): what the evidence needs, and
/// what OneUptime AI may be told of it.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnerStore {
    /// Its id.
    pub id: Uuid,
    /// What OneUptime AI may be told of it - never its configuration facts, which this work does
    /// not read.
    pub record: StoreRecord,
    /// Its cloud tags, as stored.
    pub cloud_tags: Option<Value>,
    /// The service whose telemetry it is.
    pub service_id: Option<Uuid>,
    /// Its Cloud Resource.
    pub cloud_resource_id: Option<Uuid>,
    /// Its id at the provider.
    pub provider_resource_id: Option<String>,
    /// Its labels, lower case.
    pub label_ids: Vec<String>,
    /// Who made its row.
    pub created_by_actor_type: Option<String>,
    /// The person who did, when a person did.
    pub created_by_user_id: Option<Uuid>,
}

impl OwnerStore {
    /// Its name.
    pub fn name(&self) -> &str {
        self.record.name.as_deref().unwrap_or_default()
    }

    /// Its kind.
    pub fn kind(&self) -> &str {
        self.record.kind.as_deref().unwrap_or_default()
    }
}

/// The columns of a store the owners work reads (`DATA_STORE_FOR_OWNER_PLAN_SELECT`).
const OWNER_STORE_COLUMNS: &str = r#"store."_id", store."name", store."kind", store."provider",
       store."region", store."environment", store."sensitivity", store."sensitivityOverride",
       store."providerResourceId", store."dataTypeIds", store."dataCategories", store."exposure",
       store."isPublicByDesign", store."cloudTags", store."serviceId", store."cloudResourceId",
       store."createdByActorType", store."createdByUserId",
       ARRAY(SELECT link."labelId" FROM "DataStoreLabel" link
             JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
             WHERE link."dataStoreId" = store."_id"
             ORDER BY link."labelId") AS "labelIds""#;

fn texts_of(value: Option<Value>) -> Vec<String> {
    value
        .and_then(|value| value.as_array().cloned())
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn owner_store_of(row: &sqlx::postgres::PgRow) -> Result<OwnerStore, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let tags: Option<Value> = row.try_get("cloudTags")?;
    let labels: Vec<Uuid> = row.try_get("labelIds")?;
    Ok(OwnerStore {
        id,
        record: StoreRecord {
            id: id.to_string(),
            name: row.try_get("name")?,
            kind: row.try_get("kind")?,
            provider: row.try_get("provider")?,
            region: row.try_get("region")?,
            environment: row.try_get("environment")?,
            sensitivity: row.try_get("sensitivity")?,
            sensitivity_override: row.try_get("sensitivityOverride")?,
            provider_resource_id: row.try_get("providerResourceId")?,
            data_type_ids: texts_of(row.try_get("dataTypeIds")?),
            data_categories: texts_of(row.try_get("dataCategories")?),
            exposure: row.try_get("exposure")?,
            is_public_by_design: row.try_get("isPublicByDesign")?,
            cloud_tags: tags
                .as_ref()
                .and_then(Value::as_object)
                .map(jsonb_entries)
                .unwrap_or_default(),
            posture: None,
            estimated_records: None,
            object_count: None,
        },
        cloud_tags: tags,
        service_id: row.try_get("serviceId")?,
        cloud_resource_id: row.try_get("cloudResourceId")?,
        provider_resource_id: row.try_get("providerResourceId")?,
        label_ids: labels
            .iter()
            .map(|id| id.to_string().to_lowercase())
            .collect(),
        created_by_actor_type: row.try_get("createdByActorType")?,
        created_by_user_id: row.try_get("createdByUserId")?,
    })
}

/// One store of the project, as the owners work reads it.
pub async fn read_owner_store(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<Option<OwnerStore>, sqlx::Error> {
    let sql = format!(
        r#"SELECT {OWNER_STORE_COLUMNS} FROM "DataStore" store
           WHERE store."_id" = $1 AND store."projectId" = $2 AND store."deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(data_store_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(owner_store_of).transpose()
}

/// The project's stores that are not archived - those of `cloud_connection_id` whatever their
/// age, or else those first seen since `since` - the newest first, at most `limit`.
pub async fn read_new_owner_stores(
    pool: &PgPool,
    project_id: Uuid,
    cloud_connection_id: Option<Uuid>,
    since: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<OwnerStore>, sqlx::Error> {
    let sql = format!(
        r#"SELECT {OWNER_STORE_COLUMNS} FROM "DataStore" store
           WHERE store."projectId" = $1 AND store."isArchived" = false
             AND store."deletedAt" IS NULL
             AND (($2::uuid IS NOT NULL AND store."cloudConnectionId" = $2)
                  OR ($2::uuid IS NULL AND store."firstSeenAt" >= $3))
           ORDER BY store."firstSeenAt" DESC
           LIMIT $4"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(cloud_connection_id)
        .bind(since)
        .bind(limit)
        .fetch_all(pool)
        .await?;
    rows.iter().map(owner_store_of).collect()
}

/// `getOwnedStoreIds`: which of these stores have an owner, a person or a team - by id, lower
/// case.
pub async fn owned_store_ids(
    pool: &PgPool,
    project_id: Uuid,
    data_store_ids: &[Uuid],
) -> Result<HashSet<String>, sqlx::Error> {
    if data_store_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let owned: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "dataStoreId" FROM "DataStoreOwnerUser"
           WHERE "projectId" = $1 AND "dataStoreId" = ANY($2) AND "deletedAt" IS NULL
           UNION
           SELECT "dataStoreId" FROM "DataStoreOwnerTeam"
           WHERE "projectId" = $1 AND "dataStoreId" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(data_store_ids)
    .fetch_all(pool)
    .await?;
    Ok(owned
        .into_iter()
        .map(|id| id.to_string().to_lowercase())
        .collect())
}

/// A member of a team, as the directory reads one: the person, the team, their name and email.
type MemberRow = (Option<Uuid>, Option<Uuid>, Option<String>, Option<String>);

/// `readDirectory`: the project's people (members who accepted their invitation), its teams, and
/// each team's permissions that read data stores - the store's own read list.
pub async fn read_directory(pool: &PgPool, project_id: Uuid) -> Result<Directory, sqlx::Error> {
    let members: Vec<MemberRow> =
        sqlx::query_as(
            r#"SELECT member."userId", member."teamId", person."name", person."email"
               FROM "TeamMember" member
               LEFT JOIN "User" person ON person."_id" = member."userId" AND person."deletedAt" IS NULL
               WHERE member."projectId" = $1 AND member."hasAcceptedInvitation" = true
                 AND member."deletedAt" IS NULL
               ORDER BY member."createdAt" DESC
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await?;
    let teams: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "Team"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let readers: Vec<String> = ou_db_pg::find_table("DataStore")
        .map(|table| {
            table
                .read_permissions()
                .iter()
                .map(|permission| (*permission).to_string())
                .collect()
        })
        .unwrap_or_default();
    let permissions: Vec<(Option<Uuid>, bool, Vec<Uuid>)> = sqlx::query_as(
        r#"SELECT permission."teamId", permission."isBlockPermission",
                  ARRAY(SELECT link."labelId" FROM "TeamPermissionLabel" link
                        JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                        WHERE link."teamPermissionId" = permission."_id"
                        ORDER BY link."labelId") AS "labelIds"
           FROM "TeamPermission" permission
           WHERE permission."projectId" = $1 AND permission."permission" = ANY($2)
             AND permission."deletedAt" IS NULL
           ORDER BY permission."createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&readers)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;

    // Each person once, in the order first read, their teams gathered.
    let mut people: Vec<Person> = Vec::new();
    let mut person_at: HashMap<String, usize> = HashMap::new();
    for (user_id, team_id, name, email) in members {
        let Some(user_id) = user_id.map(|id| id.to_string().to_lowercase()) else {
            continue;
        };
        let team_id = team_id.map(|id| id.to_string().to_lowercase());
        let at = match person_at.get(&user_id) {
            Some(at) => *at,
            None => {
                person_at.insert(user_id.clone(), people.len());
                people.push(Person {
                    id: user_id,
                    // As the account holds it: the directory names them.
                    name: name.unwrap_or_default(),
                    email: email.unwrap_or_default().to_lowercase(),
                    team_ids: Vec::new(),
                });
                people.len() - 1
            }
        };
        if let Some(team_id) = team_id {
            if !people[at].team_ids.contains(&team_id) {
                people[at].team_ids.push(team_id);
            }
        }
    }
    let mut grants_by_team: HashMap<String, Vec<ReadGrant>> = HashMap::new();
    for (team_id, is_block, label_ids) in permissions {
        let Some(team_id) = team_id else {
            continue;
        };
        grants_by_team
            .entry(team_id.to_string().to_lowercase())
            .or_default()
            .push(ReadGrant {
                label_ids: label_ids
                    .iter()
                    .map(|id| id.to_string().to_lowercase())
                    .collect(),
                is_block,
            });
    }
    Ok(Directory::new(
        people,
        teams
            .into_iter()
            .filter_map(|(id, name)| {
                let name = name.filter(|name| !name.is_empty())?;
                Some(Team {
                    id: id.to_string().to_lowercase(),
                    name,
                })
            })
            .collect(),
        grants_by_team,
    ))
}

/// `readServices`: the services seen using the store in traces, the most recently first, and the
/// service whose telemetry it is - each with its owners - and how many services use it.
pub async fn read_services(
    pool: &PgPool,
    project_id: Uuid,
    store: &OwnerStore,
) -> Result<(Vec<ServiceFact>, usize), sqlx::Error> {
    let traced: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "principal", "principalName" FROM "DataStoreAccess"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "isSeenInTraces" = true
             AND "principalType" = 'Service' AND "deletedAt" IS NULL
           ORDER BY "lastUsedAt" DESC
           LIMIT 50"#,
    )
    .bind(project_id)
    .bind(store.id)
    .fetch_all(pool)
    .await?;
    let telemetry_service_id = store
        .service_id
        .map(|id| id.to_string().to_lowercase())
        .unwrap_or_default();
    let mut service_ids: Vec<String> = Vec::new();
    if !telemetry_service_id.is_empty() {
        service_ids.push(telemetry_service_id.clone());
    }
    let mut names: HashMap<String, String> = HashMap::new();
    let mut used_by: HashSet<String> = HashSet::new();
    for (principal, principal_name) in traced {
        let principal = js_trim(&principal).to_lowercase();
        if principal.is_empty() {
            continue;
        }
        used_by.insert(principal.clone());
        // A service OneUptime holds no record of goes by its name: no owners to read.
        if !is_valid_uuid(&principal) {
            continue;
        }
        if !service_ids.contains(&principal) {
            service_ids.push(principal.clone());
        }
        if let Some(name) = principal_name.filter(|name| !name.is_empty()) {
            names.insert(principal, name);
        }
    }
    let read: Vec<String> = service_ids.into_iter().take(MAX_OWNER_SERVICES).collect();
    if read.is_empty() {
        return Ok((Vec::new(), used_by.len()));
    }
    let ids: Vec<Uuid> = read
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let services: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "Service"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let owners = |table: &str, column: &str| {
        format!(
            r#"SELECT "serviceId", "{column}" FROM "{table}"
               WHERE "projectId" = $1 AND "serviceId" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#
        )
    };
    let owner_users: Vec<(Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(owners("ServiceOwnerUser", "userId")))
            .bind(project_id)
            .bind(&ids)
            .bind(LIMIT_PER_PROJECT)
            .fetch_all(pool)
            .await?;
    let owner_teams: Vec<(Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(owners("ServiceOwnerTeam", "teamId")))
            .bind(project_id)
            .bind(&ids)
            .bind(LIMIT_PER_PROJECT)
            .fetch_all(pool)
            .await?;
    let known: HashMap<String, String> = services
        .into_iter()
        .map(|(id, name)| (id.to_string().to_lowercase(), name.unwrap_or_default()))
        .collect();
    let of = |rows: &[(Option<Uuid>, Option<Uuid>)], service_id: &str| -> Vec<String> {
        rows.iter()
            .filter(|(service, _)| {
                service.map(|id| id.to_string().to_lowercase()).as_deref() == Some(service_id)
            })
            .filter_map(|(_, owner)| owner.map(|id| id.to_string().to_lowercase()))
            .collect()
    };
    let facts = read
        .iter()
        .filter_map(|id| {
            let name = known.get(id)?;
            Some(ServiceFact {
                service_id: id.clone(),
                service_name: if name.is_empty() {
                    names.get(id).cloned().unwrap_or_default()
                } else {
                    name.clone()
                },
                is_telemetry: *id == telemetry_service_id,
                owner_user_ids: of(&owner_users, id),
                owner_team_ids: of(&owner_teams, id),
            })
        })
        .collect();
    Ok((facts, used_by.len()))
}

/// `readCodeOwners`: the code owners of the file that declares the store, in a repository
/// connected to Code. Returns empty when the store has no IaC tags, no matching repository/file,
/// or no CODEOWNERS match for that file. Never fails.
pub async fn read_code_owners(
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    store: &OwnerStore,
    tags: &[(String, String)],
    cache: &mut CodeOwnersFileCache,
) -> Vec<CodeFact> {
    let Some(code_tasks) = code_tasks else {
        return Vec::new();
    };
    let mut tags_map = Tags::new();
    let mut json_tags = Map::new();
    for (k, v) in tags {
        tags_map.insert(k.clone(), v.clone());
        json_tags.insert(k.clone(), Value::String(v.clone()));
    }
    let Some(declared) = read_declared_code(managed_as_code(&tags_map).as_deref()) else {
        return Vec::new();
    };
    let name = store.name();
    let resource = DeclaredResource {
        name,
        tags: &json_tags,
        additional_names: &[],
    };
    let candidates = match code_tasks
        .declared_code_candidates(project_id, &declared, resource)
        .await
    {
        Ok(candidates) => candidates,
        Err(error) => {
            tracing::debug!(
                %project_id,
                store_id = %store.id,
                %error,
                "DataSecurity owners: could not find repositories declaring store"
            );
            return Vec::new();
        }
    };
    let Some(best) = get_best(&candidates) else {
        return Vec::new();
    };
    let Ok(repo_id) = Uuid::parse_str(&best.repository.id) else {
        return Vec::new();
    };

    let mut file_path = best.matched_paths.first().cloned();
    // A tag names the repository: its file is the one named after the store or its stack.
    if file_path.is_none() && best.reason == DeclaredCodeOwnerReason::NamedByTag {
        if let Ok(Some(paths)) = code_tasks
            .read_repository_tree_as_root(project_id, repo_id)
            .await
        {
            let stack_name = declared.stack_name.as_deref().unwrap_or("");
            file_path = paths.into_iter().find(|path| {
                is_declared_code_path(path, declared.kind)
                    && [stack_name, name]
                        .iter()
                        .any(|r| !r.is_empty() && is_path_named_after(path, r))
            });
        }
    }
    let Some(file_path) = file_path else {
        return Vec::new();
    };

    if let std::collections::hash_map::Entry::Vacant(entry) = cache.entry(repo_id) {
        let parsed = code_tasks
            .read_code_owners_of_repository(project_id, repo_id)
            .await;
        entry.insert(parsed);
    }
    let Some(Some((code_owners_path, code_owners_file))) = cache.get(&repo_id) else {
        return Vec::new();
    };
    let owners: Vec<String> = code_owners_of_path(code_owners_file, &file_path)
        .into_iter()
        .map(ToString::to_string)
        .collect();
    if owners.is_empty() {
        return Vec::new();
    }
    vec![CodeFact {
        repository_name: repository_full_name(
            &best.repository.name,
            &best.repository.organization_name,
            &best.repository.repository_name,
        ),
        file_path,
        code_owners_path: code_owners_path.clone(),
        owners,
    }]
}

/// `readFacts`: everything that points to the store's owners, each source read apart. Who changed
/// it comes from the run's read of many stores when it made one for this store (`changes`), else
/// from a read of its own.
#[allow(clippy::too_many_arguments)]
pub async fn read_facts(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    store: &OwnerStore,
    changes: Option<Vec<ChangeFact>>,
    code_owners_cache: &mut CodeOwnersFileCache,
) -> Facts {
    let cloud_tags = read_cloud_tags(store.cloud_tags.as_ref());
    let (services, services_using_it) = match read_services(pool, project_id, store).await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(
                "DataSecurity owners: could not read the services of store {}: {error}",
                store.id
            );
            (Vec::new(), 0)
        }
    };
    let code_owners = read_code_owners(
        code_tasks,
        project_id,
        store,
        &cloud_tags,
        code_owners_cache,
    )
    .await;
    let changes = match changes {
        Some(changes) => changes,
        None => read_changes_of_stores(clickhouse, project_id, std::slice::from_ref(store))
            .await
            .remove(&store.id.to_string().to_lowercase())
            .unwrap_or_default(),
    };
    Facts {
        cloud_tags,
        services,
        services_using_it,
        code_owners,
        changes,
        added_by_user_id: store
            .created_by_user_id
            .filter(|_| store.created_by_actor_type.as_deref() == Some("User"))
            .map(|id| id.to_string().to_lowercase()),
    }
}

/// `providerIdsOf`: the ids a store's changes name it by at the provider - its id there, and that
/// id's last segment (a bucket's name in its ARN).
fn provider_ids_of(provider_resource_id: &str) -> Vec<String> {
    if provider_resource_id.is_empty() {
        return Vec::new();
    }
    let mut ids = vec![provider_resource_id.to_string()];
    let last = js_trim(
        provider_resource_id
            .rsplit(['/', ':'])
            .next()
            .unwrap_or_default(),
    );
    if !last.is_empty() && last != provider_resource_id {
        ids.push(last.to_string());
    }
    ids
}

/// `changeIdsOf`: what the change log names a store by - its Cloud Resource, and its ids at the
/// provider.
fn change_ids_of(store: &OwnerStore) -> (String, Vec<String>) {
    (
        store
            .cloud_resource_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        provider_ids_of(js_trim(
            store.provider_resource_id.as_deref().unwrap_or_default(),
        )),
    )
}

/// `buildChangesOfStoresStatement`: who changed each of `stores`, by the ids a change names as
/// well as its actor, so each store's rows can be told apart. `None` when no store has an id the
/// change log could name.
fn changes_statement(
    project_id: Uuid,
    stores: &[&OwnerStore],
    since: DateTime<Utc>,
) -> Option<Statement> {
    let mut cloud_resource_ids: Vec<String> = Vec::new();
    let mut provider_ids: Vec<String> = Vec::new();
    for store in stores {
        let (resource, providers) = change_ids_of(store);
        if !resource.is_empty() && !cloud_resource_ids.contains(&resource) {
            cloud_resource_ids.push(resource);
        }
        for id in providers {
            if !provider_ids.contains(&id) {
                provider_ids.push(id);
            }
        }
    }
    if cloud_resource_ids.is_empty() && provider_ids.is_empty() {
        return None;
    }
    let mut sql = Statement::from_sql(
        "SELECT attributes['oneuptime.resource.id'] AS cloudResourceId, \
         attributes['cloud.resource_id'] AS providerResourceId, \
         attributes['oneuptime.cloud.actor'] AS actor, \
         argMax(attributes['oneuptime.cloud.operation'], time) AS operation, \
         count() AS changes, toUnixTimestamp64Milli(max(time)) AS lastChangedAtInMs \
         FROM ChangeEventV1 WHERE projectId = ",
    );
    sql.push_param(ChParamType::String, project_id.to_string());
    sql.push_sql(" AND time >= ");
    sql.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    sql.push_sql(
        " AND attributes['oneuptime.change.source'] = 'cloud' \
         AND attributes['oneuptime.cloud.actor'] != '' AND (",
    );
    if !cloud_resource_ids.is_empty() {
        sql.push_sql("attributes['oneuptime.resource.id'] IN ");
        sql.push_param(ChParamType::ArrayString, to_array_text(&cloud_resource_ids));
    }
    if !provider_ids.is_empty() {
        if !cloud_resource_ids.is_empty() {
            sql.push_sql(" OR ");
        }
        sql.push_sql("attributes['cloud.resource_id'] IN ");
        sql.push_param(ChParamType::ArrayString, to_array_text(&provider_ids));
    }
    sql.push_sql(&format!(
        ") AND retentionDate >= now() GROUP BY cloudResourceId, providerResourceId, actor \
         ORDER BY changes DESC, lastChangedAtInMs DESC LIMIT {}",
        stores.len() * MAX_CHANGE_ROWS_PER_STORE
    ));
    Some(sql)
}

/// One actor's changes of a store, as the change log read answers (`ActorChanges`).
#[derive(Debug, Clone)]
struct ActorChanges {
    actor: String,
    operation: Value,
    changes: f64,
    last_changed_at_in_ms: f64,
}

/// `changeFactsOf`: the change facts of what the read answered for one store.
fn change_facts_of(rows: &[ActorChanges]) -> Vec<ChangeFact> {
    rows.iter()
        .filter(|row| !js_trim(&row.actor).is_empty())
        .map(|row| {
            let last = row.last_changed_at_in_ms;
            #[allow(clippy::cast_possible_truncation)]
            let last_changed_at = (last.is_finite())
                .then(|| Utc.timestamp_millis_opt(last as i64).single())
                .flatten()
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
                .unwrap_or_default();
            #[allow(clippy::cast_possible_truncation)]
            let change_count = if row.changes.is_finite() {
                row.changes.floor().max(0.0) as i64
            } else {
                0
            };
            ChangeFact {
                actor: utf16_prefix(&row.actor, 300).to_string(),
                operation: row
                    .operation
                    .as_str()
                    .map(|operation| utf16_prefix(operation, 200).to_string())
                    .unwrap_or_default(),
                change_count,
                last_changed_at,
            }
        })
        .collect()
}

/// `matchChangeRows`: each store's changes from the rows a read of many stores answered - the
/// rows of its Cloud Resource, or of its id at the provider, whole or by its last segment; a row
/// that names it both ways counted once. By actor: the changes summed, the last operation and
/// when; the most changes first, then the latest, at most [`MAX_CHANGE_ACTORS_READ`].
fn match_change_rows(stores: &[&OwnerStore], rows: &[Value]) -> HashMap<String, Vec<ChangeFact>> {
    let mut by_cloud_resource: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_provider_id: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, store) in stores.iter().enumerate() {
        let (resource, providers) = change_ids_of(store);
        if !resource.is_empty() {
            by_cloud_resource.entry(resource).or_default().push(at);
        }
        let mut seen: HashSet<String> = HashSet::new();
        for id in providers {
            if seen.insert(id.clone()) {
                by_provider_id.entry(id).or_default().push(at);
            }
        }
    }
    let mut actors_of: Vec<Vec<ActorChanges>> = vec![Vec::new(); stores.len()];
    for row in rows {
        let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
        let actor = text("actor").to_string();
        let changes = js_number(row.get("changes"));
        let changes = if changes.is_nan() { 0.0 } else { changes };
        let last_changed_at_in_ms = js_number(row.get("lastChangedAtInMs"));
        let mut named: Vec<usize> = Vec::new();
        for at in by_cloud_resource
            .get(text("cloudResourceId"))
            .into_iter()
            .flatten()
            .chain(
                by_provider_id
                    .get(text("providerResourceId"))
                    .into_iter()
                    .flatten(),
            )
        {
            if !named.contains(at) {
                named.push(*at);
            }
        }
        for at in named {
            let actors = &mut actors_of[at];
            match actors.iter_mut().find(|known| known.actor == actor) {
                None => actors.push(ActorChanges {
                    actor: actor.clone(),
                    operation: row.get("operation").cloned().unwrap_or(Value::Null),
                    changes,
                    last_changed_at_in_ms,
                }),
                Some(before) => {
                    before.changes += changes;
                    if last_changed_at_in_ms.is_finite()
                        && (!before.last_changed_at_in_ms.is_finite()
                            || last_changed_at_in_ms > before.last_changed_at_in_ms)
                    {
                        before.last_changed_at_in_ms = last_changed_at_in_ms;
                        before.operation = row.get("operation").cloned().unwrap_or(Value::Null);
                    }
                }
            }
        }
    }
    let or_zero = |value: f64| {
        if value.is_finite() && value != 0.0 {
            value
        } else {
            0.0
        }
    };
    stores
        .iter()
        .zip(actors_of)
        .map(|(store, mut actors)| {
            actors.sort_by(|a, b| {
                (b.changes - a.changes)
                    .partial_cmp(&0.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| {
                        or_zero(b.last_changed_at_in_ms)
                            .partial_cmp(&or_zero(a.last_changed_at_in_ms))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
            });
            actors.truncate(MAX_CHANGE_ACTORS_READ);
            (
                store.id.to_string().to_lowercase(),
                change_facts_of(&actors),
            )
        })
        .collect()
}

/// `readChangesOfStores`: who changed each of many stores, by store id (lower case), every store
/// given in the answer. One read of the change log for every [`MAX_STORES_PER_CHANGES_READ`]
/// stores; a read that fails leaves its stores with no changes. Never fails.
pub async fn read_changes_of_stores(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    stores: &[OwnerStore],
) -> HashMap<String, Vec<ChangeFact>> {
    let mut changes: HashMap<String, Vec<ChangeFact>> = stores
        .iter()
        .map(|store| (store.id.to_string().to_lowercase(), Vec::new()))
        .collect();
    let Some(clickhouse) = clickhouse else {
        return changes;
    };
    // A length of time, the same in every zone.
    let since = Utc::now() - Duration::days(OWNER_CHANGE_LOOKBACK_IN_DAYS);
    let stores: Vec<&OwnerStore> = stores.iter().collect();
    let settings = QuerySettings {
        max_execution_time_secs: Some(CHANGE_LOG_READ_TIMEOUT_IN_SECONDS),
        ..QuerySettings::background()
    };
    for batch in stores.chunks(MAX_STORES_PER_CHANGES_READ) {
        let Some(statement) = changes_statement(project_id, batch, since) else {
            continue;
        };
        match clickhouse
            .query_statement_json_values(&statement, &settings)
            .await
        {
            Ok(rows) => {
                if rows.len() >= batch.len() * MAX_CHANGE_ROWS_PER_STORE {
                    tracing::warn!("DataSecurity owners: who changed {} stores of project {project_id} filled the read; the actors with the fewest changes may be left out", batch.len());
                }
                changes.extend(match_change_rows(batch, &rows));
            }
            Err(error) => {
                tracing::error!("DataSecurity owners: could not read who changed {} stores of project {project_id}: {error}", batch.len());
            }
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store(id: u128, resource: Option<u128>, provider: Option<&str>) -> OwnerStore {
        OwnerStore {
            id: Uuid::from_u128(id),
            record: StoreRecord::default(),
            cloud_tags: None,
            service_id: None,
            cloud_resource_id: resource.map(Uuid::from_u128),
            provider_resource_id: provider.map(str::to_string),
            label_ids: Vec::new(),
            created_by_actor_type: None,
            created_by_user_id: None,
        }
    }

    #[test]
    fn a_store_is_named_by_its_cloud_resource_and_its_ids_at_the_provider() {
        assert_eq!(
            provider_ids_of("arn:aws:s3:::ledger"),
            vec!["arn:aws:s3:::ledger".to_string(), "ledger".to_string()]
        );
        assert_eq!(provider_ids_of("ledger"), vec!["ledger".to_string()]);
        assert!(provider_ids_of("").is_empty());
        let stores = [store(1, Some(9), None), store(2, None, None)];
        let refs: Vec<&OwnerStore> = stores.iter().collect();
        let sql = changes_statement(Uuid::nil(), &refs, Utc::now());
        assert!(sql.is_some());
        let none: Vec<&OwnerStore> = vec![&stores[1]];
        assert!(changes_statement(Uuid::nil(), &none, Utc::now()).is_none());
    }

    #[test]
    fn each_store_gets_its_own_rows_summed_by_actor_the_most_changes_first() {
        let stores = [
            store(1, Some(9), Some("arn:aws:s3:::ledger")),
            store(2, None, Some("arn:aws:s3:::other")),
        ];
        let refs: Vec<&OwnerStore> = stores.iter().collect();
        let resource = Uuid::from_u128(9).to_string();
        let rows = vec![
            json!({"cloudResourceId": resource, "providerResourceId": "ledger", "actor": "user@example.com",
                   "operation": "PutBucketPolicy", "changes": "2", "lastChangedAtInMs": "1765000000000"}),
            json!({"cloudResourceId": "", "providerResourceId": "ledger", "actor": "user@example.com",
                   "operation": "PutBucketTagging", "changes": "3", "lastChangedAtInMs": "1766000000000"}),
            json!({"cloudResourceId": "", "providerResourceId": "arn:aws:s3:::ledger", "actor": "user2@example.com",
                   "operation": "DeleteBucketPolicy", "changes": 9, "lastChangedAtInMs": 1764000000000_i64}),
            json!({"cloudResourceId": "", "providerResourceId": "other", "actor": "user3@example.com",
                   "operation": "PutBucketAcl", "changes": "1", "lastChangedAtInMs": "1763000000000"}),
        ];
        let matched = match_change_rows(&refs, &rows);
        let of = |id: u128| -> Vec<(String, String, i64)> {
            matched[&Uuid::from_u128(id).to_string()]
                .iter()
                .map(|fact| {
                    (
                        fact.actor.clone(),
                        fact.operation.clone(),
                        fact.change_count,
                    )
                })
                .collect()
        };
        assert_eq!(
            of(1),
            vec![
                (
                    "user2@example.com".to_string(),
                    "DeleteBucketPolicy".to_string(),
                    9
                ),
                (
                    "user@example.com".to_string(),
                    "PutBucketTagging".to_string(),
                    5
                ),
            ]
        );
        assert_eq!(
            of(2),
            vec![(
                "user3@example.com".to_string(),
                "PutBucketAcl".to_string(),
                1
            )]
        );
        assert_eq!(
            matched[&Uuid::from_u128(1).to_string()][1].last_changed_at,
            "2025-12-17T19:33:20.000Z"
        );
    }
}

//! WHO READS WHAT A RUN ABOUT A SUBJECT POSTS, worked out once per run (Node's
//! `ReadAudienceReader`, #9576, #9612): an incident's or an alert's investigation and its fixes,
//! a security case's triage, an AI insight's triage, the brief a coding agent is told of a
//! repository - what narrows somebody's reads in the project, what the subject names itself, and
//! the telemetry-owning resources set apart. The run then reads with the audience
//! ([`ReadAudience::find_by`]), and each of its reads is narrowed by it.
//!
//! What narrows somebody's reads is read off the project's permission rows - each team's, each
//! custom role's copy on a team, each API key's: a row scoped to Owned, or limited to some labels,
//! or blocking some labels. A row counts whoever it reaches: a team's row narrows its members
//! though another team of theirs grants the same permission over the whole project, so a project
//! is held to be narrowed on a kind as soon as one such row reads it. Three reads of the project's
//! own rows, per run: cheap enough that nothing is cached, and a role changed a moment ago counts
//! at once.
//!
//! A RUN THAT POSTS ONLY WHERE ITS SUBJECT IS READ (#9632) - a security case's triage, on the
//! case and its timeline - is read by nobody but who may read the subject there. A row that
//! reaches none of them narrows none of its readers, so only the rows that reach one count
//! ([`read_rows_reaching_readers`]). Every other run posts where its readers cannot be told from
//! the project's rows, so every row counts for it.
//!
//! Every read here is OneUptime's own, of the project's rows only.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::deleted_resource_limits::read_set_apart;
use crate::metadata::{
    find_column, find_relation, find_table, join_table_columns, OwnerTableRegistry,
};
use crate::owned_scope::{owned_through, ABOUT_THE_PROJECT};
use crate::props::{DatabaseRequestType, DbError};
use crate::query::{quote_ident, ParamBinder};
use crate::rbac::RbacEngine;
use crate::read_audience::{kind_name, NarrowedThrough, ReadAudience};
use crate::service::{bind_sqlx_params, PgService};

/// The join table a team's permission rows keep their labels in (`TEAM_PERMISSION_LABELS`).
pub const TEAM_PERMISSION_LABELS: (&str, &str) = ("TeamPermissionLabel", "teamPermissionId");
/// The join table an API key's permission rows keep their labels in
/// (`API_KEY_PERMISSION_LABELS`).
pub const API_KEY_PERMISSION_LABELS: (&str, &str) = ("ApiKeyPermissionLabel", "apiKeyPermissionId");

/// The permissions every signed-in person and every API key holds on no row of the project's
/// (`getPermissionsEverybodyHolds`): the global ones and the ones a member's set holds on no
/// team's behalf. One among the reading permissions makes everybody a reader.
pub const PERMISSIONS_EVERYBODY_HOLDS: [&str; 6] = [
    "Public",
    "User",
    "CurrentUser",
    "AuthenticatedRequest",
    "UnAuthorizedSsoUser",
    "ProjectUser",
];

/// The relations a record lists its Affected Resources by, and the kind of each (Node's
/// `LINKED_AFFECTED_RESOURCE_RELATIONS`, the list `ou_workers::affected_resources` reads too): what
/// an incident's or an alert's feed, emails and channels name to every reader of it.
pub const AFFECTED_RESOURCE_RELATIONS: [(&str, &str); 20] = [
    ("monitors", "Monitor"),
    ("monitor", "Monitor"),
    ("hosts", "Host"),
    ("networkDevices", "NetworkDevice"),
    ("kubernetesClusters", "KubernetesCluster"),
    ("dockerHosts", "DockerHost"),
    ("podmanHosts", "PodmanHost"),
    ("proxmoxClusters", "ProxmoxCluster"),
    ("openStackClouds", "OpenStackCloud"),
    ("vmwareVCenters", "VMwareVCenter"),
    ("xcpNgPools", "XcpNgPool"),
    ("cephClusters", "CephCluster"),
    ("storageArrays", "StorageArray"),
    ("dockerSwarmClusters", "DockerSwarmCluster"),
    ("iotFleets", "IoTFleet"),
    ("databaseServers", "DatabaseServer"),
    ("cloudResources", "CloudResource"),
    ("networkSites", "NetworkSite"),
    ("services", "Service"),
    ("serviceLevelObjectives", "ServiceLevelObjective"),
];

/// The permissions that narrow somebody's reads, each once (`ReadNarrowingPermissions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadNarrowingPermissions {
    /// Held scoped to Owned.
    pub owned_only_permissions: Vec<String>,
    /// Held limited to some labels, or blocked for some.
    pub labelled_permissions: Vec<String>,
}

/// One permission row that narrows somebody's reads, and whom it reaches (`ReadNarrowingRow`): a
/// team's - or a custom role's copy on a team - narrows the team's members, an API key's narrows
/// the key. Ids are lower case. A row read with neither reaches somebody nobody can tell, and
/// counts for every run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadNarrowingRow {
    /// The permission it holds.
    pub permission: String,
    /// Scoped to Owned: it narrows by owners. Otherwise it narrows by labels.
    pub is_owned_only: bool,
    /// The team it is a row of.
    pub team_id: Option<String>,
    /// The API key it is a row of.
    pub api_key_id: Option<String>,
}

/// How a run's audience is worked out (`ReadAudienceOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadAudienceOptions {
    /// False for a decision that reads no telemetry (whether an alert is one its readers may
    /// read): the telemetry-owning resources set apart are not looked up.
    pub with_telemetry: bool,
    /// The run posts only where its subject is read (#9632): what it writes is read through
    /// OneUptime's own permission checks on the subject's records, and nowhere else. Then a row
    /// that reaches nobody who may read the subject is not counted. Only a security case's
    /// readers are known ([`subject_reading_permissions`]); for any other subject every row
    /// counts.
    pub posts_only_where_the_subject_is_read: bool,
}

impl Default for ReadAudienceOptions {
    fn default() -> Self {
        Self {
            with_telemetry: true,
            posts_only_where_the_subject_is_read: false,
        }
    }
}

/// What a run is about - an incident or an alert, a security case or an AI insight, one of them -
/// and what it acts on beside it (`ReadAudienceSubject`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadAudienceSubject {
    /// The project.
    pub project_id: Uuid,
    /// An incident.
    pub incident_id: Option<Uuid>,
    /// An alert.
    pub alert_id: Option<Uuid>,
    /// A security case (#9612): everyone who may see the case reads its triage.
    pub security_case_id: Option<Uuid>,
    /// An AI insight (#9612): everyone who may see the insight reads its triage.
    pub ai_insight_id: Option<Uuid>,
    /// What a run about the subject acts on, by model name (`"KubernetesCluster"`, `"Runner"`):
    /// read like what the subject names itself, whoever owns them and whatever labels they carry.
    pub targets: BTreeMap<String, Vec<String>>,
}

/// An id as rows are matched by: lower case, `None` for none (`idOf`).
fn id_of(id: Option<Uuid>) -> Option<String> {
    id.map(|id| id.to_string())
}

/// `rows`' distinct ids, sorted (`distinctIds`).
fn distinct(ids: impl IntoIterator<Item = Option<String>>) -> Vec<String> {
    ids.into_iter()
        .flatten()
        .filter(|id| !id.is_empty())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect()
}

/// `rows`' distinct permissions, sorted (`distinctPermissions`).
fn distinct_permissions<'a>(rows: impl IntoIterator<Item = &'a ReadNarrowingRow>) -> Vec<String> {
    rows.into_iter()
        .map(|row| row.permission.clone())
        .filter(|permission| !permission.is_empty())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect()
}

fn read_error(what: &str, error: &sqlx::Error) -> DbError {
    DbError::Database(format!("Reading {what} failed: {error}"))
}

/// The ids among `ids` that are ids, each once.
fn uuids(ids: &[String]) -> Vec<Uuid> {
    let mut parsed: Vec<Uuid> = Vec::new();
    for id in ids {
        if let Ok(id) = Uuid::parse_str(id.trim()) {
            if !parsed.contains(&id) {
                parsed.push(id);
            }
        }
    }
    parsed
}

/// The audience of a subject's readers (`forSubject`): an incident's or an alert's, a security
/// case's or an AI insight's. `with_telemetry` false leaves out the telemetry-owning resources it
/// sets apart; those are looked up only when some read is narrowed.
/// `posts_only_where_the_subject_is_read` counts only the narrowing that reaches somebody who may
/// read the subject.
pub async fn for_subject(
    pool: &PgPool,
    subject: &ReadAudienceSubject,
    options: ReadAudienceOptions,
) -> Result<ReadAudience, DbError> {
    let narrowing = if options.posts_only_where_the_subject_is_read {
        read_narrowing_permissions_of_readers(pool, subject).await?
    } else {
        read_narrowing_permissions(pool, subject.project_id).await?
    };
    let named = read_named(pool, subject).await?;
    let mut audience = ReadAudience {
        project_id: subject.project_id,
        owned_only_permissions: narrowing.owned_only_permissions,
        labelled_permissions: narrowing.labelled_permissions,
        named,
        ..ReadAudience::default()
    };
    if options.with_telemetry {
        look_up_set_apart(pool, &mut audience).await?;
    }
    Ok(audience)
}

/// Fills in the resources whose telemetry `audience` leaves out. A project that narrows nobody
/// sets none apart: nothing to look up.
async fn look_up_set_apart(pool: &PgPool, audience: &mut ReadAudience) -> Result<(), DbError> {
    if audience.narrows_nobody() {
        return Ok(());
    }
    audience.telemetry_blocked_ids = read_telemetry_blocked_ids(pool, audience).await?;
    audience.cloud_account_blocked_ids = read_cloud_account_blocked_ids(pool, audience).await?;
    Ok(())
}

/// THE PERMISSIONS THAT NARROW SOMEBODY'S READS in the project (`readNarrowingPermissions`):
/// those a team or a custom role on a team holds scoped to Owned, and those a team, a custom role
/// or an API key holds limited to some labels or blocks for some labels.
pub async fn read_narrowing_permissions(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<ReadNarrowingPermissions, DbError> {
    Ok(narrowing_permissions(
        &read_narrowing_rows(pool, project_id).await?,
    ))
}

/// THE PERMISSIONS THAT NARROW THE READS OF SOMEBODY WHO MAY READ THE SUBJECT (#9632,
/// `readNarrowingPermissionsOfReaders`), for a run that posts only where its subject is read: of
/// the rows [`read_narrowing_permissions`] weighs, those that reach one of the subject's readers.
/// Every row, for a subject whose readers cannot be told.
pub async fn read_narrowing_permissions_of_readers(
    pool: &PgPool,
    subject: &ReadAudienceSubject,
) -> Result<ReadNarrowingPermissions, DbError> {
    let rows = read_narrowing_rows(pool, subject.project_id).await?;
    let Some(reading) = subject_reading_permissions(subject) else {
        return Ok(narrowing_permissions(&rows));
    };
    // A project that narrows nobody looks nobody up.
    if rows.is_empty() {
        return Ok(narrowing_permissions(&rows));
    }
    let reaching =
        read_rows_reaching_readers(pool, subject.project_id, rows.clone(), &reading).await?;
    if reaching.len() < rows.len() {
        tracing::debug!(
            project_id = %subject.project_id,
            "AI: a run about a subject counts {} of the {} permission rows that narrow somebody's reads: the others reach nobody who may read the subject.",
            reaching.len(),
            rows.len()
        );
    }
    Ok(narrowing_permissions(&reaching))
}

/// The project's permission rows that narrow somebody's reads, each with whom it reaches
/// (`readNarrowingRows`): the rows a team or a custom role on a team holds scoped to Owned - a
/// block takes a permission away, whatever its scope: it narrows by labels, or not at all - and
/// those a team, a custom role or an API key holds limited to some labels, or blocks for some.
pub async fn read_narrowing_rows(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ReadNarrowingRow>, DbError> {
    let owned = sqlx::query(
        r#"SELECT "permission"::text AS permission, "isBlockPermission" AS is_block, "teamId" AS team_id
             FROM "TeamPermission"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "scope" = 'Owned'"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|error| read_error("the permissions scoped to Owned", &error))?;
    let (team_labels, team_owner) = TEAM_PERMISSION_LABELS;
    let labelled_team = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "permission"::text AS permission, "teamId" AS team_id
             FROM "TeamPermission"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND "_id" IN (SELECT "{team_owner}" FROM "{team_labels}" WHERE "{team_owner}" IS NOT NULL)"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|error| read_error("the teams' permissions with labels", &error))?;
    let (key_labels, key_owner) = API_KEY_PERMISSION_LABELS;
    let labelled_key = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "permission"::text AS permission, "apiKeyId" AS api_key_id
             FROM "ApiKeyPermission"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND "_id" IN (SELECT "{key_owner}" FROM "{key_labels}" WHERE "{key_owner}" IS NOT NULL)"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|error| read_error("the API keys' permissions with labels", &error))?;

    let text = |row: &sqlx::postgres::PgRow, column: &str| -> String {
        row.try_get::<Option<String>, _>(column)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let id = |row: &sqlx::postgres::PgRow, column: &str| -> Option<String> {
        id_of(row.try_get::<Option<Uuid>, _>(column).ok().flatten())
    };
    let mut rows: Vec<ReadNarrowingRow> = Vec::new();
    for row in &owned {
        let is_block = row
            .try_get::<Option<bool>, _>("is_block")
            .ok()
            .flatten()
            .unwrap_or(false);
        if is_block {
            continue;
        }
        rows.push(ReadNarrowingRow {
            permission: text(row, "permission"),
            is_owned_only: true,
            team_id: id(row, "team_id"),
            api_key_id: None,
        });
    }
    for row in &labelled_team {
        rows.push(ReadNarrowingRow {
            permission: text(row, "permission"),
            is_owned_only: false,
            team_id: id(row, "team_id"),
            api_key_id: None,
        });
    }
    for row in &labelled_key {
        rows.push(ReadNarrowingRow {
            permission: text(row, "permission"),
            is_owned_only: false,
            team_id: None,
            api_key_id: id(row, "api_key_id"),
        });
    }
    rows.retain(|row| !row.permission.is_empty());
    Ok(rows)
}

/// The permissions some of `rows` narrow by owners, and by labels, each once
/// (`getNarrowingPermissions`).
pub fn narrowing_permissions(rows: &[ReadNarrowingRow]) -> ReadNarrowingPermissions {
    ReadNarrowingPermissions {
        owned_only_permissions: distinct_permissions(rows.iter().filter(|row| row.is_owned_only)),
        labelled_permissions: distinct_permissions(rows.iter().filter(|row| !row.is_owned_only)),
    }
}

/// WHERE A RUN THAT POSTS ONLY ON ITS SUBJECT IS READ (#9632, `getSubjectReadingPermissions`),
/// as the permissions that read it: each model's own read list, with the levels of the product
/// whose records they are, and the operational-resource wildcard where its read takes one.
/// `None` when the subject's readers cannot be told from the project's permission rows: every row
/// counts then.
///
/// Only a security case's are known. Its triage is written on the case, on the case's timeline
/// (`SecurityCaseFeed`) and in the audit log, which shows a change's values only to whoever may
/// read them on the case itself: whoever may read one of them holds one of these, whatever its
/// scope or its labels.
pub fn subject_reading_permissions(subject: &ReadAudienceSubject) -> Option<Vec<String>> {
    // A case's run alone: an incident or an alert is read first.
    if subject.security_case_id.is_none()
        || subject.incident_id.is_some()
        || subject.alert_id.is_some()
    {
        return None;
    }
    let mut reading: BTreeSet<String> = BTreeSet::new();
    for name in ["SecurityCase", "SecurityCaseFeed"] {
        let Some(table) = find_table(name) else {
            continue;
        };
        for permission in RbacEngine::table_permissions(table, DatabaseRequestType::Read) {
            reading.insert((*permission).to_string());
        }
        if let Some(wildcard) =
            crate::metadata::operational_wildcard_for(table, DatabaseRequestType::Read)
        {
            reading.insert(wildcard.to_string());
        }
    }
    Some(reading.into_iter().collect())
}

/// OF THE ROWS THAT NARROW SOMEBODY'S READS, THOSE THAT REACH SOMEBODY WHO MAY READ WHERE THE RUN
/// POSTS (#9632, `readRowsReachingReaders`): who holds one of `reading_permissions`. A row counts
/// when
///
/// - it is an API key's, and the key holds one itself;
/// - it is a team's, and the team holds one itself - whoever is on it, now or once they join,
///   reads the run - or somebody on the team holds one through any team of theirs;
/// - nobody can tell whom it reaches: a row read with no team or key.
///
/// So a row is left out only when nobody it reaches may read the run. A doubt keeps the row:
/// every member counts, an invitation not yet accepted included; holding one is enough, whatever
/// its scope or its labels, and only a block grants nothing; one that every member and key holds
/// among them makes every row count.
pub async fn read_rows_reaching_readers(
    pool: &PgPool,
    project_id: Uuid,
    rows: Vec<ReadNarrowingRow>,
    reading_permissions: &[String],
) -> Result<Vec<ReadNarrowingRow>, DbError> {
    // No permission said to read the run is a doubt, not "nobody reads it".
    if reading_permissions.is_empty()
        || reading_permissions
            .iter()
            .any(|permission| PERMISSIONS_EVERYBODY_HOLDS.contains(&permission.as_str()))
    {
        return Ok(rows);
    }
    let team_ids = distinct(rows.iter().map(|row| row.team_id.clone()));
    let api_key_ids = distinct(rows.iter().map(|row| row.api_key_id.clone()));
    if team_ids.is_empty() && api_key_ids.is_empty() {
        return Ok(rows);
    }
    let reading: Vec<String> = reading_permissions.to_vec();
    let (teams, keys) = (uuids(&team_ids), uuids(&api_key_ids));

    // A block grants nothing: only an allow row makes a reader.
    let mut reading_team_ids: HashSet<String> = HashSet::new();
    if !teams.is_empty() {
        let found = sqlx::query(
            r#"SELECT "teamId" AS team_id FROM "TeamPermission"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                  AND "permission"::text = ANY($2)
                  AND "isBlockPermission" IS NOT TRUE"#,
        )
        .bind(project_id)
        .bind(&reading)
        .fetch_all(pool)
        .await
        .map_err(|error| read_error("the teams that read the subject", &error))?;
        for row in &found {
            if let Some(team) = id_of(row.try_get::<Option<Uuid>, _>("team_id").ok().flatten()) {
                reading_team_ids.insert(team);
            }
        }
    }
    let mut reading_key_ids: HashSet<String> = HashSet::new();
    if !keys.is_empty() {
        let found = sqlx::query(
            r#"SELECT "apiKeyId" AS api_key_id FROM "ApiKeyPermission"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                  AND "apiKeyId" = ANY($2) AND "permission"::text = ANY($3)
                  AND "isBlockPermission" IS NOT TRUE"#,
        )
        .bind(project_id)
        .bind(&keys)
        .bind(&reading)
        .fetch_all(pool)
        .await
        .map_err(|error| read_error("the API keys that read the subject", &error))?;
        for row in &found {
            if let Some(key) = id_of(row.try_get::<Option<Uuid>, _>("api_key_id").ok().flatten()) {
                reading_key_ids.insert(key);
            }
        }
    }

    // Who is on each team that narrows, by team.
    let mut members_by_team: HashMap<String, HashSet<String>> = HashMap::new();
    let mut member_ids: BTreeSet<String> = BTreeSet::new();
    if !teams.is_empty() {
        let members = sqlx::query(
            r#"SELECT "teamId" AS team_id, "userId" AS user_id FROM "TeamMember"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "teamId" = ANY($2)"#,
        )
        .bind(project_id)
        .bind(&teams)
        .fetch_all(pool)
        .await
        .map_err(|error| read_error("the members of the teams that narrow", &error))?;
        for member in &members {
            let team = id_of(member.try_get::<Option<Uuid>, _>("team_id").ok().flatten());
            let user = id_of(member.try_get::<Option<Uuid>, _>("user_id").ok().flatten());
            let (Some(team), Some(user)) = (team, user) else {
                continue;
            };
            member_ids.insert(user.clone());
            members_by_team.entry(team).or_default().insert(user);
        }
    }

    // Of them, who is also on a team that reads where the run posts.
    let mut reader_ids: HashSet<String> = HashSet::new();
    if !member_ids.is_empty() && !reading_team_ids.is_empty() {
        let members: Vec<String> = member_ids.into_iter().collect();
        let reading_teams: Vec<String> = reading_team_ids.iter().cloned().collect();
        let found = sqlx::query(
            r#"SELECT "userId" AS user_id FROM "TeamMember"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                  AND "userId" = ANY($2) AND "teamId" = ANY($3)"#,
        )
        .bind(project_id)
        .bind(uuids(&members))
        .bind(uuids(&reading_teams))
        .fetch_all(pool)
        .await
        .map_err(|error| read_error("the members who read the subject", &error))?;
        for row in &found {
            if let Some(user) = id_of(row.try_get::<Option<Uuid>, _>("user_id").ok().flatten()) {
                reader_ids.insert(user);
            }
        }
    }

    Ok(rows
        .into_iter()
        .filter(|row| {
            if let Some(key) = &row.api_key_id {
                return reading_key_ids.contains(key);
            }
            let Some(team) = &row.team_id else {
                return true;
            };
            reading_team_ids.contains(team)
                || members_by_team
                    .get(team)
                    .is_some_and(|members| members.iter().any(|user| reader_ids.contains(user)))
        })
        .collect())
}

/// WHAT THE SUBJECT NAMES ITSELF, by model name (`readNamed`): its own record, and
///
/// - for an incident or an alert, the records its Affected Resources list, and for a data alert
///   its table or pipeline;
/// - for a security case, the incident it declared - unless that incident is private;
/// - for an AI insight, what it is about: its service, and the resource written on it;
///
/// and what a run about it acts on ([`ReadAudienceSubject::targets`]). Ids lower case, each once,
/// sorted.
pub async fn read_named(
    pool: &PgPool,
    subject: &ReadAudienceSubject,
) -> Result<BTreeMap<String, Vec<String>>, DbError> {
    let mut named: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut add = |kind: &str, id: &str| {
        let value = id.trim().to_lowercase();
        if !value.is_empty() {
            named.entry(kind.to_string()).or_default().insert(value);
        }
    };
    let mut resources: Vec<(String, Uuid)> = Vec::new();
    if let Some(incident) = subject.incident_id {
        add(kind_of("Incident"), &incident.to_string());
        resources = read_affected_resources(pool, "Incident", subject.project_id, incident).await?;
    } else if let Some(alert) = subject.alert_id {
        add(kind_of("Alert"), &alert.to_string());
        resources = read_affected_resources(pool, "Alert", subject.project_id, alert).await?;
        let data = sqlx::query(
            r#"SELECT "dataAssetId" AS data_asset_id, "dataPipelineId" AS data_pipeline_id
                 FROM "DataAlert"
                WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL
                LIMIT 1"#,
        )
        .bind(subject.project_id)
        .bind(alert)
        .fetch_optional(pool)
        .await
        .map_err(|error| read_error("the data alert's table and pipeline", &error))?;
        if let Some(row) = data {
            if let Some(asset) = row
                .try_get::<Option<Uuid>, _>("data_asset_id")
                .ok()
                .flatten()
            {
                add(kind_of("DataAsset"), &asset.to_string());
            }
            if let Some(pipeline) = row
                .try_get::<Option<Uuid>, _>("data_pipeline_id")
                .ok()
                .flatten()
            {
                add(kind_of("DataPipeline"), &pipeline.to_string());
            }
        }
    } else if let Some(case) = subject.security_case_id {
        add(kind_of("SecurityCase"), &case.to_string());
        if let Some(incident) = read_declared_incident_id(pool, subject.project_id, case).await? {
            add(kind_of("Incident"), &incident.to_string());
        }
    } else if let Some(insight) = subject.ai_insight_id {
        add(kind_of("AIInsight"), &insight.to_string());
        resources = read_insight_resources(pool, subject.project_id, insight).await?;
    }
    // A linked resource's kind is its model's name.
    for (kind, id) in &resources {
        add(kind, &id.to_string());
    }
    for (kind, ids) in &subject.targets {
        for id in ids {
            add(kind, id);
        }
    }
    Ok(named
        .into_iter()
        .map(|(kind, ids)| (kind, ids.into_iter().collect()))
        .collect())
}

/// The model name of the table `name`, as [`ReadAudience::named`] keys it.
fn kind_of(name: &'static str) -> &'static str {
    find_table(name).map_or(name, kind_name)
}

/// The resources a record of `table_name` lists as affected (`LinkedAffectedResources.read`), by
/// kind: of the record's own project only, none deleted.
async fn read_affected_resources(
    pool: &PgPool,
    table_name: &str,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<(String, Uuid)>, DbError> {
    let Some(table) = find_table(table_name) else {
        return Ok(Vec::new());
    };
    let alive = |alias: &str, of: &PgTableDescriptor| {
        if find_column(of, "deletedAt").is_some() {
            format!(r#" AND {alias}."deletedAt" IS NULL"#)
        } else {
            String::new()
        }
    };
    let mut resources: Vec<(String, Uuid)> = Vec::new();
    for (column, kind) in AFFECTED_RESOURCE_RELATIONS {
        let Some(relation) = find_relation(table, column) else {
            continue;
        };
        let Some(target) = find_table(relation.target_table) else {
            continue;
        };
        let (source, target_table) = (
            quote_ident(table.table_name)?,
            quote_ident(target.table_name)?,
        );
        let (record_alive, target_alive) = (alive("s", table), alive("r", target));
        let sql = match (
            relation.relation_type,
            relation.join_table,
            relation.join_column,
        ) {
            ("many-to-many", Some(join_table), _) => {
                let (source_fk, target_fk) = join_table_columns(table, relation);
                let (join_table, source_fk, target_fk) = (
                    quote_ident(join_table)?,
                    quote_ident(&source_fk)?,
                    quote_ident(&target_fk)?,
                );
                format!(
                    r#"SELECT r."_id" AS id FROM {join_table} j
                         INNER JOIN {source} s ON s."_id" = j.{source_fk}
                         INNER JOIN {target_table} r ON r."_id" = j.{target_fk}
                        WHERE j.{source_fk} = $1 AND s."projectId" = $2{record_alive}
                          AND r."projectId" = $2{target_alive}"#
                )
            }
            ("many-to-one", _, Some(join_column)) => {
                let join_column = quote_ident(join_column)?;
                format!(
                    r#"SELECT r."_id" AS id FROM {source} s
                         INNER JOIN {target_table} r ON r."_id" = s.{join_column}
                        WHERE s."_id" = $1 AND s."projectId" = $2{record_alive}
                          AND r."projectId" = $2{target_alive}"#
                )
            }
            _ => continue,
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(record_id)
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(|error| read_error("the subject's affected resources", &error))?;
        for row in &rows {
            if let Ok(id) = row.try_get::<Uuid, _>("id") {
                if !resources
                    .iter()
                    .any(|(known, seen)| known == kind && *seen == id)
                {
                    resources.push((kind.to_string(), id));
                }
            }
        }
    }
    Ok(resources)
}

/// The incident a security case declared, when it is not private (`readDeclaredIncidentId`): the
/// case's header and timeline name it to everyone who may see the case. A private one is read by
/// its owners alone, so it is never named for the case's readers. `None` when the case declared
/// none.
pub async fn read_declared_incident_id(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Option<Uuid>, DbError> {
    let declared: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "incidentId" FROM "SecurityCase"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(security_case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| read_error("the incident the case declared", &error))?;
    let Some(incident) = declared.flatten() else {
        return Ok(None);
    };
    let is_private: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "isPrivate" FROM "Incident"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(incident)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| read_error("whether the declared incident is private", &error))?;
    Ok(match is_private {
        Some(private) if private != Some(true) => Some(incident),
        _ => None,
    })
}

/// The service an insight names, the kind and the id of what it is about, and the data store of a
/// table.
type InsightIsAbout = (Option<Uuid>, Option<String>, Option<Uuid>, Option<Uuid>);

/// What an AI insight is about, each with its kind: its service (`readInsightServiceId`), and the
/// resource written on it, a table with the data store it is in. None for one about the project
/// itself, or about something nobody could tell.
async fn read_insight_resources(
    pool: &PgPool,
    project_id: Uuid,
    ai_insight_id: Uuid,
) -> Result<Vec<(String, Uuid)>, DbError> {
    let about: Option<InsightIsAbout> = sqlx::query_as(
        r#"SELECT "telemetryServiceId", "resourceType", "resourceId", "dataStoreId"
             FROM "AIInsight"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(ai_insight_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| read_error("what the insight is about", &error))?;
    let (service, kind, resource, store) = about.unwrap_or_default();
    let resource = kind.filter(|kind| kind != ABOUT_THE_PROJECT).zip(resource);
    let of_kind = |kind, id: Option<Uuid>| id.map(|id| (kind_of(kind).to_string(), id));
    let others = [of_kind("Service", service), of_kind("DataStore", store)];
    Ok(others.into_iter().flatten().chain(resource).collect())
}

/// Of some records of one model, the ones the audience reads, by id, lower case
/// (`readReadableIds`): a read of them for the audience, so the permission layer keeps what the
/// subject names and leaves out what is set apart. For a record named by another one the audience
/// reads (a monitor's services, read through the monitor) before it is named in turn. No read at
/// all when the audience reads every record of the model.
pub async fn read_readable_ids(
    db: &PgService,
    table_name: &str,
    ids: &[String],
    audience: &ReadAudience,
) -> Result<HashSet<String>, DbError> {
    let ids: Vec<String> = ids
        .iter()
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("No table is named {table_name}.")))?;
    if audience.conditions(table).is_empty() {
        return Ok(ids.into_iter().collect());
    }
    let listed = uuids(&ids);
    if listed.is_empty() {
        return Ok(HashSet::new());
    }
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({
            "_type": "Includes",
            "value": listed.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        }),
    );
    let mut find = audience.find_by(query);
    find.select = Some(Map::from_iter([("_id".to_string(), json!(true))]));
    find.limit = u32::try_from(listed.len()).unwrap_or(u32::MAX);
    let found = db.find_with(table, find).await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get("_id"))
        .filter_map(crate::relation_id::read)
        .map(|id| id.to_lowercase())
        .collect())
}

/// THE TELEMETRY-OWNING RESOURCES THE AUDIENCE LEAVES OUT (`readTelemetryBlockedIds`): of each
/// kind with owners of its own (services, hosts, clusters, monitors, RUM applications, SLOs ...),
/// the ones set apart on a kind somebody is narrowed on, the subject's own excepted. The deleted
/// ones count too, as their telemetry is kept longer than they are. Lower case, sorted.
pub async fn read_telemetry_blocked_ids(
    pool: &PgPool,
    audience: &ReadAudience,
) -> Result<Vec<String>, DbError> {
    let kinds: Vec<_> = OwnerTableRegistry::ALL
        .iter()
        .filter_map(|entry| find_table(entry.table_name))
        .collect();
    read_resources_set_apart(pool, audience, &kinds, NarrowedThrough::default()).await
}

/// The cloud accounts the audience leaves out, as [`read_telemetry_blocked_ids`] leaves out a
/// service: an account carries labels and has no owners of its own.
pub async fn read_cloud_account_blocked_ids(
    pool: &PgPool,
    audience: &ReadAudience,
) -> Result<Vec<String>, DbError> {
    let kinds: Vec<_> = find_table("CloudAccount").into_iter().collect();
    read_resources_set_apart(pool, audience, &kinds, NarrowedThrough::default()).await
}

/// The resources of a project whose AI insights an owner or a label sets apart from somebody who
/// reads the project's insights (#18911), of every kind that an insight can be about, the deleted
/// ones among them. Lower case, sorted.
pub async fn read_insights_set_apart(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<String>, DbError> {
    let audience = for_project(pool, project_id).await?;
    let insights = "AIInsight";
    let (Some(table), Some(rule)) = (find_table(insights), owned_through(insights)) else {
        return Err(DbError::Database(format!("No table is named {insights}.")));
    };
    let kinds = rule.kinds().filter(|kind| *kind != ABOUT_THE_PROJECT);
    let kinds: Vec<_> = kinds.filter_map(find_table).collect();
    let through = audience.narrowed_through(table);
    read_resources_set_apart(pool, &audience, &kinds, through).await
}

/// Of `kinds`, the resources set apart from somebody the audience reads for, read by themselves
/// or `through` a record that names them, the deleted ones among them.
async fn read_resources_set_apart(
    pool: &PgPool,
    audience: &ReadAudience,
    kinds: &[&'static PgTableDescriptor],
    through: NarrowedThrough,
) -> Result<Vec<String>, DbError> {
    let mut blocked: BTreeSet<String> = BTreeSet::new();
    for table in kinds {
        let Some(set_apart) = audience.set_apart_condition(table, through) else {
            continue;
        };
        let mut binder = ParamBinder::new();
        let condition = set_apart.compile("t", &mut binder)?;
        let sql = format!(
            r#"SELECT t."_id" AS id FROM {} t WHERE {condition}"#,
            quote_ident(table.table_name)?
        );
        let params = binder.into_params();
        let rows = bind_sqlx_params(sqlx::query(sqlx::AssertSqlSafe(sql.as_str())), &params)
            .fetch_all(pool)
            .await
            .map_err(|error| read_error("the resources set apart", &error))?;
        for row in &rows {
            if let Ok(id) = row.try_get::<Uuid, _>("id") {
                blocked.insert(id.to_string());
            }
        }
    }
    let deleted = audience.kinds_set_apart_when_deleted(kinds, through);
    let deleted = read_set_apart(pool, audience.project_id, &deleted)
        .await
        .map_err(|error| read_error("the deleted resources set apart", &error))?;
    for (kind, id) in deleted {
        let id = id.to_string();
        if !find_table(&kind).is_some_and(|table| audience.is_named(table, &id)) {
            blocked.insert(id);
        }
    }
    if !blocked.is_empty() {
        tracing::debug!(
            project_id = %audience.project_id,
            "AI: a run leaves out the telemetry of {} resources set apart by an owner or a label.",
            blocked.len()
        );
    }
    Ok(blocked.into_iter().collect())
}

/// The audience a read for every reader of a project is made with when no subject names
/// anything (the code agent's memory, `CodeAgentMemoryContextBuilder.resolveReader`): what
/// narrows somebody's reads in the project, nothing named and no telemetry looked up.
pub async fn for_project(pool: &PgPool, project_id: Uuid) -> Result<ReadAudience, DbError> {
    let narrowing = read_narrowing_permissions(pool, project_id).await?;
    Ok(ReadAudience {
        project_id,
        owned_only_permissions: narrowing.owned_only_permissions,
        labelled_permissions: narrowing.labelled_permissions,
        ..ReadAudience::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        permission: &str,
        is_owned_only: bool,
        team: Option<&str>,
        key: Option<&str>,
    ) -> ReadNarrowingRow {
        ReadNarrowingRow {
            permission: permission.to_string(),
            is_owned_only,
            team_id: team.map(str::to_string),
            api_key_id: key.map(str::to_string),
        }
    }

    /// The permissions some rows narrow by owners, and by labels, each once and sorted.
    #[test]
    fn narrowing_permissions_are_each_once() {
        let narrowing = narrowing_permissions(&[
            row("ProjectMember", true, Some("t1"), None),
            row("ProjectMember", true, Some("t2"), None),
            row("ReadIncident", false, None, Some("k1")),
            row("Viewer", false, Some("t1"), None),
            row("ReadIncident", false, Some("t3"), None),
        ]);
        assert_eq!(narrowing.owned_only_permissions, vec!["ProjectMember"]);
        assert_eq!(
            narrowing.labelled_permissions,
            vec!["ReadIncident", "Viewer"]
        );
        assert_eq!(
            narrowing_permissions(&[]),
            ReadNarrowingPermissions::default()
        );
    }

    /// Only a security case's readers are known: an incident's, an alert's and an insight's,
    /// and a case's beside an incident, are not.
    #[test]
    fn only_a_security_case_s_readers_are_known() {
        let project_id = Uuid::new_v4();
        let case = ReadAudienceSubject {
            project_id,
            security_case_id: Some(Uuid::new_v4()),
            ..ReadAudienceSubject::default()
        };
        let reading = subject_reading_permissions(&case).unwrap_or_default();
        assert!(!reading.is_empty());
        let case_reads = find_table("SecurityCase")
            .map(|table| RbacEngine::table_permissions(table, DatabaseRequestType::Read))
            .unwrap_or_default();
        for permission in case_reads {
            assert!(
                reading.iter().any(|held| held == permission),
                "{permission}"
            );
        }
        let mut sorted = reading.clone();
        sorted.sort();
        assert_eq!(sorted, reading);
        for subject in [
            ReadAudienceSubject {
                incident_id: Some(Uuid::new_v4()),
                ..case.clone()
            },
            ReadAudienceSubject {
                alert_id: Some(Uuid::new_v4()),
                ..case.clone()
            },
            ReadAudienceSubject {
                project_id,
                ai_insight_id: Some(Uuid::new_v4()),
                ..ReadAudienceSubject::default()
            },
        ] {
            assert_eq!(subject_reading_permissions(&subject), None);
        }
    }

    /// The relations the Affected Resources are read by are an incident's and an alert's, and
    /// each names a model of its kind.
    #[test]
    fn the_affected_resources_are_relations_of_the_subjects() {
        for subject in ["Incident", "Alert"] {
            let table = find_table(subject);
            assert!(table.is_some(), "{subject} is in the schema");
            let Some(table) = table else {
                continue;
            };
            let linked: Vec<&str> = AFFECTED_RESOURCE_RELATIONS
                .iter()
                .filter_map(|(column, kind)| {
                    let relation = find_relation(table, column)?;
                    let target = find_table(relation.target_table)?;
                    assert_eq!(kind_name(target), *kind, "{subject}.{column}");
                    Some(*column)
                })
                .collect();
            assert!(linked.len() >= 15, "{subject} links {linked:?}");
        }
    }

    /// The permission rows' labels are kept where the schema keeps them.
    #[test]
    fn the_permission_rows_labels_are_where_the_schema_keeps_them() {
        for (table, (join_table, owner)) in [
            ("TeamPermission", TEAM_PERMISSION_LABELS),
            ("ApiKeyPermission", API_KEY_PERMISSION_LABELS),
        ] {
            let found = find_table(table);
            assert!(found.is_some(), "{table} is in the schema");
            let Some(found) = found else {
                continue;
            };
            let relation = find_relation(found, "labels");
            assert_eq!(
                relation.and_then(|relation| relation.join_table),
                Some(join_table)
            );
            if let Some(relation) = relation {
                assert_eq!(join_table_columns(found, relation).0, owner);
            }
        }
    }
}

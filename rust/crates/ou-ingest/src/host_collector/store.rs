//! The host's side of an OpAMP exchange, in PostgreSQL (Node's `HostCollectorAgent`).
//!
//! 1. Which host: the one the supervisor names (the host its collector was installed for, else
//!    `host.name`, canonical, as the collector's own telemetry names it, so both land on one
//!    host), or the one its instance was seen on when it sends only its id. A host seen first this way is created now, so it shows
//!    under Hosts the moment the install command finishes, before its first metrics - without
//!    a last-seen time or a "connected" status, which say its telemetry arrives.
//! 2. Which config it should run ([`resolution`](super::resolution)): the one picked for it,
//!    the first Collector Config that applies to it, or OneUptime's default for its system.
//! 3. What it reports and what to answer ([`opamp`](super::opamp)): its config's status, its
//!    health, and the config when it needs it.
//!
//! A poll that changes nothing writes only the host's last contact, at most every 5 minutes.

use super::defaults::{default_host_collector_config, HostFeatures, UNKNOWN_HOST_FEATURES};
use super::opamp::{
    describe_agent, exchange_with_host_collector, host_collector_sent_config_hash,
    opamp_error_response, opamp_instance_uid_text, opamp_remote_config, report_full_state_response,
    AgentDescriptionSummary, AgentToServer, DesiredConfig, HostCollectorAgentState, ServerToAgent,
    INSTANCE_UID_MESSAGE, NO_HOST_NAME_MESSAGE,
};
use super::resolution::{
    choose_host_collector_config, ConfigCandidate, ConfigChoiceReason, ConfigTarget,
};
use super::{host_collector_config_hash, HostCollectorConfigStatus, HostCollectorOsType};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{announce_insert, Slug};
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use rand::Rng;
use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use uuid::Uuid;

/// How often a host that reports nothing new has its last contact written.
pub const HOST_COLLECTOR_LAST_CONTACT_WRITE_INTERVAL_SECONDS: i64 = 5 * 60;
/// The most configs a project's hosts are matched against.
const MAX_CONFIGS_PER_PROJECT: i64 = 500;
/// The most versions of a config, newest first, a host's hash is matched against.
const MAX_VERSIONS_MATCHED: i64 = 500;
/// The longest `Host` text column OneUptime writes here (`varchar(100)`).
const SHORT_TEXT: usize = 100;

const FIND_HOST_BY_IDENTIFIER_SQL: &str = r#"SELECT _id FROM "Host" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_HOST_SQL: &str = r#"INSERT INTO "Host" ("projectId", name, slug, "hostIdentifier", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $2, 1, 'System') RETURNING _id"#;
const FIND_HOST_BY_INSTANCE_SQL: &str = r#"SELECT _id FROM "Host" WHERE "projectId" = $1::uuid AND "collectorInstanceUid" = $2 AND "deletedAt" IS NULL ORDER BY "createdAt" ASC LIMIT 1"#;
const SNAPSHOT_SQL: &str = r#"SELECT h."osType", h."hostArch", h."agentVersion", h."collectorInstanceUid",
       h."collectorLastContactAt", h."collectorConfigId", h."isCollectorConfigPinned",
       h."collectorConfigVersionId", h."collectorConfigHash", h."collectorConfigStatus",
       h."collectorFailedConfigHash", h."collectorConfigError", h."isCollectorHealthy",
       h."collectorHealthError", h."collectorHostFeatures",
       COALESCE((SELECT array_agg(hl."labelId"::text ORDER BY hl."labelId")
                   FROM "HostLabel" hl JOIN "Label" l ON l._id = hl."labelId" AND l."deletedAt" IS NULL
                  WHERE hl."hostId" = h._id), '{}') AS label_ids
  FROM "Host" h WHERE h._id = $1 AND h."projectId" = $2::uuid AND h."deletedAt" IS NULL"#;
const PROJECT_CONFIGS_SQL: &str = r#"SELECT c._id, c."osType", c."order",
       COALESCE(NULLIF(c."configHash", ''), encode(sha256(convert_to(c."configYaml", 'UTF8')), 'hex')) AS config_hash,
       COALESCE((SELECT array_agg(cl."labelId"::text ORDER BY cl."labelId")
                   FROM "HostCollectorConfigLabel" cl JOIN "Label" l ON l._id = cl."labelId" AND l."deletedAt" IS NULL
                  WHERE cl."hostCollectorConfigId" = c._id), '{}') AS label_ids
  FROM "HostCollectorConfig" c
 WHERE c."projectId" = $1::uuid AND c."deletedAt" IS NULL
   AND c."configYaml" IS NOT NULL AND c."configYaml" <> ''
 ORDER BY c."order" ASC NULLS LAST, c."createdAt" ASC
 LIMIT $2"#;
const CONFIG_YAML_SQL: &str = r#"SELECT "configYaml", COALESCE(NULLIF("configHash", ''), encode(sha256(convert_to("configYaml", 'UTF8')), 'hex')) AS config_hash FROM "HostCollectorConfig" WHERE _id = $1 AND "projectId" = $2::uuid AND "deletedAt" IS NULL AND "configYaml" IS NOT NULL AND "configYaml" <> ''"#;
const VERSIONS_SQL: &str = r#"SELECT _id, "configHash" FROM "HostCollectorConfigVersion" WHERE "projectId" = $1::uuid AND "hostCollectorConfigId" = $2 AND "deletedAt" IS NULL ORDER BY "versionNumber" DESC LIMIT $3"#;
const FIND_LABEL_BY_NAME_SQL: &str = r#"SELECT _id::text FROM "Label" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = LOWER($2) ORDER BY name = $2 DESC, "createdAt" ASC LIMIT 1"#;
const CREATE_LABEL_SQL: &str = r#"INSERT INTO "Label" ("projectId", name, slug, color, version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 1, 'System') RETURNING _id::text"#;
const ATTACH_LABEL_SQL: &str =
    r#"INSERT INTO "HostLabel" ("hostId", "labelId") VALUES ($1, $2::uuid) ON CONFLICT DO NOTHING"#;

/// The host's side of OpAMP exchanges, over the app's PostgreSQL.
#[derive(Debug, Clone)]
pub struct HostCollectorAgentStore {
    pool: PgPool,
}

/// A Collector Config of the project, as a poll reads it: without its YAML, which is read
/// only for the answer that sends it.
#[derive(Debug, Clone)]
struct ProjectConfig {
    id: Uuid,
    os_type: Option<HostCollectorOsType>,
    label_ids: Vec<String>,
    order: Option<i64>,
    config_hash: String,
}

/// A host as a poll needs it.
#[derive(Debug, Clone)]
struct Snapshot {
    host_id: Uuid,
    os_type: Option<HostCollectorOsType>,
    host_arch: Option<String>,
    agent_version: Option<String>,
    label_ids: Vec<String>,
    host_features: Option<String>,
    instance_uid: Option<String>,
    config_id: Option<Uuid>,
    is_config_pinned: bool,
    version_id: Option<Uuid>,
    last_contact_at: Option<DateTime<Utc>>,
    state: HostCollectorAgentState,
}

/// The `Host` columns an exchange writes, each only when it changes.
#[derive(Debug, Default)]
struct HostChanges {
    os_type: Option<String>,
    host_arch: Option<String>,
    agent_version: Option<String>,
    host_features: Option<String>,
    instance_uid: Option<String>,
    registered_at: Option<DateTime<Utc>>,
    is_config_pinned: Option<bool>,
    config_id: Option<Option<Uuid>>,
    config_hash: Option<Option<String>>,
    version_id: Option<Option<Uuid>>,
    config_status: Option<Option<String>>,
    failed_config_hash: Option<Option<String>>,
    config_error: Option<Option<String>>,
    is_healthy: Option<Option<bool>>,
    health_error: Option<Option<String>>,
    last_contact_at: Option<DateTime<Utc>>,
}

impl HostChanges {
    /// Whether anything but the last contact changes.
    fn has_changes(&self) -> bool {
        self.os_type.is_some()
            || self.host_arch.is_some()
            || self.agent_version.is_some()
            || self.host_features.is_some()
            || self.instance_uid.is_some()
            || self.registered_at.is_some()
            || self.is_config_pinned.is_some()
            || self.config_id.is_some()
            || self.config_hash.is_some()
            || self.version_id.is_some()
            || self.config_status.is_some()
            || self.failed_config_hash.is_some()
            || self.config_error.is_some()
            || self.is_healthy.is_some()
            || self.health_error.is_some()
    }
}

/// Where the config a host should run comes from.
#[derive(Debug, Clone)]
enum DesiredSource {
    /// A Collector Config of the project.
    Config(Uuid),
    /// OneUptime's default for the host's system.
    Default(&'static str),
}

fn short(text: &str) -> String {
    text.chars().take(SHORT_TEXT).collect()
}

fn os_of_config(value: Option<&str>) -> Option<HostCollectorOsType> {
    match value.filter(|v| !v.is_empty()) {
        // A config without a system is for Linux, as Node reads it.
        None => Some(HostCollectorOsType::Linux),
        Some(value) => HostCollectorOsType::from_config_value(value),
    }
}

impl HostCollectorAgentStore {
    /// The store over the app's pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Answers one `AgentToServer` of a project whose ingestion key has been checked
    /// (`HostCollectorAgent.respondToMessage`).
    pub async fn respond(
        &self,
        project_id: &str,
        message: &AgentToServer,
    ) -> Result<ServerToAgent, sqlx::Error> {
        let Some(instance_uid) = opamp_instance_uid_text(&message.instance_uid) else {
            return Ok(opamp_error_response(
                &message.instance_uid,
                INSTANCE_UID_MESSAGE,
            ));
        };
        let description = describe_agent(message);
        if description.as_ref().is_some_and(|d| d.host_name.is_none()) {
            return Ok(opamp_error_response(
                &message.instance_uid,
                NO_HOST_NAME_MESSAGE,
            ));
        }

        let Some(host_id) = self
            .find_host_id(project_id, &instance_uid, description.as_ref())
            .await?
        else {
            // Only its id, and nothing seen of it before: ask for everything.
            return Ok(report_full_state_response(&message.instance_uid));
        };
        let Some(mut snapshot) = self.snapshot(project_id, host_id).await? else {
            // The host is gone since (deleted): ask for everything, to file it anew.
            return Ok(report_full_state_response(&message.instance_uid));
        };

        let now = Utc::now();
        let mut changes = HostChanges::default();

        if let Some(description) = &description {
            self.take_description(project_id, &mut snapshot, description, &mut changes)
                .await;
        }

        // A new instance: the collector was installed, or installed again.
        if snapshot.instance_uid.as_deref() != Some(instance_uid.as_str()) {
            snapshot.instance_uid = Some(instance_uid.clone());
            changes.instance_uid = Some(instance_uid.clone());
            changes.registered_at = Some(now);
        }

        let configs = self.project_configs(project_id).await?;
        let candidates: Vec<ConfigCandidate> = configs
            .iter()
            .map(|config| ConfigCandidate {
                id: config.id.to_string(),
                os_type: config.os_type,
                label_ids: config.label_ids.clone(),
                order: config.order,
            })
            .collect();
        let choice = choose_host_collector_config(
            &candidates,
            &ConfigTarget {
                os_type: snapshot.os_type,
                label_ids: snapshot.label_ids.clone(),
                pinned_config_id: snapshot
                    .is_config_pinned
                    .then(|| snapshot.config_id.map(|id| id.to_string()))
                    .flatten(),
            },
        );
        let chosen_id = choice
            .config_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        let features = HostFeatures::from_text(snapshot.host_features.as_deref())
            .unwrap_or(UNKNOWN_HOST_FEATURES);
        let (source, desired_hash) =
            match chosen_id.and_then(|id| configs.iter().find(|config| config.id == id)) {
                Some(config) => (DesiredSource::Config(config.id), config.config_hash.clone()),
                None => {
                    let yaml = default_host_collector_config(
                        snapshot.os_type.or(Some(HostCollectorOsType::Any)),
                        features,
                    );
                    (
                        DesiredSource::Default(yaml),
                        host_collector_config_hash(yaml),
                    )
                }
            };

        // The config picked for this host is gone: it goes back to the first config that
        // applies to it, and its page says so.
        if snapshot.is_config_pinned && choice.reason != ConfigChoiceReason::Pinned {
            snapshot.is_config_pinned = false;
            changes.is_config_pinned = Some(false);
        }
        let is_config_changed = !snapshot.is_config_pinned && snapshot.config_id != chosen_id;
        if is_config_changed {
            snapshot.config_id = chosen_id;
            changes.config_id = Some(chosen_id);
        }

        // The exchange decides on the hash; the YAML is read only for an answer that sends it.
        let probe = DesiredConfig {
            config_yaml: String::new(),
            config_hash: desired_hash,
        };
        let mut exchange = exchange_with_host_collector(&snapshot.state, message, &probe);
        if exchange.sent_config_hash.is_some() {
            let desired = self
                .desired_config(project_id, &source, snapshot.os_type, features)
                .await?;
            exchange.response.remote_config = Some(opamp_remote_config(&desired));
        }

        self.record_state_changes(
            project_id,
            &mut snapshot,
            &exchange.state,
            is_config_changed,
            &mut changes,
        )
        .await?;

        let has_changes = changes.has_changes();
        let is_contact_due = snapshot.last_contact_at.is_none_or(|at| {
            now - at >= Duration::seconds(HOST_COLLECTOR_LAST_CONTACT_WRITE_INTERVAL_SECONDS)
        });
        if has_changes || is_contact_due {
            changes.last_contact_at = Some(now);
        }

        if let Err(error) = self
            .write_changes(snapshot.host_id, &changes, has_changes)
            .await
        {
            // The answer does not depend on the write: the host still gets its config.
            tracing::error!(
                host_id = %snapshot.host_id,
                error = %error,
                "HostCollectorAgent: could not record the collector state of the host"
            );
        }

        Ok(exchange.response)
    }

    /// The host a message is about: by its host name when it names one (created when there
    /// is none), else by the instance.
    async fn find_host_id(
        &self,
        project_id: &str,
        instance_uid: &str,
        description: Option<&AgentDescriptionSummary>,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        if let Some(host_name) = description.and_then(|d| d.host_name.as_deref()) {
            let identifier = short(&ou_telemetry::canonicalize_entity_value(host_name));
            return self
                .find_or_create_host(project_id, &identifier)
                .await
                .map(Some);
        }
        sqlx::query_scalar(FIND_HOST_BY_INSTANCE_SQL)
            .bind(project_id)
            .bind(short(instance_uid))
            .fetch_optional(&self.pool)
            .await
    }

    async fn find_or_create_host(
        &self,
        project_id: &str,
        identifier: &str,
    ) -> Result<Uuid, sqlx::Error> {
        let find = || async {
            sqlx::query_scalar::<_, Uuid>(FIND_HOST_BY_IDENTIFIER_SQL)
                .bind(project_id)
                .bind(identifier)
                .fetch_optional(&self.pool)
                .await
        };
        if let Some(id) = find().await? {
            return Ok(id);
        }
        let slug = Slug::get_slug(identifier, Some(SHORT_TEXT));
        let create = async {
            let mut transaction = self.pool.begin().await?;
            let id = sqlx::query_scalar::<_, Uuid>(CREATE_HOST_SQL)
                .bind(project_id)
                .bind(identifier)
                .bind(slug)
                .fetch_one(&mut *transaction)
                .await?;
            let record = id.to_string();
            queue_rules_of_discovered_resource(&mut transaction, "Host", project_id, &record)
                .await?;
            transaction.commit().await.map(|()| id)
        };
        match create.await {
            Ok(id) => {
                // Its feed says how it came, as `HostService` wrote it when the collector made one,
                // and its project's label and owner rules are applied (`onCreateSuccess`).
                let record = id.to_string();
                write_discovered_line_in(&self.pool, "Host", &record).await;
                apply_rules_to_discovered_resource(&self.pool, "Host", project_id, &record).await;
                Ok(id)
            }
            // Another poll created it first, or a host holds the name: read it again.
            Err(error) => find().await?.ok_or(error),
        }
    }

    async fn snapshot(
        &self,
        project_id: &str,
        host_id: Uuid,
    ) -> Result<Option<Snapshot>, sqlx::Error> {
        let Some(row) = sqlx::query(SNAPSHOT_SQL)
            .bind(host_id)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let text = |column: &str| -> Result<Option<String>, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .filter(|value| !value.is_empty()))
        };
        Ok(Some(Snapshot {
            host_id,
            os_type: text("osType")?
                .as_deref()
                .and_then(HostCollectorOsType::from_reported),
            host_arch: text("hostArch")?,
            agent_version: text("agentVersion")?,
            label_ids: row.try_get("label_ids")?,
            host_features: row.try_get("collectorHostFeatures")?,
            instance_uid: text("collectorInstanceUid")?,
            config_id: row.try_get("collectorConfigId")?,
            is_config_pinned: row
                .try_get::<Option<bool>, _>("isCollectorConfigPinned")?
                .unwrap_or(false),
            version_id: row.try_get("collectorConfigVersionId")?,
            last_contact_at: row.try_get("collectorLastContactAt")?,
            state: HostCollectorAgentState {
                config_hash: text("collectorConfigHash")?,
                config_status: text("collectorConfigStatus")?
                    .as_deref()
                    .and_then(HostCollectorConfigStatus::parse),
                failed_config_hash: text("collectorFailedConfigHash")?,
                config_error: text("collectorConfigError")?,
                is_healthy: row.try_get("isCollectorHealthy")?,
                health_error: text("collectorHealthError")?,
            },
        }))
    }

    /// What the supervisor says about where it runs: the host's system, its architecture,
    /// the collector's release, what the installer found, and the labels it was installed
    /// with (added to the host, never taken off).
    async fn take_description(
        &self,
        project_id: &str,
        snapshot: &mut Snapshot,
        description: &AgentDescriptionSummary,
        changes: &mut HostChanges,
    ) {
        if let Some(os) = description.os_type {
            if snapshot.os_type != Some(os) {
                snapshot.os_type = Some(os);
                changes.os_type = Some(os.as_str().to_string());
            }
        }
        if let Some(arch) = description.host_arch.as_deref() {
            if snapshot.host_arch.is_none() {
                snapshot.host_arch = Some(arch.to_string());
                changes.host_arch = Some(short(arch));
            }
        }
        if let Some(version) = description.collector_version.as_deref() {
            if snapshot.agent_version.as_deref() != Some(version) {
                snapshot.agent_version = Some(version.to_string());
                changes.agent_version = Some(short(version));
            }
        }
        if let Some(features) = description.host_features {
            let text = features.to_text();
            if snapshot.host_features.as_deref() != Some(text.as_str()) {
                snapshot.host_features = Some(text.clone());
                changes.host_features = Some(text);
            }
        }
        if description.label_names.is_empty() {
            return;
        }
        match self
            .attach_labels(project_id, snapshot.host_id, &description.label_names)
            .await
        {
            Ok(label_ids) => {
                for id in label_ids {
                    if !snapshot.label_ids.contains(&id) {
                        snapshot.label_ids.push(id);
                    }
                }
            }
            Err(error) => tracing::warn!(
                host_id = %snapshot.host_id,
                error = %error,
                "HostCollectorAgent: could not label the host"
            ),
        }
    }

    async fn attach_labels(
        &self,
        project_id: &str,
        host_id: Uuid,
        names: &[String],
    ) -> Result<Vec<String>, sqlx::Error> {
        let mut ids = Vec::with_capacity(names.len());
        for name in names {
            let found: Option<String> = sqlx::query_scalar(FIND_LABEL_BY_NAME_SQL)
                .bind(project_id)
                .bind(name)
                .fetch_optional(&self.pool)
                .await?;
            let id = match found {
                Some(id) => id,
                None => {
                    let colors = ou_telemetry::service_resolution::SERVICE_COLORS;
                    let color = colors[rand::thread_rng().gen_range(0..colors.len())];
                    let created = sqlx::query_scalar::<_, String>(CREATE_LABEL_SQL)
                        .bind(project_id)
                        .bind(name)
                        .bind(Slug::get_slug(name, Some(SHORT_TEXT)))
                        .bind(color)
                        .fetch_one(&self.pool)
                        .await;
                    match created {
                        Ok(id) => {
                            let made = Uuid::parse_str(&id).ok();
                            announce_insert("Label", made.as_slice()).await;
                            id
                        }
                        Err(error) => sqlx::query_scalar(FIND_LABEL_BY_NAME_SQL)
                            .bind(project_id)
                            .bind(name)
                            .fetch_optional(&self.pool)
                            .await?
                            .ok_or(error)?,
                    }
                }
            };
            sqlx::query(ATTACH_LABEL_SQL)
                .bind(host_id)
                .bind(&id)
                .execute(&self.pool)
                .await?;
            ids.push(id);
        }
        Ok(ids)
    }

    async fn project_configs(&self, project_id: &str) -> Result<Vec<ProjectConfig>, sqlx::Error> {
        let rows = sqlx::query(PROJECT_CONFIGS_SQL)
            .bind(project_id)
            .bind(MAX_CONFIGS_PER_PROJECT)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                Ok(ProjectConfig {
                    id: row.try_get("_id")?,
                    os_type: os_of_config(row.try_get::<Option<String>, _>("osType")?.as_deref()),
                    label_ids: row.try_get("label_ids")?,
                    order: row.try_get::<Option<i32>, _>("order")?.map(i64::from),
                    config_hash: row.try_get("config_hash")?,
                })
            })
            .collect()
    }

    /// The config to send: the project config's YAML and hash as they are now, or the
    /// default (also when the config went since the poll read the list).
    async fn desired_config(
        &self,
        project_id: &str,
        source: &DesiredSource,
        os_type: Option<HostCollectorOsType>,
        features: HostFeatures,
    ) -> Result<DesiredConfig, sqlx::Error> {
        if let DesiredSource::Config(id) = source {
            let row = sqlx::query(CONFIG_YAML_SQL)
                .bind(id)
                .bind(project_id)
                .fetch_optional(&self.pool)
                .await?;
            if let Some(row) = row {
                return Ok(DesiredConfig {
                    config_yaml: row.try_get("configYaml")?,
                    config_hash: row.try_get("config_hash")?,
                });
            }
        }
        let yaml = match source {
            DesiredSource::Default(yaml) => yaml,
            DesiredSource::Config(_) => {
                default_host_collector_config(os_type.or(Some(HostCollectorOsType::Any)), features)
            }
        };
        Ok(DesiredConfig::of_yaml(yaml))
    }

    /// The columns this exchange changes, and the version the host now runs when the config
    /// it reports, or the config it should run, changed.
    async fn record_state_changes(
        &self,
        project_id: &str,
        snapshot: &mut Snapshot,
        next: &HostCollectorAgentState,
        is_config_changed: bool,
        changes: &mut HostChanges,
    ) -> Result<(), sqlx::Error> {
        let previous = snapshot.state.clone();
        let is_hash_changed = previous.config_hash != next.config_hash;
        if is_hash_changed {
            changes.config_hash = Some(next.config_hash.clone());
        }
        if is_hash_changed || is_config_changed {
            let version_id = match (next.config_hash.as_deref(), snapshot.config_id) {
                (Some(hash), Some(config_id)) => {
                    self.find_version_id(project_id, config_id, hash).await?
                }
                _ => None,
            };
            if version_id != snapshot.version_id {
                snapshot.version_id = version_id;
                changes.version_id = Some(version_id);
            }
        }
        if previous.config_status != next.config_status {
            changes.config_status = Some(next.config_status.map(|s| s.as_str().to_string()));
        }
        if previous.failed_config_hash != next.failed_config_hash {
            changes.failed_config_hash = Some(next.failed_config_hash.clone());
        }
        if previous.config_error != next.config_error {
            changes.config_error = Some(next.config_error.clone());
        }
        if previous.is_healthy != next.is_healthy {
            changes.is_healthy = Some(next.is_healthy);
        }
        if previous.health_error != next.health_error {
            changes.health_error = Some(next.health_error.clone());
        }
        snapshot.state = next.clone();
        Ok(())
    }

    /// The newest version of the config the host should run that the hash it reports names:
    /// the version's own hash, or the hash OneUptime sent it with.
    async fn find_version_id(
        &self,
        project_id: &str,
        config_id: Uuid,
        config_hash: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(VERSIONS_SQL)
            .bind(project_id)
            .bind(config_id)
            .bind(MAX_VERSIONS_MATCHED)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().find_map(|(id, hash)| {
            let hash = hash.filter(|h| !h.is_empty())?;
            (hash == config_hash || host_collector_sent_config_hash(&hash) == config_hash)
                .then_some(id)
        }))
    }

    async fn write_changes(
        &self,
        host_id: Uuid,
        changes: &HostChanges,
        has_changes: bool,
    ) -> Result<(), sqlx::Error> {
        let mut query: QueryBuilder<Postgres> = QueryBuilder::new(r#"UPDATE "Host" SET "#);
        let mut columns = query.separated(", ");
        macro_rules! set {
            ($field:expr, $column:literal) => {
                if let Some(value) = &$field {
                    columns.push(concat!("\"", $column, "\" = "));
                    columns.push_bind_unseparated(value.clone());
                }
            };
        }
        set!(changes.os_type, "osType");
        set!(changes.host_arch, "hostArch");
        set!(changes.agent_version, "agentVersion");
        set!(changes.host_features, "collectorHostFeatures");
        set!(changes.instance_uid, "collectorInstanceUid");
        set!(changes.registered_at, "collectorRegisteredAt");
        set!(changes.is_config_pinned, "isCollectorConfigPinned");
        set!(changes.config_id, "collectorConfigId");
        set!(changes.config_hash, "collectorConfigHash");
        set!(changes.version_id, "collectorConfigVersionId");
        set!(changes.config_status, "collectorConfigStatus");
        set!(changes.failed_config_hash, "collectorFailedConfigHash");
        set!(changes.config_error, "collectorConfigError");
        set!(changes.is_healthy, "isCollectorHealthy");
        set!(changes.health_error, "collectorHealthError");
        set!(changes.last_contact_at, "collectorLastContactAt");
        if !has_changes && changes.last_contact_at.is_none() {
            return Ok(());
        }
        if has_changes {
            columns.push(r#""updatedAt" = now()"#);
        }
        query.push(" WHERE _id = ");
        query.push_bind(host_id);
        query.build().execute(&self.pool).await?;
        Ok(())
    }
}

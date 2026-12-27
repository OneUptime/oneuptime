//! What Node's `DatabaseServerService` and `DatabaseServerEndpointService` wrote when
//! discovery found a database - from what a collector's database receiver or the Database
//! Agent reports at ingest (`findOrCreateByEndpoint` with the `collector` source) or from the
//! spans of the services that call it (`ComputeServiceDependencies`): the row that owns an
//! endpoint, told of the sighting; a new row, its endpoint claimed, its feed told; an engine
//! weighed as each source reports it; and a row discovery archived restored when it is seen
//! again. The ingest and the jobs share it, so both write what Node wrote.
//!
//! Every write is a raw, hook-free statement, as Node's were (`ignoreHooks`), and none fails
//! what called it: a failure is logged. A row made here takes its project's label and owner
//! rules, as Node's `runCreatedSideEffects` gave it them.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_databases::endpoint::{identifier, server_display_name, DatabaseEndpoint, Named, Scope};
use ou_databases::evidence::{decide as decide_engine, rename_for, Evidence, NameSource};
use ou_databases::system::{display_name as engine_display_name, normalize as normalize_engine};
use ou_db_pg::{PgService, Slug};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{
    create_feed_item, FeedItem, FeedTable, RecordPage, BLUE_500, GRAY_500, GREEN_500,
};
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use ou_model_hooks::DashboardUrl;
use serde_json::Value;
use sqlx::types::Uuid;
use sqlx::{PgPool, Row};

/// `ENDPOINT_MATCH_REFRESH_SECONDS`: an endpoint's `lastMatchedAt` moves at most this often.
const ENDPOINT_MATCH_REFRESH_SECONDS: i64 = 60 * 60;

/// `WORKLOAD_GONE_MINUTES`: a workload discovery has not seen for this long is gone.
const WORKLOAD_GONE_MINUTES: i64 = 60;

/// The most a short text column holds (`ColumnLength.ShortText`).
const SHORT_TEXT_LENGTH: usize = 100;

/// The most a long text column holds (`ColumnLength.LongText`).
const LONG_TEXT_LENGTH: usize = 500;

/// What a feed item of an engine's correction says beside (`writeEngineCorrectedFeed`).
const ENGINE_CORRECTED_MORE: &str = "Client libraries of wire-compatible databases report the engine they speak to, so a database first seen in application traces can be named after the wrong engine. A stronger source - a container image, a collector receiver or the Database Agent - corrects it. A fork (MariaDB, Valkey, ScyllaDB ...) refines the engine it forks when a source at least as strong names it, or its container image does; application traces alone never override an image or a collector. An engine a person chose is never changed.";

/// A database's feed.
pub const DATABASE_SERVER_FEED: FeedTable = FeedTable {
    table: "DatabaseServerFeed",
    record_column: "databaseServerId",
    event_type_column: "databaseServerFeedEventType",
};

/// A database's page (`getDatabaseServerMarkdownLink`).
const DATABASE_PAGE: RecordPage = RecordPage {
    table: "DatabaseServer",
    label: "Database",
    route: "databases",
};

/// The columns of a database's row discovery reads (`DISCOVERY_SELECT`), with the retention
/// the telemetry filed under it is kept for.
const ROW_COLUMNS: &str = r#"_id, "projectId", name, "dbSystem", "dbSystemSource", "discoverySource",
    "serverAddress", "serverPort", "kubernetesNamespace", "workloadName", "isArchived",
    "autoArchivedAt", "workloadIdentifier", "workloadLastSeenAt", "retainTelemetryDataForDays",
    "telemetryRetentionConfig""#;

/// `cleanShortText`: a text trimmed and clamped to a short column; none for one that is
/// empty once trimmed.
pub fn clean_short_text(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    (!text.is_empty()).then(|| text.chars().take(SHORT_TEXT_LENGTH).collect())
}

/// What made a database's row (`DatabaseServerDiscoverySource`), of those that find one from
/// telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverySource {
    /// A collector's database receiver, or the OneUptime Database Agent.
    Collector,
    /// The `CLIENT` spans of the services that call it.
    ClientSpans,
}

impl DiscoverySource {
    /// Its word in `discoverySource`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Collector => "collector",
            Self::ClientSpans => "client-spans",
        }
    }

    /// `getDatabaseServerDiscoverySourceLabel`: what a feed item says found the database.
    fn label(self) -> &'static str {
        match self {
            Self::Collector => "OpenTelemetry Collector",
            Self::ClientSpans => "Application traces",
        }
    }

    /// `getDatabaseSystemEvidenceForSource`: what its report of an engine weighs.
    fn evidence(self) -> Evidence {
        match self {
            Self::Collector => Evidence::Collector,
            Self::ClientSpans => Evidence::ClientSpans,
        }
    }
}

/// What a collector's batch says of the database it makes a row of
/// (`DatabaseServerCollectorReport`): a new row starts with its versions, and its feed says
/// who reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CollectorReport<'a> {
    /// The agent's version.
    pub agent_version: Option<&'a str>,
    /// The engine's version.
    pub db_version: Option<&'a str>,
    /// Whether the OneUptime Database Agent sent it.
    pub by_database_agent: bool,
}

/// The columns of a database's row discovery reads.
#[derive(Debug, Clone)]
pub struct DatabaseServerRow {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// What it is called.
    pub name: Option<String>,
    /// Its engine.
    pub db_system: Option<String>,
    /// What named its engine last (`dbSystemSource`).
    pub db_system_source: Option<String>,
    /// What made it.
    pub discovery_source: Option<String>,
    /// Its address.
    pub server_address: Option<String>,
    /// Its port.
    pub server_port: Option<i32>,
    /// The Kubernetes namespace of its workload.
    pub kubernetes_namespace: Option<String>,
    /// Its workload's name.
    pub workload_name: Option<String>,
    /// Whether it is archived.
    pub is_archived: bool,
    /// When discovery archived it for being quiet.
    pub auto_archived_at: Option<DateTime<Utc>>,
    /// The workload it is the database of.
    pub workload_identifier: Option<String>,
    /// When that workload was seen last.
    pub workload_last_seen_at: Option<DateTime<Utc>>,
    /// Its telemetry's retention, in days.
    pub retain_telemetry_data_for_days: Option<i32>,
    /// Its telemetry's retention by signal.
    pub telemetry_retention_config: Option<Value>,
}

impl DatabaseServerRow {
    fn of(row: &sqlx::postgres::PgRow) -> Option<Self> {
        Some(Self {
            id: row.try_get("_id").ok()?,
            project_id: row.try_get("projectId").ok()?,
            name: row.try_get("name").ok().flatten(),
            db_system: row.try_get("dbSystem").ok().flatten(),
            db_system_source: row.try_get("dbSystemSource").ok().flatten(),
            discovery_source: row.try_get("discoverySource").ok().flatten(),
            server_address: row.try_get("serverAddress").ok().flatten(),
            server_port: row.try_get("serverPort").ok().flatten(),
            kubernetes_namespace: row.try_get("kubernetesNamespace").ok().flatten(),
            workload_name: row.try_get("workloadName").ok().flatten(),
            is_archived: row.try_get("isArchived").unwrap_or(false),
            auto_archived_at: row.try_get("autoArchivedAt").ok().flatten(),
            workload_identifier: row.try_get("workloadIdentifier").ok().flatten(),
            workload_last_seen_at: row.try_get("workloadLastSeenAt").ok().flatten(),
            retain_telemetry_data_for_days: row
                .try_get("retainTelemetryDataForDays")
                .ok()
                .flatten(),
            telemetry_retention_config: row.try_get("telemetryRetentionConfig").ok().flatten(),
        })
    }

    /// `isWorkloadGone`: a workload's row its workload has not been seen of for an hour.
    pub fn is_workload_gone(&self, now: DateTime<Utc>) -> bool {
        if self.workload_identifier.is_none() {
            return false;
        }
        self.workload_last_seen_at
            .is_none_or(|seen| seen < now - ChronoDuration::minutes(WORKLOAD_GONE_MINUTES))
    }

    /// `isRetiredFor(row, source)` (`isRetiredWorkloadRow`): a row discovery archived after its
    /// workload went away, which application traces neither bring back nor see. A collector
    /// does both.
    pub fn is_retired_for(&self, source: DiscoverySource, now: DateTime<Utc>) -> bool {
        source == DiscoverySource::ClientSpans
            && self.is_archived
            && self.auto_archived_at.is_some()
            && self.is_workload_gone(now)
    }
}

/// An endpoint's row in `DatabaseServerEndpoint` (`DatabaseServerEndpointOwner`).
#[derive(Debug, Clone)]
pub struct EndpointOwner {
    /// The endpoint's row.
    pub endpoint_id: Uuid,
    /// The database it belongs to.
    pub database_server_id: Uuid,
    /// What made it (`auto`, `user`, `workload`).
    pub source: Option<String>,
    /// When telemetry last matched it to its database.
    pub last_matched_at: Option<DateTime<Utc>>,
}

/// What a claim of an endpoint came to (`DatabaseServerEndpointClaimResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// It is the database's now.
    Claimed,
    /// It was already.
    AlreadyOwnedByThis,
    /// Another database owns it, and keeps it.
    OwnedByOther,
}

/// A database discovery is to make a row of (`createEndpointDatabaseServer`'s input).
#[derive(Debug, Clone, Copy)]
pub struct NewDatabaseServer<'a> {
    /// Its engine.
    pub system: &'a str,
    /// Where it is reached.
    pub endpoint: &'a DatabaseEndpoint,
    /// What it is called, when not after its engine and endpoint.
    pub display_name: Option<&'a str>,
    /// What found it.
    pub source: DiscoverySource,
    /// What its collector said of it, when one did; none for one found by its AI agent.
    pub collector: Option<CollectorReport<'a>>,
}

/// Where discovery's writes go: the primary database, the records' service (for feed items
/// and the names in their links) and where the dashboard is.
#[derive(Clone, Copy)]
pub struct DatabaseServerWrites<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// The records' service.
    pub service: &'a PgService,
    /// Where the dashboard is, for the links of the feed items.
    pub dashboard: &'a DashboardUrl,
}

impl std::fmt::Debug for DatabaseServerWrites<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseServerWrites")
            .finish_non_exhaustive()
    }
}

impl DatabaseServerWrites<'_> {
    /// `findOwnerByEndpoint`.
    pub async fn find_owner(
        &self,
        project_id: Uuid,
        endpoint: &str,
    ) -> Result<Option<EndpointOwner>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT _id, "databaseServerId", source, "lastMatchedAt" FROM "DatabaseServerEndpoint"
               WHERE "projectId" = $1 AND endpoint = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(endpoint.trim())
        .fetch_optional(self.pool)
        .await?;
        Ok(row.and_then(|row| {
            Some(EndpointOwner {
                endpoint_id: row.try_get("_id").ok()?,
                database_server_id: row.try_get("databaseServerId").ok()?,
                source: row.try_get("source").ok().flatten(),
                last_matched_at: row.try_get("lastMatchedAt").ok().flatten(),
            })
        }))
    }

    /// `findByIdInProject`: the row only inside its project - an id a resource names is
    /// untrusted input.
    pub async fn find_row(
        &self,
        project_id: Uuid,
        id: Uuid,
    ) -> Result<Option<DatabaseServerRow>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {ROW_COLUMNS} FROM "DatabaseServer"
               WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .fetch_optional(self.pool)
            .await?;
        Ok(row.as_ref().and_then(DatabaseServerRow::of))
    }

    /// The row of the project whose `databaseIdentifier` is `database_identifier`.
    async fn find_row_by_identifier(
        &self,
        project_id: Uuid,
        database_identifier: &str,
    ) -> Result<Option<DatabaseServerRow>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {ROW_COLUMNS} FROM "DatabaseServer"
               WHERE "projectId" = $1 AND "databaseIdentifier" = $2 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(database_identifier)
            .fetch_optional(self.pool)
            .await?;
        Ok(row.as_ref().and_then(DatabaseServerRow::of))
    }

    /// `markEndpointMatched`: telemetry just matched the endpoint to its database, so its
    /// `lastMatchedAt` moves, at most once an hour. A workload's endpoint is left alone: its
    /// time says when its workload last named it.
    pub async fn mark_endpoint_matched(&self, owner: &EndpointOwner, now: DateTime<Utc>) {
        if owner.source.as_deref() == Some("workload") {
            return;
        }
        let refresh_before = now - ChronoDuration::seconds(ENDPOINT_MATCH_REFRESH_SECONDS);
        if owner
            .last_matched_at
            .is_some_and(|matched| matched > refresh_before)
        {
            return;
        }
        if let Err(error) = sqlx::query(
            r#"UPDATE "DatabaseServerEndpoint" SET "lastMatchedAt" = $1 WHERE _id = $2"#,
        )
        .bind(now)
        .bind(owner.endpoint_id)
        .execute(self.pool)
        .await
        {
            tracing::warn!(
                "DatabaseServerEndpointService: could not record a match of endpoint {}: {error}",
                owner.endpoint_id
            );
        }
    }

    /// `restoreIfAutoArchived`: a database discovery archived for being quiet is restored when
    /// it is seen again, and its feed says so. A person's archive, or a restore of their own in
    /// the meantime, stands.
    pub async fn restore_if_auto_archived(&self, row: &DatabaseServerRow) -> bool {
        if !row.is_archived || row.auto_archived_at.is_none() {
            return false;
        }
        let restored = sqlx::query(
            r#"UPDATE "DatabaseServer"
               SET "isArchived" = false, "archivedAt" = NULL, "archivedByUserId" = NULL,
                   "autoArchivedAt" = NULL, "updatedAt" = CURRENT_TIMESTAMP
               WHERE _id = $1 AND "projectId" = $2 AND "isArchived" = true
                 AND "autoArchivedAt" IS NOT NULL AND "deletedAt" IS NULL"#,
        )
        .bind(row.id)
        .bind(row.project_id)
        .execute(self.pool)
        .await;
        match restored {
            Ok(done) if done.rows_affected() > 0 => {
                let link = self.database_link(row.project_id, row.id).await;
                let info = FeedMarkdown::template(
                    &[
                        "♻️ ",
                        " was restored from the archive automatically - it was seen again after being archived for inactivity.",
                    ],
                    &[MarkdownArg::Markdown(&link)],
                );
                create_feed_item(
                    self.service,
                    DATABASE_SERVER_FEED,
                    FeedItem {
                        record_id: row.id.to_string(),
                        project_id: row.project_id.to_string(),
                        event_type: "DatabaseServerRestored".to_string(),
                        feed_info_in_markdown: info.into_string(),
                        display_color: Some(BLUE_500.to_string()),
                        ..FeedItem::default()
                    },
                )
                .await;
                true
            }
            Ok(_) => false,
            Err(error) => {
                tracing::warn!(
                    "DatabaseServerService: could not restore auto-archived database {}: {error}",
                    row.id
                );
                false
            }
        }
    }

    /// `getDatabaseServerMarkdownLink`: `[Database <name>](<its page>)`.
    pub async fn database_link(&self, project_id: Uuid, id: Uuid) -> MarkdownText {
        let project = project_id.to_string();
        let record = id.to_string();
        match DATABASE_PAGE
            .markdown_link(self.service, self.dashboard, &project, &record)
            .await
        {
            Ok(link) => link,
            Err(error) => {
                tracing::warn!(
                    "DatabaseServerService: could not read database {id} for its feed: {error}"
                );
                FeedMarkdown::template(
                    &["[Database](", ")"],
                    &[MarkdownArg::Text(&DATABASE_PAGE.link(
                        self.dashboard,
                        &project,
                        &record,
                    ))],
                )
            }
        }
    }

    /// `claimEndpoint`: makes an endpoint the database's, never taking it from another. Of two
    /// writers racing for it, the unique index lets one through, and the other hears who won.
    pub async fn claim_endpoint(
        &self,
        project_id: Uuid,
        database_server_id: Uuid,
        endpoint: &str,
        is_primary: bool,
        now: DateTime<Utc>,
    ) -> Result<Claim, sqlx::Error> {
        let classify = |owner: &EndpointOwner| {
            if owner.database_server_id == database_server_id {
                Claim::AlreadyOwnedByThis
            } else {
                Claim::OwnedByOther
            }
        };
        if let Some(owner) = self.find_owner(project_id, endpoint).await? {
            let claim = classify(&owner);
            if claim == Claim::AlreadyOwnedByThis {
                self.mark_endpoint_matched(&owner, now).await;
            }
            return Ok(claim);
        }
        let inserted = sqlx::query(
            r#"INSERT INTO "DatabaseServerEndpoint"
                   (_id, "createdAt", "updatedAt", version, "projectId", "databaseServerId",
                    endpoint, "isPrimary", source, "lastMatchedAt", "createdByActorType")
               VALUES ($1, $2, $2, 1, $3, $4, $5, $6, 'auto', $2, 'System')
               ON CONFLICT ("projectId", endpoint) DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(now)
        .bind(project_id)
        .bind(database_server_id)
        .bind(endpoint)
        .bind(is_primary)
        .execute(self.pool)
        .await?;
        if inserted.rows_affected() > 0 {
            return Ok(Claim::Claimed);
        }
        // Lost the race, or a deleted alias still holds the name: whoever holds it now says.
        Ok(self
            .find_owner(project_id, endpoint)
            .await?
            .map_or(Claim::OwnedByOther, |owner| classify(&owner)))
    }

    /// `applyDatabaseSystemEvidence`: the engine `system` evidence of `incoming` weight names
    /// is weighed against the row's, and the one that wins is written - only while the engine
    /// and its evidence are still what was read, and with the name discovery generated for the
    /// old engine renamed - and a change of engine is told in the database's feed. Never
    /// fails: a failure is logged.
    pub async fn apply_engine_evidence(
        &self,
        row: &DatabaseServerRow,
        system: &str,
        incoming: Evidence,
    ) {
        let Some(current) = row
            .db_system
            .as_deref()
            .filter(|current| !current.is_empty())
        else {
            return;
        };
        let current_evidence = Evidence::of_row(
            row.db_system_source.as_deref(),
            row.discovery_source.as_deref(),
        );
        let Some((decided, evidence)) =
            decide_engine(Some(current), current_evidence, system, incoming)
        else {
            return;
        };
        let engine_changed = normalize_engine(current).as_deref() != Some(decided.as_str());
        let renamed = if engine_changed {
            rename_for(
                &NameSource {
                    name: row.name.as_deref(),
                    db_system: row.db_system.as_deref(),
                    server_address: row.server_address.as_deref(),
                    server_port: row.server_port.map(i64::from),
                    kubernetes_namespace: row.kubernetes_namespace.as_deref(),
                    workload_name: row.workload_name.as_deref(),
                },
                &decided,
            )
        } else {
            None
        };
        // `writeDatabaseSystemIfUnchanged`: recording stronger evidence of the same engine is
        // bookkeeping, and moves neither the engine nor `updatedAt`.
        let written = sqlx::query_scalar::<_, String>(
            r#"WITH written AS (
                   UPDATE "DatabaseServer"
                   SET "dbSystemSource" = $1,
                       "dbSystem" = COALESCE($2, "dbSystem"),
                       name = CASE WHEN $3::text IS NOT NULL AND name IS NOT DISTINCT FROM $4
                                   THEN $3 ELSE name END,
                       "updatedAt" = CASE WHEN $2::text IS NULL THEN "updatedAt"
                                          ELSE CURRENT_TIMESTAMP END
                   WHERE _id = $5 AND "projectId" = $6 AND "deletedAt" IS NULL
                     AND "dbSystem" IS NOT DISTINCT FROM $7
                     AND "dbSystemSource" IS NOT DISTINCT FROM $8
                   RETURNING name
               )
               SELECT name FROM written"#,
        )
        .bind(evidence.as_str())
        .bind(engine_changed.then_some(decided.as_str()))
        .bind(renamed.as_deref())
        .bind(row.name.as_deref())
        .bind(row.id)
        .bind(row.project_id)
        .bind(current)
        .bind(row.db_system_source.as_deref())
        .fetch_optional(self.pool)
        .await;
        match written {
            // Another writer changed the engine or its evidence since the row was read: theirs
            // stands, and is theirs to tell.
            Ok(None) => {}
            Ok(Some(_)) if engine_changed => {
                self.write_engine_corrected_feed(row, &decided, current, evidence)
                    .await;
            }
            Ok(Some(_)) => {}
            Err(error) => tracing::warn!(
                "DatabaseServerService: could not update the engine of database {}: {error}",
                row.id
            ),
        }
    }

    /// `writeEngineCorrectedFeed`: a change of a database's engine, told in its feed - what it
    /// is now, what it was shown as, and what named it.
    pub(crate) async fn write_engine_corrected_feed(
        &self,
        row: &DatabaseServerRow,
        now_system: &str,
        previous_system: &str,
        evidence: Evidence,
    ) {
        tracing::info!(
            project_id = %row.project_id,
            "DatabaseServerService: database {} is now identified as {now_system} (was {previous_system}), from {} evidence.",
            row.id,
            evidence.as_str()
        );
        let link = self.database_link(row.project_id, row.id).await;
        let now_shown = engine_display_name(now_system);
        let was_shown = engine_display_name(previous_system);
        let info = FeedMarkdown::template(
            &[
                "🔎 ",
                " is now identified as **",
                "** (it was shown as ",
                "), from ",
                ".",
            ],
            &[
                MarkdownArg::Markdown(&link),
                MarkdownArg::Text(&now_shown),
                MarkdownArg::Text(&was_shown),
                MarkdownArg::Text(evidence.label()),
            ],
        );
        create_feed_item(
            self.service,
            DATABASE_SERVER_FEED,
            FeedItem {
                record_id: row.id.to_string(),
                project_id: row.project_id.to_string(),
                event_type: "DatabaseServerUpdated".to_string(),
                feed_info_in_markdown: info.into_string(),
                more_information_in_markdown: Some(ENGINE_CORRECTED_MORE.to_string()),
                display_color: Some(GRAY_500.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }

    /// `recordOwnerSighting`: what a report of one of its endpoints tells the row that owns
    /// it - the engine it names, weighed as its source weighs, and a restore of a row
    /// discovery archived, unless its workload is gone, which only that workload or a
    /// collector's heartbeat brings back.
    pub async fn record_owner_sighting(
        &self,
        row: &DatabaseServerRow,
        system: &str,
        source: DiscoverySource,
        now: DateTime<Utc>,
    ) {
        self.apply_engine_evidence(row, system, source.evidence())
            .await;
        if !row.is_workload_gone(now) {
            self.restore_if_auto_archived(row).await;
        }
    }

    /// `findOrCreateByEndpoint`'s owner: the row that owns `endpoint`, the endpoint marked
    /// matched, and the row told of the sighting `source` makes of it. None for an endpoint
    /// nothing owns, and for the archived row of a gone workload when application traces
    /// report it: they neither restore nor see it.
    pub async fn find_owner_row(
        &self,
        project_id: Uuid,
        endpoint: &str,
        system: &str,
        source: DiscoverySource,
        now: DateTime<Utc>,
    ) -> Result<Option<DatabaseServerRow>, sqlx::Error> {
        let Some(owner) = self.find_owner(project_id, endpoint).await? else {
            return Ok(None);
        };
        let row = self.find_row(project_id, owner.database_server_id).await?;
        if row
            .as_ref()
            .is_some_and(|row| row.is_retired_for(source, now))
        {
            return Ok(None);
        }
        self.mark_endpoint_matched(&owner, now).await;
        if let Some(row) = &row {
            self.record_owner_sighting(row, system, source, now).await;
        }
        Ok(row)
    }

    /// `createEndpointDatabaseServer`: the row of a database discovery found, named after its
    /// address (or as it was shown), seen now - and, made from a collector's report, connected
    /// from its first moment with the versions it reported - with the endpoint as its primary
    /// one. A row the same engine family and endpoint already has (a racing writer's) is found
    /// instead; a new row that loses its endpoint to another database is removed before
    /// anybody saw it, and that database's row, told of the sighting, is answered. Whether the
    /// row was made here comes with it.
    pub async fn create_row(
        &self,
        project_id: Uuid,
        new: NewDatabaseServer<'_>,
        now: DateTime<Utc>,
    ) -> Result<Option<(DatabaseServerRow, bool)>, sqlx::Error> {
        let system: String = new.system.chars().take(SHORT_TEXT_LENGTH).collect();
        if system.is_empty() || new.endpoint.scope() != Scope::Global {
            return Ok(None);
        }
        let formatted = new.endpoint.format();
        let database_identifier: String = identifier(&system, new.endpoint)
            .chars()
            .take(LONG_TEXT_LENGTH)
            .collect();
        let name: String = new
            .display_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| server_display_name(&system, Named::Endpoint(new.endpoint)))
            .chars()
            .take(SHORT_TEXT_LENGTH)
            .collect();
        let server_address: String = new.endpoint.host.chars().take(LONG_TEXT_LENGTH).collect();
        let collector = new
            .collector
            .filter(|_| new.source == DiscoverySource::Collector);
        let agent_version = collector.and_then(|report| clean_short_text(report.agent_version));
        let db_version = collector.and_then(|report| clean_short_text(report.db_version));
        let id = Uuid::new_v4();
        let mut transaction = self.pool.begin().await?;
        let inserted = sqlx::query(
            r#"INSERT INTO "DatabaseServer"
                   (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                    "databaseIdentifier", "dbSystem", "serverAddress", "serverPort",
                    "discoverySource", "lastSeenAt", "isArchived", "otelCollectorStatus",
                    "collectorLastSeenAt", "agentVersion", "dbVersion", "createdByActorType")
               VALUES ($1, $2::timestamptz, $2, 1, $3, $4, $5, $6, $7, $8, $9, $10, $2, false,
                       CASE WHEN $11 THEN 'connected' END, CASE WHEN $11 THEN $2 END,
                       $12, $13, 'System')
               ON CONFLICT ("projectId", "databaseIdentifier") DO NOTHING"#,
        )
        .bind(id)
        .bind(now)
        .bind(project_id)
        .bind(&name)
        .bind(Slug::get_slug(&name, Some(SHORT_TEXT_LENGTH)))
        .bind(&database_identifier)
        .bind(&system)
        .bind(&server_address)
        .bind(new.endpoint.port.map(i32::from))
        .bind(new.source.as_str())
        .bind(collector.is_some())
        .bind(agent_version)
        .bind(db_version)
        .execute(&mut *transaction)
        .await?;
        let created_here = inserted.rows_affected() > 0;
        if created_here {
            queue_rules_of_discovered_resource(
                &mut transaction,
                "DatabaseServer",
                &project_id.to_string(),
                &id.to_string(),
            )
            .await?;
        }
        transaction.commit().await?;
        let row = if created_here {
            self.find_row(project_id, id).await?
        } else {
            self.find_row_by_identifier(project_id, &database_identifier)
                .await?
        };
        let Some(row) = row else {
            return Ok(None);
        };
        // Neither claimed for nor restored by a trace.
        if !created_here && row.is_retired_for(new.source, now) {
            return Ok(None);
        }
        let claim = match self
            .claim_endpoint(project_id, row.id, &formatted, true, now)
            .await
        {
            Ok(claim) => claim,
            Err(error) => {
                if created_here {
                    self.delete_orphan(project_id, row.id).await;
                }
                return Err(error);
            }
        };
        if claim == Claim::OwnedByOther {
            if created_here {
                self.delete_orphan(project_id, row.id).await;
            }
            let Some(owner) = self.find_owner(project_id, &formatted).await? else {
                return Ok(None);
            };
            let owner_row = self.find_row(project_id, owner.database_server_id).await?;
            // The same sighting `findOrCreateByEndpoint` gives an owner it finds first.
            if let Some(owner_row) = &owner_row {
                if owner_row.is_retired_for(new.source, now) {
                    return Ok(None);
                }
                self.record_owner_sighting(owner_row, &system, new.source, now)
                    .await;
            }
            return Ok(owner_row.map(|owner_row| (owner_row, false)));
        }
        if created_here {
            self.write_created_feed(
                &row,
                &database_identifier,
                &formatted,
                new.source,
                collector,
            )
            .await;
            // And its project's label and owner rules, as `runCreatedSideEffects` applied them
            // to the row that won its endpoint.
            apply_rules_to_discovered_resource(
                self.pool,
                "DatabaseServer",
                &project_id.to_string(),
                &row.id.to_string(),
            )
            .await;
        } else {
            self.restore_if_auto_archived(&row).await;
        }
        Ok(Some((row, created_here)))
    }

    /// `deleteOrphanedDatabaseServer`: a row made here that lost its endpoint, removed before
    /// anybody saw it.
    pub async fn delete_orphan(&self, project_id: Uuid, id: Uuid) {
        if let Err(error) =
            sqlx::query(r#"DELETE FROM "DatabaseServer" WHERE _id = $1 AND "projectId" = $2"#)
                .bind(id)
                .bind(project_id)
                .execute(self.pool)
                .await
        {
            tracing::warn!(
                "DatabaseServerService: could not delete orphaned database {id}: {error}"
            );
        }
    }

    /// `writeDatabaseServerCreatedFeed` for a database discovery made
    /// (`describeCreationOrigin`): what found it, where, and what it is known by.
    async fn write_created_feed(
        &self,
        row: &DatabaseServerRow,
        database_identifier: &str,
        endpoint: &str,
        source: DiscoverySource,
        collector: Option<CollectorReport<'_>>,
    ) {
        let link = self.database_link(row.project_id, row.id).await;
        let (summary, explanation) = match source {
            DiscoverySource::ClientSpans => (
                format!(
                    "was created automatically: detected from application traces{}",
                    if endpoint.is_empty() {
                        String::new()
                    } else {
                        format!(" calling {endpoint}")
                    }
                ),
                "Instrumented applications sent database CLIENT spans (OpenTelemetry) that call this server, often enough in a 15-minute window, so OneUptime registered the server they call.".to_string(),
            ),
            DiscoverySource::Collector if collector.is_none() => (
                format!("was created automatically when its AI agent connected for {endpoint}"),
                "The AI agent of this database registered while the project did not have the database yet, so OneUptime added it.".to_string(),
            ),
            DiscoverySource::Collector => {
                let by_agent = collector.is_some_and(|report| report.by_database_agent);
                let reporter = if by_agent {
                    match collector.and_then(|report| clean_short_text(report.agent_version)) {
                        Some(version) => format!("the Database Agent {version}"),
                        None => "the Database Agent".to_string(),
                    }
                } else {
                    "an OpenTelemetry Collector database receiver".to_string()
                };
                (
                    format!(
                        "was created automatically: reported by {reporter}{}",
                        if endpoint.is_empty() {
                            String::new()
                        } else {
                            format!(", which sent engine metrics for {endpoint}")
                        }
                    ),
                    format!(
                        "{} sent engine metrics for a database this project did not have yet, so OneUptime registered it so the metrics had somewhere to land.",
                        if by_agent {
                            "The OneUptime Database Agent"
                        } else {
                            "An OpenTelemetry Collector with a database receiver"
                        }
                    ),
                )
            }
        };
        let info = FeedMarkdown::template(
            &["🤖 ", " ", "."],
            &[MarkdownArg::Markdown(&link), MarkdownArg::Text(&summary)],
        );
        let created_by = FeedMarkdown::as_markdown(
            "**Created by**: No user. OneUptime created this database on its own.",
        );
        let how = FeedMarkdown::template(
            &["**How it was created**: ", ""],
            &[MarkdownArg::Text(&explanation)],
        );
        let found_by = match (source, collector) {
            (DiscoverySource::Collector, None) => "AI agent",
            _ => source.label(),
        };
        let discovered_from = FeedMarkdown::template(
            &["**Discovered from**: ", ""],
            &[MarkdownArg::Text(found_by)],
        );
        let identifier_line = FeedMarkdown::template(
            &["**Database identifier**: `", "`"],
            &[MarkdownArg::Text(database_identifier)],
        );
        let more = FeedMarkdown::join(
            &[
                MarkdownArg::Markdown(&created_by),
                MarkdownArg::Markdown(&how),
                MarkdownArg::Markdown(&discovered_from),
                MarkdownArg::Markdown(&identifier_line),
            ],
            "\n\n",
        );
        create_feed_item(
            self.service,
            DATABASE_SERVER_FEED,
            FeedItem {
                record_id: row.id.to_string(),
                project_id: row.project_id.to_string(),
                event_type: "DatabaseServerCreated".to_string(),
                feed_info_in_markdown: info.into_string(),
                more_information_in_markdown: Some(more.into_string()),
                display_color: Some(GREEN_500.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_databases::endpoint::parse_endpoint;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use ou_model_hooks::resource_rules::testing::seed;
    use ou_model_hooks::DashboardUrl;
    use std::sync::Arc;

    #[test]
    fn a_short_text_is_trimmed_clamped_and_none_when_empty() {
        assert_eq!(clean_short_text(None), None);
        assert_eq!(clean_short_text(Some("   ")), None);
        assert_eq!(clean_short_text(Some(" 16.2 ")).as_deref(), Some("16.2"));
        assert_eq!(
            clean_short_text(Some(&"x".repeat(150))).map(|text| text.len()),
            Some(SHORT_TEXT_LENGTH)
        );
    }

    #[test]
    fn a_source_is_written_labelled_and_weighed_as_node_did() {
        assert_eq!(DiscoverySource::Collector.as_str(), "collector");
        assert_eq!(DiscoverySource::ClientSpans.as_str(), "client-spans");
        assert_eq!(
            DiscoverySource::Collector.label(),
            "OpenTelemetry Collector"
        );
        assert_eq!(DiscoverySource::ClientSpans.label(), "Application traces");
        assert_eq!(DiscoverySource::Collector.evidence(), Evidence::Collector);
        assert_eq!(
            DiscoverySource::ClientSpans.evidence(),
            Evidence::ClientSpans
        );
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_workload_s_row_is_retired_only_once_archived_and_its_workload_gone() {
        let now = at("2026-09-24T10:00:00Z");
        let row = DatabaseServerRow {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            name: None,
            db_system: Some("postgresql".to_string()),
            db_system_source: None,
            discovery_source: Some("client-spans".to_string()),
            server_address: None,
            server_port: None,
            kubernetes_namespace: None,
            workload_name: None,
            is_archived: true,
            auto_archived_at: Some(at("2026-09-20T10:00:00Z")),
            workload_identifier: Some("postgresql|kubernetes:prod/shop/statefulset/pg".to_string()),
            workload_last_seen_at: Some(at("2026-09-20T10:00:00Z")),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        };
        assert!(row.is_workload_gone(now));
        assert!(row.is_retired_for(DiscoverySource::ClientSpans, now));
        // A collector's report brings it back all the same.
        assert!(!row.is_retired_for(DiscoverySource::Collector, now));
        let fresh = DatabaseServerRow {
            workload_last_seen_at: Some(at("2026-09-24T09:30:00Z")),
            ..row.clone()
        };
        assert!(!fresh.is_retired_for(DiscoverySource::ClientSpans, now));
        let endpoint_row = DatabaseServerRow {
            workload_identifier: None,
            ..row.clone()
        };
        assert!(!endpoint_row.is_retired_for(DiscoverySource::ClientSpans, now));
        let by_a_person = DatabaseServerRow {
            auto_archived_at: None,
            ..row
        };
        assert!(!by_a_person.is_retired_for(DiscoverySource::ClientSpans, now));
    }

    #[tokio::test]
    async fn database_server_writes_create_claim_engine_upgrade_and_restore_on_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        seed(
            &pool,
            &project_id.to_string(),
            "Project",
            serde_json::json!({ "_id": project_id, "name": "DBs", "slug": "dbs" }),
        )
        .await?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let dashboard = DashboardUrl::default();
        let writes = DatabaseServerWrites {
            pool: &pool,
            service: &service,
            dashboard: &dashboard,
        };
        assert!(format!("{writes:?}").contains("DatabaseServerWrites"));
        let now = Utc::now();

        let Some(ep) = parse_endpoint("pg.prod.example.com:5432", "postgresql", None, None) else {
            return Err("expected valid endpoint".into());
        };
        let local_ep = ou_databases::endpoint::DatabaseEndpoint {
            host: "127.0.0.1".to_string(),
            port: Some(5432),
            kubernetes_cluster_name: None,
        };

        // Empty system or non-global endpoint -> None.
        assert!(writes
            .create_row(
                project_id,
                NewDatabaseServer {
                    system: "",
                    endpoint: &ep,
                    display_name: None,
                    source: DiscoverySource::ClientSpans,
                    collector: None,
                },
                now,
            )
            .await?
            .is_none());
        assert!(writes
            .create_row(
                project_id,
                NewDatabaseServer {
                    system: "postgresql",
                    endpoint: &local_ep,
                    display_name: None,
                    source: DiscoverySource::ClientSpans,
                    collector: None,
                },
                now,
            )
            .await?
            .is_none());

        // Create via Collector (Database Agent with version).
        let created = writes
            .create_row(
                project_id,
                NewDatabaseServer {
                    system: "mysql",
                    endpoint: &ep,
                    display_name: None,
                    source: DiscoverySource::Collector,
                    collector: Some(CollectorReport {
                        by_database_agent: true,
                        agent_version: Some("1.4.0"),
                        db_version: Some("8.0.36"),
                    }),
                },
                now,
            )
            .await?;
        let Some((row, was_created)) = created else {
            return Err("expected created DatabaseServer".into());
        };
        assert!(was_created);

        // Claiming again returns AlreadyOwnedByThis; another server gets OwnedByOther.
        assert_eq!(
            writes
                .claim_endpoint(project_id, row.id, &ep.format(), true, now)
                .await?,
            Claim::AlreadyOwnedByThis
        );
        assert_eq!(
            writes
                .claim_endpoint(project_id, Uuid::new_v4(), &ep.format(), false, now)
                .await?,
            Claim::OwnedByOther
        );

        // Mark endpoint matched: workload skipped, fresh skipped, stale updated.
        if let Some(owner) = writes.find_owner(project_id, &ep.format()).await? {
            writes
                .mark_endpoint_matched(
                    &EndpointOwner {
                        source: Some("workload".to_string()),
                        ..owner.clone()
                    },
                    now,
                )
                .await;
            writes
                .mark_endpoint_matched(&owner, now + ChronoDuration::hours(2))
                .await;
        }

        // Auto-archive and then re-discover via same identifier -> restores automatically!
        sqlx::query(
            r#"UPDATE "DatabaseServer" SET "isArchived" = true, "autoArchivedAt" = $2 WHERE _id = $1"#,
        )
        .bind(row.id)
        .bind(now - ChronoDuration::days(1))
        .execute(&pool)
        .await?;

        let found_again = writes
            .create_row(
                project_id,
                NewDatabaseServer {
                    system: "mysql",
                    endpoint: &ep,
                    display_name: None,
                    source: DiscoverySource::Collector,
                    collector: None,
                },
                now,
            )
            .await?;
        assert_eq!(
            found_again.as_ref().map(|(r, c)| (r.id, *c)),
            Some((row.id, false))
        );

        // Creating under a different engine family for the same endpoint loses the endpoint,
        // deletes its orphan, and returns the existing owner!
        let raced = writes
            .create_row(
                project_id,
                NewDatabaseServer {
                    system: "mariadb",
                    endpoint: &ep,
                    display_name: None,
                    source: DiscoverySource::Collector,
                    collector: None,
                },
                now,
            )
            .await?;
        assert_eq!(
            raced.as_ref().map(|(r, c)| (r.id, *c)),
            Some((row.id, false))
        );

        // find_owner_row hits existing owner + upgrades engine evidence (mariadb > mysql).
        let via_owner = writes
            .find_owner_row(
                project_id,
                &ep.format(),
                "mariadb",
                DiscoverySource::Collector,
                now,
            )
            .await?;
        assert_eq!(via_owner.map(|r| r.id), Some(row.id));

        // Missing endpoint returns None; client-spans creation exercises client-spans feed text.
        assert!(writes
            .find_owner_row(
                project_id,
                "missing.internal:5432",
                "postgresql",
                DiscoverySource::ClientSpans,
                now,
            )
            .await?
            .is_none());
        if let Some(ep2) = parse_endpoint("pg2.prod.example.com:5432", "postgresql", None, None) {
            let res2 = writes
                .create_row(
                    project_id,
                    NewDatabaseServer {
                        system: "postgresql",
                        endpoint: &ep2,
                        display_name: Some("Orders DB"),
                        source: DiscoverySource::ClientSpans,
                        collector: None,
                    },
                    now,
                )
                .await?;
            assert!(res2.as_ref().is_some_and(|(_, created)| *created));
            if let Some((orphan_row, _)) = res2 {
                writes.delete_orphan(project_id, orphan_row.id).await;
                assert!(writes.find_row(project_id, orphan_row.id).await?.is_none());
            }
        }

        let _ = Arc::new(service);
        Ok(())
    }
}

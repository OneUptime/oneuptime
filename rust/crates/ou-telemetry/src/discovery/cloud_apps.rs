//! What runs in an App Platforms environment, kept from its telemetry (Node's
//! `CloudAppService`, `CloudAppRevisionService` and `CloudResourceInstanceService`): the
//! environment's apps, each with the revisions it ran, and their instances.
//!
//! A revision an app never ran is a deploy; an older one that outlives the current one is
//! a rollback. Each is told of once, as a change of the project and a line in the
//! environment's feed ([`CloudAppChange`]).

use super::cloud_app_resource::{link_platform_resources, platform_resource_kind};
use super::cloud_platform::{
    is_trackable_version, managed_platform, provider_label, CloudAppIdentity, CloudEnvironment,
};
use crate::inventory::container_host::{parse_id, InventoryWriteError};
use crate::inventory::snapshot::{int8, numeric};
use crate::inventory::{long_text, short_text};
use crate::service_resolution::TelemetryPillar;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::change_events::{change_event_attr, ParsedChangeEventEntry};
use ou_markdown::escape::FeedMarkdown;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// `CLOUD_APP_REVISION_LIVE_MINUTES`: a revision heard of within this long still runs, so
/// another one beside it is a rollout under way, not a rollback.
const REVISION_LIVE_MINUTES: i64 = 15;

/// `MAX_NEW_CLOUD_APP_REVISIONS_PER_HOUR`: an app that names a new revision more often than
/// this names something else.
const MAX_NEW_REVISIONS_PER_HOUR: i64 = 12;

/// The column that says when an app last sent a signal; none for profiles.
fn signal_column(signal: TelemetryPillar) -> Option<&'static str> {
    match signal {
        TelemetryPillar::Traces => Some("tracesLastReceivedAt"),
        TelemetryPillar::Logs => Some("logsLastReceivedAt"),
        TelemetryPillar::Metrics => Some("metricsLastReceivedAt"),
        _ => None,
    }
}

/// An app of an environment, as a batch of its telemetry names it.
#[derive(Debug, Clone, Copy)]
pub struct AppSighting<'a> {
    /// The project's row id.
    pub project_id: &'a str,
    /// The environment's row id.
    pub environment_id: &'a str,
    /// The environment.
    pub environment: &'a CloudEnvironment,
    /// The app.
    pub app: &'a CloudAppIdentity,
    /// What the batch holds.
    pub signal: TelemetryPillar,
}

/// `CloudAppService.findAppId`.
pub async fn find_app(
    pool: &PgPool,
    sighting: &AppSighting<'_>,
) -> Result<Option<Uuid>, InventoryWriteError> {
    Ok(sqlx::query_scalar(
        r#"SELECT "_id" FROM "CloudApp"
           WHERE "projectId" = $1 AND "cloudResourceId" = $2 AND "appKey" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(parse_id(sighting.project_id)?)
    .bind(parse_id(sighting.environment_id)?)
    .bind(&sighting.app.app_key)
    .fetch_optional(pool)
    .await?)
}

/// `CloudAppService.recordApp`: the app's row, found by its key or made, seen now and
/// sending `signal`. An app that is new, or that names another resource of its platform, is
/// tied to the resource the cloud lists it as.
pub async fn record_app(
    pool: &PgPool,
    sighting: &AppSighting<'_>,
    now: DateTime<Utc>,
) -> Result<Uuid, InventoryWriteError> {
    let project_id = parse_id(sighting.project_id)?;
    let app = sighting.app;
    let signal = signal_column(sighting.signal);
    let signal_at = |column: &str| (signal == Some(column)).then_some(now);
    // One statement: two processes that see a new app at once make one row.
    let row = sqlx::query(
        r#"WITH "before" AS (
             SELECT "providerResourceId" FROM "CloudApp"
             WHERE "projectId" = $1 AND "cloudResourceId" = $2 AND "appKey" = $3
               AND "deletedAt" IS NULL
           )
           INSERT INTO "CloudApp" AS a
             ("projectId", "cloudResourceId", "appKey", "name", "groupName", "cloudPlatform",
              "telemetryAttributes", "serviceName", "image", "revisionAttribute",
              "providerResourceId", "lastSeenAt", "tracesLastReceivedAt", "logsLastReceivedAt",
              "metricsLastReceivedAt", "version", "createdByActorType")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, 1, 'System')
           ON CONFLICT ("projectId", "cloudResourceId", "appKey") DO UPDATE SET
             "lastSeenAt" = EXCLUDED."lastSeenAt",
             "cloudPlatform" = EXCLUDED."cloudPlatform",
             "telemetryAttributes" = EXCLUDED."telemetryAttributes",
             "serviceName" = COALESCE(EXCLUDED."serviceName", a."serviceName"),
             "image" = COALESCE(EXCLUDED."image", a."image"),
             "revisionAttribute" = COALESCE(EXCLUDED."revisionAttribute", a."revisionAttribute"),
             "providerResourceId" = COALESCE(EXCLUDED."providerResourceId", a."providerResourceId"),
             "tracesLastReceivedAt" = COALESCE(EXCLUDED."tracesLastReceivedAt", a."tracesLastReceivedAt"),
             "logsLastReceivedAt" = COALESCE(EXCLUDED."logsLastReceivedAt", a."logsLastReceivedAt"),
             "metricsLastReceivedAt" = COALESCE(EXCLUDED."metricsLastReceivedAt", a."metricsLastReceivedAt"),
             "deletedAt" = NULL,
             "updatedAt" = now(),
             "version" = a."version" + 1
           RETURNING a."_id",
             (xmax = 0) AS "isNew",
             (SELECT "providerResourceId" FROM "before") AS "resourceBefore""#,
    )
    .bind(project_id)
    .bind(parse_id(sighting.environment_id)?)
    .bind(&app.app_key)
    .bind(&app.name)
    .bind(app.group_name.as_deref())
    .bind(sighting.environment.platform.platform)
    .bind(Value::Object(app.telemetry_attributes.clone()))
    .bind(app.service_name.as_deref())
    .bind(app.image.as_deref())
    .bind(app.revision_attribute)
    .bind(app.provider_resource_id.as_deref())
    .bind(now)
    .bind(signal_at("tracesLastReceivedAt"))
    .bind(signal_at("logsLastReceivedAt"))
    .bind(signal_at("metricsLastReceivedAt"))
    .fetch_one(pool)
    .await?;
    let app_id: Uuid = row.try_get("_id")?;
    let resource_before: Option<String> = row.try_get("resourceBefore")?;
    let names_another = app.provider_resource_id.as_ref().is_some_and(|id| {
        !resource_before
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case(id.trim())
    });
    if (row.try_get::<bool, _>("isNew")? || names_another)
        && platform_resource_kind(sighting.environment.platform.platform).is_some()
    {
        if let Err(err) = link_platform_resources(pool, project_id, Some(&[app_id])).await {
            tracing::error!(
                "CloudApp: could not tie the apps of project {project_id} to the cloud resources they run as: {err}"
            );
        }
    }
    Ok(app_id)
}

/// Whether an app went to a revision it never ran, or back to one it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// `deployed`.
    Deployed,
    /// `rolled-back`.
    RolledBack,
}

/// An app that runs another revision (`CloudAppRevisionChange`, with its
/// `CloudAppChangeSubject`).
#[derive(Debug, Clone, PartialEq)]
pub struct CloudAppChange {
    /// The app's row id.
    pub app_id: Uuid,
    /// The app's name.
    pub app_name: String,
    /// What tells it from another of its name.
    pub group_name: Option<String>,
    /// The environment's row id.
    pub environment_id: Uuid,
    /// The environment.
    pub environment: CloudEnvironment,
    /// The version its telemetry says.
    pub service_version: Option<String>,
    /// Deployed or rolled back.
    pub kind: ChangeKind,
    /// The revision it runs now.
    pub revision: String,
    /// The one it ran.
    pub previous_revision: String,
    /// When.
    pub time: DateTime<Utc>,
}

/// `CloudAppRevisionService.recordRevision`: the app was heard running a revision. What
/// changed, when that is not the one it ran.
pub async fn record_revision(
    pool: &PgPool,
    sighting: &AppSighting<'_>,
    app_id: Uuid,
    revision: &str,
    now: DateTime<Utc>,
) -> Result<Option<CloudAppChange>, InventoryWriteError> {
    let project_id = parse_id(sighting.project_id)?;
    let environment_id = parse_id(sighting.environment_id)?;
    let app = sighting.app;
    let current: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "currentRevision" FROM "CloudApp" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(app_id)
    .fetch_optional(pool)
    .await?;
    let Some(current) = current else {
        return Ok(None);
    };
    let current = current
        .map(|revision| revision.trim().to_string())
        .filter(|revision| !revision.is_empty());
    let change = |kind: ChangeKind, previous: &str, time: DateTime<Utc>| CloudAppChange {
        app_id,
        app_name: app.name.clone(),
        group_name: app.group_name.clone(),
        environment_id,
        environment: sighting.environment.clone(),
        service_version: app.service_version.clone(),
        kind,
        revision: revision.to_string(),
        previous_revision: previous.to_string(),
        time,
    };

    let first_seen_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"UPDATE "CloudAppRevision" SET "lastSeenAt" = $4,
             "serviceVersion" = COALESCE($5, "serviceVersion"), "image" = COALESCE($6, "image"),
             "updatedAt" = now(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "cloudAppId" = $2 AND "revision" = $3 AND "deletedAt" IS NULL
           RETURNING "firstSeenAt""#,
    )
    .bind(project_id)
    .bind(app_id)
    .bind(revision)
    .bind(now)
    .bind(app.service_version.as_deref())
    .bind(app.image.as_deref())
    .fetch_optional(pool)
    .await?;

    let Some(first_seen_at) = first_seen_at else {
        let recent: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "CloudAppRevision"
               WHERE "cloudAppId" = $1 AND "firstSeenAt" > $2 AND "deletedAt" IS NULL"#,
        )
        .bind(app_id)
        .bind(now - Duration::hours(1))
        .fetch_one(pool)
        .await?;
        if recent >= MAX_NEW_REVISIONS_PER_HOUR {
            return Ok(None);
        }
        let created = sqlx::query(
            r#"INSERT INTO "CloudAppRevision"
                 ("projectId", "cloudResourceId", "cloudAppId", "revision", "previousRevision",
                  "firstSeenAt", "lastSeenAt", "serviceVersion", "image", "version",
                  "createdByActorType")
               VALUES ($1, $2, $3, $4, $5, $6, $6, $7, $8, 1, 'System')
               ON CONFLICT DO NOTHING"#,
        )
        .bind(project_id)
        .bind(environment_id)
        .bind(app_id)
        .bind(revision)
        .bind(current.as_deref())
        .bind(now)
        .bind(app.service_version.as_deref())
        .bind(app.image.as_deref())
        .execute(pool)
        .await?;
        // Another process made the row first: it tells of the deploy.
        if created.rows_affected() == 0 {
            return Ok(None);
        }
        set_current_revision(pool, app_id, revision, now, current.as_deref()).await?;
        // The first revision an app is heard running is not a deploy of it.
        return Ok(current.map(|previous| change(ChangeKind::Deployed, &previous, now)));
    };

    let Some(current) = current else {
        set_current_revision(pool, app_id, revision, first_seen_at, None).await?;
        return Ok(None);
    };
    if current == revision {
        return Ok(None);
    }
    // `checkWentBack`: another revision it ran is heard of. While the current one still is
    // too, both run beside each other.
    let seen = sqlx::query(
        r#"SELECT "firstSeenAt", "lastSeenAt" FROM "CloudAppRevision"
           WHERE "projectId" = $1 AND "cloudAppId" = $2 AND "revision" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(app_id)
    .bind(&current)
    .fetch_optional(pool)
    .await?;
    let (current_first_seen, current_last_seen): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
        match &seen {
            Some(row) => (
                Some(row.try_get("firstSeenAt")?),
                Some(row.try_get("lastSeenAt")?),
            ),
            None => (None, None),
        };
    if current_last_seen.is_some_and(|at| at > now - Duration::minutes(REVISION_LIVE_MINUTES)) {
        return Ok(None);
    }
    let time = current_last_seen.unwrap_or(now);
    set_current_revision(pool, app_id, revision, time, Some(&current)).await?;
    let is_older = current_first_seen.is_none_or(|current| first_seen_at < current);
    let kind = if is_older {
        ChangeKind::RolledBack
    } else {
        ChangeKind::Deployed
    };
    Ok(Some(change(kind, &current, time)))
}

/// `setCurrentRevision`.
async fn set_current_revision(
    pool: &PgPool,
    app_id: Uuid,
    revision: &str,
    since: DateTime<Utc>,
    previous: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "CloudApp" SET "currentRevision" = $2, "currentRevisionSince" = $3,
             "previousRevision" = COALESCE($4, "previousRevision"),
             "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(app_id)
    .bind(revision)
    .bind(since)
    .bind(previous.filter(|previous| *previous != revision))
    .execute(pool)
    .await?;
    Ok(())
}

/// What a batch says of a running instance.
#[derive(Debug, Clone, Copy, Default)]
pub struct InstanceSighting<'a> {
    /// The app it runs.
    pub app_id: Option<Uuid>,
    /// The revision it runs.
    pub revision: Option<&'a str>,
    /// `latestCpuPercent`.
    pub cpu_percent: Option<f64>,
    /// `latestMemoryBytes`.
    pub memory_bytes: Option<f64>,
}

/// `CloudResourceInstanceService.recordInstance`: the instance's row, seen now, with what
/// the batch says of it; what it does not say stays.
pub async fn record_instance(
    pool: &PgPool,
    project_id: &str,
    environment_id: &str,
    instance_name: &str,
    sighting: &InstanceSighting<'_>,
) -> Result<(), InventoryWriteError> {
    sqlx::query(
        r#"INSERT INTO "CloudResourceInstance" AS i
             ("projectId", "cloudResourceId", "instanceName", "lastSeenAt", "cloudAppId",
              "revision", "latestCpuPercent", "latestMemoryBytes", "version",
              "createdByActorType")
           VALUES ($1, $2, $3, now(), $4, $5, $6::numeric, $7, 1, 'System')
           ON CONFLICT ("projectId", "cloudResourceId", "instanceName") DO UPDATE SET
             "lastSeenAt" = EXCLUDED."lastSeenAt",
             "cloudAppId" = COALESCE(EXCLUDED."cloudAppId", i."cloudAppId"),
             "revision" = COALESCE(EXCLUDED."revision", i."revision"),
             "latestCpuPercent" = COALESCE(EXCLUDED."latestCpuPercent", i."latestCpuPercent"),
             "latestMemoryBytes" = COALESCE(EXCLUDED."latestMemoryBytes", i."latestMemoryBytes"),
             "updatedAt" = now(),
             "version" = i."version" + 1"#,
    )
    .bind(parse_id(project_id)?)
    .bind(parse_id(environment_id)?)
    .bind(short_text(instance_name))
    .bind(sighting.app_id)
    .bind(sighting.revision.map(short_text))
    .bind(numeric(sighting.cpu_percent))
    .bind(int8(sighting.memory_bytes))
    .execute(pool)
    .await?;
    Ok(())
}

// --- telling of a change ---

/// `getShortCloudAppRevision`: a revision named after its app, without the app's name.
fn short_revision<'a>(revision: &'a str, app_name: &str) -> &'a str {
    ["--", "-"]
        .iter()
        .find_map(|separator| {
            revision
                .strip_prefix(app_name)?
                .strip_prefix(separator)
                .filter(|rest| !rest.is_empty() && !app_name.is_empty())
        })
        .unwrap_or(revision)
}

impl CloudAppChange {
    /// `getCloudAppDisplayName`.
    fn app(&self) -> String {
        let name = if self.app_name.is_empty() {
            "app"
        } else {
            &self.app_name
        };
        match self.group_name.as_deref() {
            Some(group) if !group.is_empty() => format!("{group}/{name}"),
            _ => name.to_string(),
        }
    }

    /// `describeWhere`: "AWS ECS / Fargate (us-east-1, account 123456789012)".
    fn place(&self) -> String {
        let environment = &self.environment;
        let platform = managed_platform(environment.platform.platform).map_or_else(
            || provider_label(&environment.provider),
            |platform| platform.product_name,
        );
        let mut places = Vec::new();
        places.extend(environment.region.clone());
        places.extend(
            environment
                .account_id
                .as_ref()
                .map(|account| format!("account {account}")),
        );
        if places.is_empty() {
            platform.to_string()
        } else {
            format!("{platform} ({})", places.join(", "))
        }
    }

    /// `buildCloudAppChangeEntry`: the change, as the project's list of changes shows it.
    pub fn entry(&self) -> ParsedChangeEventEntry {
        let app = self.app();
        let place = self.place();
        let revision = short_revision(&self.revision, &self.app_name);
        let previous = short_revision(&self.previous_revision, &self.app_name);
        let environment = &self.environment;
        let mut attributes: BTreeMap<String, String> = [
            (change_event_attr::SOURCE, "app-platform".to_string()),
            ("oneuptime.app_platform.app", app.clone()),
            ("oneuptime.app_platform.app_id", self.app_id.to_string()),
            ("oneuptime.app_platform.revision", self.revision.clone()),
            (
                "oneuptime.change.previous_revision",
                self.previous_revision.clone(),
            ),
            ("oneuptime.resource.type", "CloudResource".to_string()),
            ("oneuptime.resource.id", self.environment_id.to_string()),
            ("cloud.platform", environment.platform.platform.to_string()),
            ("cloud.provider", environment.provider.clone()),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        for (key, value) in [
            ("cloud.account.id", &environment.account_id),
            ("cloud.region", &environment.region),
        ] {
            if let Some(value) = value {
                attributes.insert(key.to_string(), value.clone());
            }
        }
        if let Some(version) = self
            .service_version
            .as_deref()
            .filter(|version| is_trackable_version(version))
        {
            attributes.insert(
                change_event_attr::SERVICE_VERSION.to_string(),
                version.trim().to_string(),
            );
        }
        let (event_type, title, description) = match self.kind {
            ChangeKind::RolledBack => (
                "rollback",
                format!("Rolled back {app} to revision {revision}"),
                format!("{app} on {place} went back to revision {revision}: revision {previous} stopped reporting while {revision} kept running. OneUptime recorded this from the app's telemetry."),
            ),
            ChangeKind::Deployed => (
                "deployment",
                format!("Deployed {app} revision {revision}"),
                format!("{app} on {place} started running revision {revision}; it ran {previous} before. OneUptime recorded this from the app's telemetry."),
            ),
        };
        ParsedChangeEventEntry {
            time: Some(self.time),
            event_type: event_type.to_string(),
            title,
            description,
            attributes,
        }
    }

    /// `buildCloudAppChangeFeedMarkdown`: the line in the environment's feed.
    fn feed_line(&self, app_link: &str) -> String {
        let app = self.app();
        let revision = short_revision(&self.revision, &self.app_name);
        let previous = short_revision(&self.previous_revision, &self.app_name);
        let line = FeedMarkdown::builder();
        match self.kind {
            ChangeKind::RolledBack => line
                .lit("↩️ Rolled back [")
                .text(&app)
                .lit("](")
                .text(app_link)
                .lit(") to revision **")
                .text(revision)
                .lit("**: revision **")
                .text(previous)
                .lit("** stopped reporting."),
            ChangeKind::Deployed => line
                .lit("🚀 Deployed [")
                .text(&app)
                .lit("](")
                .text(app_link)
                .lit("): revision **")
                .text(revision)
                .lit("** replaced **")
                .text(previous)
                .lit("**."),
        }
        .build()
        .into_string()
    }

    /// `writeFeedItem`: the line, written in the environment's feed.
    pub async fn write_feed_line(
        &self,
        pool: &PgPool,
        project_id: &str,
        dashboard_url: &str,
    ) -> Result<(), InventoryWriteError> {
        let app_link = format!(
            "{}/{project_id}/app-platforms/{}/apps/{}",
            dashboard_url.trim_end_matches('/'),
            self.environment_id,
            self.app_id
        );
        let (event_type, color) = match self.kind {
            ChangeKind::RolledBack => ("AppRolledBack", "#f59e0b"),
            ChangeKind::Deployed => ("AppDeployed", "#6366f1"),
        };
        sqlx::query(
            r#"INSERT INTO "CloudResourceFeed"
                 ("projectId", "cloudResourceId", "feedInfoInMarkdown",
                  "cloudResourceFeedEventType", "displayColor", "postedAt", "version",
                  "createdByActorType")
               VALUES ($1, $2, $3, $4, $5, $6, 1, 'System')"#,
        )
        .bind(parse_id(project_id)?)
        .bind(self.environment_id)
        .bind(self.feed_line(&app_link))
        .bind(event_type)
        .bind(color)
        .bind(self.time)
        .execute(pool)
        .await?;
        Ok(())
    }
}

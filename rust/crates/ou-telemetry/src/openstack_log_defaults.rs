//! What a project's OpenStack logs cost, and keep, before anyone has set anything (Node's
//! `OpenStackLogDefaults`).
//!
//! A cloud's services write a great deal nobody reads: DEBUG lines, a load balancer's check of
//! each API every few seconds, and the notifications that only say nothing changed. These are
//! the project's own drop filters, added the first time its OpenStack logs arrive, so they are
//! seen on the Logs settings page, counted, and one toggle away from off. Turned off there, they
//! stay off, and so does one deleted: only a project holding none of a kind gets that kind. What
//! says they were added is in the cache, which a restart can empty, and a filter someone took
//! away coming back would silently drop what they chose to keep.
//!
//! Each one reads what the OpenStack log stamp wrote, so it can only ever match a record of a
//! cloud. As made here, each keeps the lines Security Events reads, in a project where it reads
//! them ([`crate::pipelines::is_openstack_default_drop_filter`]).
//!
//! The scrub rules cover what the ingest's own OpenStack scrub cannot reach: a line from a pod
//! with no `openstack.cloud.name` on it. Scrub rules run over a project's every log, so these
//! only match shapes that are a secret whatever wrote them.

use crate::inventory::heartbeat;
use crate::server_cache::server_cache;
use crate::telemetry_config::{TelemetryConfigKind, TelemetryConfigVersions};
use crate::ttl_cache::SystemClock;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What every default's name starts with (`OPENSTACK_DEFAULTS_NAME_PREFIX`).
pub const OPENSTACK_DEFAULTS_NAME_PREFIX: &str = "OpenStack: ";

/// One of the default drop filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenStackDefaultDropFilter {
    /// Its name.
    pub name: &'static str,
    /// What it says of itself on the Logs settings page.
    pub description: &'static str,
    /// What it drops.
    pub filter_query: &'static str,
}

/// The default drop filters, in the order they are added (`OPENSTACK_DEFAULT_DROP_FILTERS`).
pub const OPENSTACK_DEFAULT_DROP_FILTERS: [OpenStackDefaultDropFilter; 3] = [
    OpenStackDefaultDropFilter {
        name: "OpenStack: DEBUG lines",
        description: "OpenStack services' DEBUG lines. On a cloud with debug = True these are most of what it writes, and they are where its secrets have leaked. It keeps the lines Security Events reads. Turn this off while you debug a service.",
        filter_query: "openstack.log.level = 'DEBUG'",
    },
    OpenStackDefaultDropFilter {
        name: "OpenStack: health checks",
        description: "A load balancer asking each API for / or /healthcheck, which is one line every few seconds per API per controller. It keeps the lines Security Events reads.",
        filter_query: "openstack.log.noise = 'health-check'",
    },
    OpenStackDefaultDropFilter {
        name: "OpenStack: routine notifications",
        description: "Notifications that only say nothing changed: Nova's metrics.update, and every *.exists and *.usage. It keeps the lines Security Events reads. Turn this off to keep every notification.",
        filter_query: "openstack.event.importance = 'routine'",
    },
];

/// One of the default scrub rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenStackDefaultScrubRule {
    /// Its name.
    pub name: &'static str,
    /// What it says of itself on the Logs settings page.
    pub description: &'static str,
    /// What it hides.
    pub custom_regex: &'static str,
}

/// The default scrub rules, in the order they are added (`OPENSTACK_DEFAULT_SCRUB_RULES`).
pub const OPENSTACK_DEFAULT_SCRUB_RULES: [OpenStackDefaultScrubRule; 4] = [
    OpenStackDefaultScrubRule {
        name: "OpenStack: Fernet tokens",
        description: "A Keystone Fernet token, which is a login for as long as it lasts, wherever it appears in a log.",
        custom_regex: "gAAAA[A-Za-z0-9_=-]{32,}",
    },
    OpenStackDefaultScrubRule {
        name: "OpenStack: auth token headers",
        description: "The value of an X-Auth-Token, X-Subject-Token or X-Service-Token header, as a service's debug log writes a request.",
        custom_regex: r#"(?<=[Xx]-(?:[Aa]uth|[Ss]ubject|[Ss]ervice|[Ss]torage)-[Tt]oken['"]?\s*[:=]\s*['"]?)[^\s'",}]+"#,
    },
    OpenStackDefaultScrubRule {
        name: "OpenStack: passwords in URLs",
        description: "The password in a message bus's or a database's address, as a service writes its transport_url or connection.",
        custom_regex: r"(?<=(?:rabbit|amqp|kombu|mysql|mysql\+pymysql|postgresql|postgresql\+psycopg2)://[^:@/\s]{1,256}:)[^@/\s]{1,1024}(?=@)",
    },
    OpenStackDefaultScrubRule {
        name: "OpenStack: passwords in requests",
        description: "A password or an admin password in what a service's debug log writes of a request.",
        custom_regex: r#"(?<=['"](?:password|adminPass|admin_pass|admin_password|new_password|original_password)['"]\s*:\s*['"])[^'"]{1,1024}"#,
    },
];

/// The namespace of what says a project was given its defaults
/// (`openstack-log-defaults-<projectId>`). It has to outlive the server: whoever deleted the
/// defaults would get them back.
pub const CACHE_NAMESPACE: &str = "openstack-log-defaults";

/// Until the cache is flushed: a project with these never needs asking again.
const REMEMBERED_FOR: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// The cache key that says `project_id` was given its defaults.
pub fn remembered_key(project_id: &str) -> String {
    format!("{CACHE_NAMESPACE}-{project_id}")
}

/// Gives `project_id` its OpenStack defaults the first time its OpenStack logs arrive
/// (`OpenStackLogDefaults.ensureForProject`): one read of the cache per batch once they are
/// there. Each kind is added only to a project holding none of it. Never fails: the logs matter
/// more, and a failure is said in the log and tried again with the next batch.
pub async fn ensure_for_project(pool: &PgPool, project_id: &str) {
    let Ok(project) = Uuid::parse_str(project_id.trim()) else {
        return;
    };
    let key = remembered_key(project_id.trim());
    // Without the cache every batch asks the database, which answers what it holds.
    if heartbeat::claim_once(&key, REMEMBERED_FOR).await == Some(false) {
        return;
    }
    let added = add_drop_filters(pool, project).await;
    let added = match added {
        Ok(drop_filters) => add_scrub_rules(pool, project)
            .await
            .map(|scrub_rules| (drop_filters, scrub_rules)),
        Err(error) => Err(error),
    };
    match added {
        Ok((drop_filters, scrub_rules)) => {
            // Every server's ingest reads the project's filters and rules again.
            let versions = config_versions();
            let projects = [project.to_string()];
            if drop_filters {
                versions
                    .changed(TelemetryConfigKind::LogDropFilters, &projects)
                    .await;
            }
            if scrub_rules {
                versions
                    .changed(TelemetryConfigKind::LogScrubRules, &projects)
                    .await;
            }
        }
        Err(error) => {
            // Asked again with the next batch, rather than left without them for ten years.
            heartbeat::release_claims(&[&key]).await;
            tracing::warn!(
                "OpenStack's default log filters could not be added to project {project}: {error}"
            );
        }
    }
}

/// Where a change of a project's telemetry configuration is said: the cache every server reads,
/// and the channel that has them read it at once.
fn config_versions() -> TelemetryConfigVersions {
    TelemetryConfigVersions::new(
        Some(server_cache()),
        Some(server_cache()),
        Arc::new(SystemClock),
    )
}

/// Whether `table` of `project` holds a row named as a default is.
async fn holds_a_default(pool: &PgPool, table: &str, project: Uuid) -> Result<bool, sqlx::Error> {
    let sql = format!(
        r#"SELECT EXISTS (
             SELECT 1 FROM "{table}"
             WHERE "projectId" = $1 AND "deletedAt" IS NULL AND starts_with("name", $2)
           )"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(OPENSTACK_DEFAULTS_NAME_PREFIX)
        .fetch_one(pool)
        .await
}

/// The drop filters, after the project's own and in the order listed, as a filter created
/// without a number is put at the end of the list. Whether they were added.
async fn add_drop_filters(pool: &PgPool, project: Uuid) -> Result<bool, sqlx::Error> {
    if holds_a_default(pool, "LogDropFilter", project).await? {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    for filter in OPENSTACK_DEFAULT_DROP_FILTERS {
        sqlx::query(
            r#"INSERT INTO "LogDropFilter"
                 ("_id", "version", "projectId", "name", "description", "filterQuery", "action",
                  "isEnabled", "sortOrder", "createdByActorType")
               SELECT $1, 1, $2, $3, $4, $5, 'drop', TRUE, COALESCE(MAX("sortOrder"), 0) + 1,
                      'System'
               FROM "LogDropFilter" WHERE "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(filter.name)
        .bind(filter.description)
        .bind(filter.filter_query)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// The scrub rules, after the project's own and in the order listed, as the filters are.
/// Whether they were added.
async fn add_scrub_rules(pool: &PgPool, project: Uuid) -> Result<bool, sqlx::Error> {
    if holds_a_default(pool, "LogScrubRule", project).await? {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    for rule in OPENSTACK_DEFAULT_SCRUB_RULES {
        sqlx::query(
            r#"INSERT INTO "LogScrubRule"
                 ("_id", "version", "projectId", "name", "description", "patternType",
                  "customRegex", "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder",
                  "createdByActorType")
               SELECT $1, 1, $2, $3, $4, 'custom', $5, 'redact', 'both', TRUE,
                      COALESCE(MAX("sortOrder"), 0) + 1, 'System'
               FROM "LogScrubRule" WHERE "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(rule.name)
        .bind(rule.description)
        .bind(rule.custom_regex)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

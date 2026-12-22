//! App Platforms at a glance, counted on the server (Node's
//! `Server/Utils/AppPlatforms/AppPlatformsSummary.ts`, with the pure parts
//! of `Types/Cloud/AppPlatformsSummary.ts` and `CloudEnvironmentStatus.ts`,
//! #12437):
//!
//! ```text
//! POST /api/cloud-resource/app-platforms-summary
//! { "liveWindowMinutes": 15, "deploysWindowHours": 24 }
//! ```
//!
//! answers what the strip on App Platforms' Overview draws
//! (`CloudFleetSummary.tsx`): the project's environments, by whether they
//! report and by cloud, the instances heard from in the live window, the
//! environments' apps and how many of them run, and the deploys of the
//! deploys' window. Each table is counted as the caller may read it -
//! `PgService::count_by` and `count_by_group` with the caller's own props
//! (their project, their permissions, the labels they are kept to), the
//! queries the CRUD API takes - six counts side by side. A caller who may
//! not read one of the tables is refused, as Node's counts refused them:
//! never a strip with a guess in it.
//!
//! An app and a deploy are counted through the environment they run in
//! (`cloudResource: { isArchived: false, cloudResourceKind: "environment" }`,
//! which the query compiler joins), so an archived environment's apps are
//! left out as All Apps leaves them out. The instances are every instance of
//! the project heard from in the live window, as Node counted them.

use crate::shown_image_access::{build_pg_service, enrich_props_for_project};
use crate::state::CoreDomainState;
use crate::DomainError;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CountByGroupRow, DbError, InteractionProps, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// The live window a request that names none counts in: an instance or an
/// app runs while it was heard from in the last 15 minutes (the sweeper's
/// default, `CLOUD_INSTANCE_STALE_MINUTES`).
pub const APP_PLATFORMS_SUMMARY_LIVE_WINDOW_MINUTES: i64 = 15;

/// The deploys' window a request that names none counts in: the last day's.
pub const APP_PLATFORMS_SUMMARY_DEPLOYS_WINDOW_HOURS: i64 = 24;

/// The longest live window a request may name: a year.
pub const APP_PLATFORMS_SUMMARY_MAX_LIVE_WINDOW_MINUTES: i64 = 366 * 24 * 60;

/// The longest deploys' window a request may name: a year.
pub const APP_PLATFORMS_SUMMARY_MAX_DEPLOYS_WINDOW_HOURS: i64 = 366 * 24;

/// The clouds the strip counts environments on (`CloudProvider`'s values), each
/// answered, with none as 0.
pub const CLOUD_PROVIDERS: [&str; 3] = ["aws", "gcp", "azure"];

/// The environments' columns the grouped count groups them by.
pub const APP_PLATFORMS_ENVIRONMENT_GROUP_BY: [&str; 2] = ["cloudProvider", "otelCollectorStatus"];

/// What the database is not there for (a store without Postgres).
pub const SUMMARY_NEEDS_THE_DATABASE_MESSAGE: &str = "App Platforms' environments, apps and instances are kept in the database, which this server is not connected to.";

/// The largest whole number JavaScript holds exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// The windows a summary counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppPlatformsSummaryWindows {
    /// An instance or an app runs while it was heard from in this many minutes.
    pub live_window_minutes: i64,
    /// The deploys of this many hours are counted.
    pub deploys_window_hours: i64,
}

/// A window's value as JavaScript's `Number.isSafeInteger` takes it: a whole
/// number, written with a fraction of none or not.
fn as_safe_integer(value: &Value) -> Option<i64> {
    let Value::Number(number) = value else {
        return None;
    };
    let safe = -MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER;
    if let Some(whole) = number.as_i64() {
        return safe.contains(&whole).then_some(whole);
    }
    if number.is_u64() {
        return None;
    }
    let float = number.as_f64()?;
    // A whole f64 within the safe range converts exactly.
    (float.fract() == 0.0 && float.abs() <= MAX_SAFE_INTEGER as f64).then_some(float as i64)
}

/// One window of a request (Node's `readWindow`): its default when it is left
/// out, else a whole number from 1 to `max`, or the request is refused rather
/// than counted in a window it did not mean.
fn read_window(
    value: Option<&Value>,
    name: &str,
    unit: &str,
    fallback: i64,
    max: i64,
) -> Result<i64, DomainError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(fallback);
    };
    as_safe_integer(value)
        .filter(|whole| (1..=max).contains(whole))
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "{name} is a whole number of {unit} from 1 to {max}, such as {fallback}. Leave it out to count in the last {fallback}\u{00A0}{unit}."
            ))
        })
}

/// The windows a request asks for (Node's `readAppPlatformsSummaryWindows`).
pub fn read_app_platforms_summary_windows(
    body: &Map<String, Value>,
) -> Result<AppPlatformsSummaryWindows, DomainError> {
    Ok(AppPlatformsSummaryWindows {
        live_window_minutes: read_window(
            body.get("liveWindowMinutes"),
            "liveWindowMinutes",
            "minutes",
            APP_PLATFORMS_SUMMARY_LIVE_WINDOW_MINUTES,
            APP_PLATFORMS_SUMMARY_MAX_LIVE_WINDOW_MINUTES,
        )?,
        deploys_window_hours: read_window(
            body.get("deploysWindowHours"),
            "deploysWindowHours",
            "hours",
            APP_PLATFORMS_SUMMARY_DEPLOYS_WINDOW_HOURS,
            APP_PLATFORMS_SUMMARY_MAX_DEPLOYS_WINDOW_HOURS,
        )?,
    })
}

/// One cloud's environments of one status, as the grouped count answers them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPlatformsEnvironmentGroup {
    /// The cloud, as the column holds it.
    pub cloud_provider: Option<String>,
    /// Whether they report, as the column holds it.
    pub otel_collector_status: Option<String>,
    /// How many.
    pub count: u64,
}

/// The environments, those connected, and those on each cloud.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPlatformsEnvironmentCounts {
    /// Every environment.
    pub total: u64,
    /// Those whose collector reports.
    pub connected: u64,
    /// Those on each cloud of the strip.
    pub by_provider: BTreeMap<String, u64>,
}

/// The environments, those connected, and those on each of `providers`, from
/// the groups of the environments by cloud and by status (Node's
/// `countAppPlatformsEnvironmentGroups`): every group's environments counted
/// once in the total, a cloud named in no group as none, and a cloud not in
/// `providers` in the total alone.
pub fn count_app_platforms_environment_groups(
    groups: &[AppPlatformsEnvironmentGroup],
    providers: &[&str],
) -> AppPlatformsEnvironmentCounts {
    let mut by_provider: BTreeMap<String, u64> = providers
        .iter()
        .map(|provider| ((*provider).to_string(), 0))
        .collect();
    let mut total = 0;
    let mut connected = 0;
    for group in groups {
        total += group.count;
        if group.otel_collector_status.as_deref() == Some("connected") {
            connected += group.count;
        }
        if let Some(count) = group
            .cloud_provider
            .as_ref()
            .and_then(|provider| by_provider.get_mut(provider))
        {
            *count += group.count;
        }
    }
    AppPlatformsEnvironmentCounts {
        total,
        connected,
        by_provider,
    }
}

/// The environments' numbers as the strip draws them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPlatformsEnvironmentSummary {
    /// The project's environments, archived ones left out.
    pub environments: u64,
    /// Of them, those whose telemetry arrives (`otelCollectorStatus` "connected").
    pub connected: u64,
    /// Never heard from: not connected, and never seen.
    pub waiting: u64,
    /// Heard from once and quiet since: the rest.
    pub disconnected: u64,
    /// The environments on each cloud, with none as 0.
    pub by_provider: BTreeMap<String, u64>,
}

/// The environments' numbers as the strip draws them (Node's
/// `summarizeAppPlatformsEnvironments`). The waiting ones - never heard from,
/// which no column holds - are counted in a read of their own, beside the
/// others: they are never more than the environments not connected, and the
/// disconnected are the rest, so the three add up to the environments.
pub fn summarize_app_platforms_environments(
    counts: AppPlatformsEnvironmentCounts,
    waiting: u64,
) -> AppPlatformsEnvironmentSummary {
    let total = counts.total;
    let connected = counts.connected.min(total);
    let waiting = waiting.min(total - connected);
    AppPlatformsEnvironmentSummary {
        environments: total,
        connected,
        waiting,
        disconnected: total - connected - waiting,
        by_provider: counts.by_provider,
    }
}

/// What the strip draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPlatformsSummary {
    /// The windows it was counted in.
    pub windows: AppPlatformsSummaryWindows,
    /// The environments.
    pub environments: AppPlatformsEnvironmentSummary,
    /// The instances heard from in the live window.
    pub live_instances: u64,
    /// The environments' apps.
    pub apps: u64,
    /// Those of them heard from in the live window.
    pub running_apps: u64,
    /// The revisions that replaced another in the deploys' window.
    pub deploys: u64,
}

impl AppPlatformsSummary {
    /// The answer as the API sends it (Node's `appPlatformsSummaryToJSON`),
    /// with the keys `readAppPlatformsSummary` reads.
    pub fn to_json(&self) -> Value {
        json!({
            "liveWindowMinutes": self.windows.live_window_minutes,
            "deploysWindowHours": self.windows.deploys_window_hours,
            "environments": self.environments.environments,
            "connectedEnvironments": self.environments.connected,
            "waitingEnvironments": self.environments.waiting,
            "disconnectedEnvironments": self.environments.disconnected,
            "environmentsByProvider": self.environments.by_provider,
            "liveInstances": self.live_instances,
            "apps": self.apps,
            "runningApps": self.running_apps,
            "deploys": self.deploys,
        })
    }
}

/// The project's environments: archived ones and Cloud's resources left out.
fn environments_query() -> Map<String, Value> {
    let mut query = Map::new();
    query.insert("isArchived".to_string(), Value::Bool(false));
    query.insert(
        "cloudResourceKind".to_string(),
        Value::String("environment".to_string()),
    );
    query
}

/// The environments of `query`, with `more` on top.
fn environments_and(more: &[(&str, Value)]) -> Map<String, Value> {
    let mut query = environments_query();
    for (column, value) in more {
        query.insert((*column).to_string(), value.clone());
    }
    query
}

/// The environments never heard from (`CloudEnvironmentStatus.Waiting`): not
/// connected - none stored included - and never seen.
fn waiting_environments_query() -> Map<String, Value> {
    environments_and(&[
        (
            "otelCollectorStatus",
            json!({ "_type": "NotEqualOrNull", "value": "connected" }),
        ),
        ("lastSeenAt", json!({ "_type": "IsNull" })),
    ])
}

/// After `since`, as a query of a time column.
fn after(since: DateTime<Utc>) -> Value {
    json!({
        "_type": "GreaterThan",
        "value": since.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// A record of a table that runs in one of the project's environments, with
/// `more` on top: the environment is joined, never listed by its ids.
fn in_an_environment(more: &[(&str, Value)]) -> Map<String, Value> {
    let mut query = Map::new();
    query.insert(
        "cloudResource".to_string(),
        Value::Object(environments_query()),
    );
    for (column, value) in more {
        query.insert((*column).to_string(), value.clone());
    }
    query
}

/// A grouped value as the text the column holds, or `None` for none.
fn group_text(row: &CountByGroupRow, column: &str) -> Option<String> {
    match row.values.get(column) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => Some(other.to_string()),
    }
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table {name} is known.")))
}

/// More pairs of cloud and status than one grouped count answers - only a
/// store of strange clouds could hold so many - so each number is counted on
/// its own: never a part of them.
async fn count_environments_one_by_one(
    service: &PgService,
    props: &InteractionProps,
) -> Result<AppPlatformsEnvironmentCounts, DbError> {
    let environments = table("CloudResource")?;
    let count = |query: Map<String, Value>| async move {
        service
            .count_by(environments, query, None, props, false)
            .await
            .map(|counted| counted.count)
    };
    let provider = |name: &str| environments_and(&[("cloudProvider", json!(name))]);
    let (total, connected, aws, gcp, azure) = tokio::try_join!(
        count(environments_query()),
        count(environments_and(&[(
            "otelCollectorStatus",
            json!("connected")
        )])),
        count(provider(CLOUD_PROVIDERS[0])),
        count(provider(CLOUD_PROVIDERS[1])),
        count(provider(CLOUD_PROVIDERS[2])),
    )?;
    Ok(AppPlatformsEnvironmentCounts {
        total,
        connected,
        by_provider: CLOUD_PROVIDERS
            .iter()
            .map(|name| (*name).to_string())
            .zip([aws, gcp, azure])
            .collect(),
    })
}

/// The summary, each table counted as `props` may read it, in `windows` that
/// end `now` (Node's `AppPlatformsSummaryReader.read`).
pub async fn read_app_platforms_summary(
    service: &PgService,
    props: &InteractionProps,
    windows: AppPlatformsSummaryWindows,
    now: DateTime<Utc>,
) -> Result<AppPlatformsSummary, DbError> {
    let environments = table("CloudResource")?;
    let instances = table("CloudResourceInstance")?;
    let apps = table("CloudApp")?;
    let revisions = table("CloudAppRevision")?;
    let live_since = now - Duration::minutes(windows.live_window_minutes);
    let deploys_since = now - Duration::hours(windows.deploys_window_hours);
    let group_by: Vec<String> = APP_PLATFORMS_ENVIRONMENT_GROUP_BY
        .iter()
        .map(|column| (*column).to_string())
        .collect();
    let count = |table: &'static PgTableDescriptor, query: Map<String, Value>| async move {
        service
            .count_by(table, query, None, props, false)
            .await
            .map(|counted| counted.count)
    };

    let (grouped, waiting, live_instances, app_count, running_apps, deploys) = tokio::try_join!(
        service.count_by_group(environments, environments_query(), &group_by, props, false),
        count(environments, waiting_environments_query()),
        count(instances, {
            let mut query = Map::new();
            query.insert("lastSeenAt".to_string(), after(live_since));
            query
        }),
        count(apps, in_an_environment(&[])),
        count(
            apps,
            in_an_environment(&[("lastSeenAt", after(live_since))])
        ),
        // A deploy names the revision it replaced; an app's first does not.
        count(
            revisions,
            in_an_environment(&[
                ("firstSeenAt", after(deploys_since)),
                ("previousRevision", json!({ "_type": "NotNull" })),
            ])
        ),
    )?;

    let counted = if grouped.has_more {
        count_environments_one_by_one(service, props).await?
    } else {
        let groups: Vec<AppPlatformsEnvironmentGroup> = grouped
            .groups
            .iter()
            .map(|row| AppPlatformsEnvironmentGroup {
                cloud_provider: group_text(row, "cloudProvider"),
                otel_collector_status: group_text(row, "otelCollectorStatus"),
                count: row.count,
            })
            .collect();
        count_app_platforms_environment_groups(&groups, &CLOUD_PROVIDERS)
    };

    Ok(AppPlatformsSummary {
        windows,
        environments: summarize_app_platforms_environments(counted, waiting),
        live_instances,
        apps: app_count,
        running_apps: running_apps.min(app_count),
        deploys,
    })
}

/// `POST /cloud-resource/app-platforms-summary` once the caller is known:
/// the summary of `project_id`, read as `props` may read it, in `windows`
/// that end now (`state`'s clock).
pub async fn app_platforms_summary(
    state: &CoreDomainState,
    project_id: &str,
    props: &InteractionProps,
    windows: AppPlatformsSummaryWindows,
) -> Result<Value, DomainError> {
    let pool = state.store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(SUMMARY_NEEDS_THE_DATABASE_MESSAGE.to_string())
    })?;
    let mut props = enrich_props_for_project(pool, props, project_id).await?;
    // Each count as the CRUD API's count asks it: from the read replica, where there is one.
    props.use_read_replica = true;
    let service = build_pg_service(
        pool,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
        state.config.billing_enabled,
    );
    let now = DateTime::<Utc>::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
    let summary = read_app_platforms_summary(&service, &props, windows, now).await?;
    Ok(summary.to_json())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn refusal(value: Value) -> String {
        match read_app_platforms_summary_windows(&body(value)) {
            Err(DomainError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn windows_left_out_are_the_strips_own() -> Result<(), DomainError> {
        let defaults = AppPlatformsSummaryWindows {
            live_window_minutes: 15,
            deploys_window_hours: 24,
        };
        for value in [
            json!({}),
            json!({ "liveWindowMinutes": null, "deploysWindowHours": null }),
        ] {
            assert_eq!(read_app_platforms_summary_windows(&body(value))?, defaults);
        }
        assert_eq!(
            read_app_platforms_summary_windows(&body(json!({
                "liveWindowMinutes": 60,
                "deploysWindowHours": 168.0,
            })))?,
            AppPlatformsSummaryWindows {
                live_window_minutes: 60,
                deploys_window_hours: 168,
            }
        );
        assert_eq!(
            read_app_platforms_summary_windows(&body(json!({
                "liveWindowMinutes": 527_040,
                "deploysWindowHours": 1,
            })))?,
            AppPlatformsSummaryWindows {
                live_window_minutes: 527_040,
                deploys_window_hours: 1,
            }
        );
        Ok(())
    }

    #[test]
    fn a_window_named_wrongly_is_refused_in_words_that_say_what_it_takes() {
        assert_eq!(
            refusal(json!({ "liveWindowMinutes": 0 })),
            "liveWindowMinutes is a whole number of minutes from 1 to 527040, such as 15. Leave it out to count in the last 15\u{00A0}minutes."
        );
        assert_eq!(
            refusal(json!({ "deploysWindowHours": 366 * 24 + 1 })),
            "deploysWindowHours is a whole number of hours from 1 to 8784, such as 24. Leave it out to count in the last 24\u{00A0}hours."
        );
        for wrong in [
            json!({ "liveWindowMinutes": "15" }),
            json!({ "liveWindowMinutes": -5 }),
            json!({ "liveWindowMinutes": true }),
            json!({ "liveWindowMinutes": [15] }),
            json!({ "liveWindowMinutes": 18_446_744_073_709_551_615_u64 }),
            json!({ "deploysWindowHours": 1.5 }),
        ] {
            assert!(
                refusal(wrong.clone()).contains(" is a whole number of "),
                "{wrong}"
            );
        }
    }

    fn group(
        provider: Option<&str>,
        status: Option<&str>,
        count: u64,
    ) -> AppPlatformsEnvironmentGroup {
        AppPlatformsEnvironmentGroup {
            cloud_provider: provider.map(str::to_string),
            otel_collector_status: status.map(str::to_string),
            count,
        }
    }

    #[test]
    fn the_groups_add_up_to_the_environments_and_their_clouds() {
        let counted = count_app_platforms_environment_groups(
            &[
                group(Some("aws"), Some("connected"), 4),
                group(Some("aws"), None, 2),
                group(Some("gcp"), Some("disconnected"), 1),
                // A cloud the strip does not draw: in the total alone.
                group(Some("oracle"), Some("connected"), 3),
                group(None, Some("connected"), 1),
                // Spelled otherwise than the column's values: not AWS's.
                group(Some("AWS"), None, 5),
            ],
            &CLOUD_PROVIDERS,
        );
        assert_eq!(counted.total, 16);
        assert_eq!(counted.connected, 8);
        assert_eq!(
            counted.by_provider,
            BTreeMap::from([
                ("aws".to_string(), 6),
                ("azure".to_string(), 0),
                ("gcp".to_string(), 1),
            ])
        );
    }

    #[test]
    fn waiting_and_disconnected_split_the_environments_not_connected() {
        let counts = |total, connected| AppPlatformsEnvironmentCounts {
            total,
            connected,
            by_provider: BTreeMap::new(),
        };
        let summary = summarize_app_platforms_environments(counts(10, 4), 2);
        assert_eq!(
            (
                summary.environments,
                summary.connected,
                summary.waiting,
                summary.disconnected
            ),
            (10, 4, 2, 4)
        );
        // Counted side by side, the reads may disagree: never more than there are.
        let summary = summarize_app_platforms_environments(counts(3, 5), 9);
        assert_eq!(
            (
                summary.environments,
                summary.connected,
                summary.waiting,
                summary.disconnected
            ),
            (3, 3, 0, 0)
        );
        let summary = summarize_app_platforms_environments(counts(5, 1), 9);
        assert_eq!(
            (
                summary.environments,
                summary.connected,
                summary.waiting,
                summary.disconnected
            ),
            (5, 1, 4, 0)
        );
    }

    #[test]
    fn the_answer_has_the_keys_the_strip_reads() {
        let summary = AppPlatformsSummary {
            windows: AppPlatformsSummaryWindows {
                live_window_minutes: 15,
                deploys_window_hours: 24,
            },
            environments: AppPlatformsEnvironmentSummary {
                environments: 5,
                connected: 2,
                waiting: 1,
                disconnected: 2,
                by_provider: BTreeMap::from([
                    ("aws".to_string(), 2),
                    ("gcp".to_string(), 1),
                    ("azure".to_string(), 1),
                ]),
            },
            live_instances: 7,
            apps: 3,
            running_apps: 2,
            deploys: 1,
        };
        assert_eq!(
            summary.to_json(),
            json!({
                "liveWindowMinutes": 15,
                "deploysWindowHours": 24,
                "environments": 5,
                "connectedEnvironments": 2,
                "waitingEnvironments": 1,
                "disconnectedEnvironments": 2,
                "environmentsByProvider": { "aws": 2, "gcp": 1, "azure": 1 },
                "liveInstances": 7,
                "apps": 3,
                "runningApps": 2,
                "deploys": 1,
            })
        );
    }

    #[test]
    fn the_queries_are_the_ones_node_counted_with() {
        assert_eq!(
            Value::Object(waiting_environments_query()),
            json!({
                "isArchived": false,
                "cloudResourceKind": "environment",
                "otelCollectorStatus": { "_type": "NotEqualOrNull", "value": "connected" },
                "lastSeenAt": { "_type": "IsNull" },
            })
        );
        let since = DateTime::parse_from_rfc3339("2026-11-18T08:26:40Z")
            .map(|time| time.with_timezone(&Utc))
            .unwrap_or_default();
        assert_eq!(
            Value::Object(in_an_environment(&[("lastSeenAt", after(since))])),
            json!({
                "cloudResource": { "isArchived": false, "cloudResourceKind": "environment" },
                "lastSeenAt": { "_type": "GreaterThan", "value": "2026-11-18T08:26:40.000Z" },
            })
        );
    }

    #[tokio::test]
    async fn app_platforms_count_environments_one_by_one_and_summary_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = ou_db_pg::PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool, None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let root = InteractionProps::root();
        let counted = count_environments_one_by_one(&service, &root).await?;
        assert_eq!(counted.total, 0);
        assert_eq!(counted.connected, 0);
        assert_eq!(counted.by_provider.len(), CLOUD_PROVIDERS.len());

        let summary = read_app_platforms_summary(
            &service,
            &root,
            AppPlatformsSummaryWindows {
                live_window_minutes: APP_PLATFORMS_SUMMARY_LIVE_WINDOW_MINUTES,
                deploys_window_hours: APP_PLATFORMS_SUMMARY_DEPLOYS_WINDOW_HOURS,
            },
            Utc::now(),
        )
        .await?;
        assert_eq!(summary.environments.environments, 0);
        Ok(())
    }
}

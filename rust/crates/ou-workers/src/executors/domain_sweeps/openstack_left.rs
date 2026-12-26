//! What has left an OpenStack cloud with nothing of its own to say so: a service the cloud no
//! longer runs, and a machine its agent no longer watches. Each goes by what the rest of the
//! cloud went on saying without it, so a cloud that is silent itself loses nothing.

use super::{openstack_kinds_and_worker_family, BATCH_LIMIT};
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::failed;
use chrono::{DateTime, Duration, Utc};
use ou_telemetry::inventory::openstack::store::{CORE_ANSWERED_AT_FACT, EMPTY_ANSWER_SINCE_FACT};
use ou_telemetry::inventory::openstack::{is_core_service, kind, service};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

/// `OPENSTACK_OPTIONAL_SERVICE_LEFT_MINUTES`: three collections, however short the stale window
/// is, and longer than a rolling restart of Keystone, which leaves an answer empty too.
const SERVICE_LEFT_MINUTES: i64 = 15;

/// `OPENSTACK_QUIET_SERVICE_FORGOTTEN_DAYS`: a service that is only stopped may say nothing
/// either, so it is long.
const QUIET_SERVICE_FORGOTTEN_DAYS: i64 = 14;

/// The services every cloud runs that are asked as seldom as those a cloud may not run. When one
/// has answered twice, an agent that is back after a while has asked all of them again.
const ASKED_AS_SELDOM: [&str; 2] = [service::IDENTITY, service::IMAGE];

/// The cloud a sweep is at.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cloud {
    pub(super) project: Uuid,
    pub(super) id: Uuid,
}

/// What the row of a service's API says of the service having left.
#[derive(Debug)]
struct Api {
    name: String,
    region: Option<String>,
    /// When it last said whether it is up.
    last_seen_at: DateTime<Utc>,
    /// Its good answer before the latest.
    vouched_at: Option<String>,
    /// Since when it answers with nothing.
    empty_since: Option<String>,
    /// When the rest of its region had last answered by the latest of those.
    core_answered_at: Option<String>,
    /// Whether it is asked and doesn't answer: that is no silence.
    is_failing: bool,
}

impl Api {
    fn of(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            name: row.try_get("name")?,
            region: row.try_get("regionName")?,
            last_seen_at: row.try_get("lastSeenAt")?,
            vouched_at: row.try_get("vouchedAt")?,
            empty_since: row.try_get("emptySince")?,
            core_answered_at: row.try_get("coreAnsweredAt")?,
            is_failing: row.try_get("isFailing")?,
        })
    }

    /// `hasOpenStackOptionalServiceLeft`: it answered with nothing for `wait` while the rest of
    /// its region went on answering.
    fn has_left(&self, wait: Duration) -> bool {
        time(&self.empty_since)
            .zip(time(&self.core_answered_at))
            .is_some_and(|(since, answered)| answered - since >= wait)
    }

    /// `forgetQuietServices`: it said nothing for two weeks before `reported_at`.
    fn is_forgotten(&self, reported_at: DateTime<Utc>) -> bool {
        !is_core_service(&self.name)
            && !self.is_failing
            && self.last_seen_at < reported_at - Duration::days(QUIET_SERVICE_FORGOTTEN_DAYS)
    }
}

fn time(fact: &Option<String>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(fact.as_deref()?)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// The latest of the answers before the latest: what was reported beside it has been written.
fn reported_at<'a>(apis: impl Iterator<Item = &'a Api>) -> Option<DateTime<Utc>> {
    apis.filter_map(|api| time(&api.vouched_at)).max()
}

/// Takes away what has left `cloud`, and says how many rows that was.
pub(super) async fn forget_what_left(
    pool: &PgPool,
    cloud: Cloud,
    stale_minutes: i64,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let wait = stale_minutes.max(SERVICE_LEFT_MINUTES);
    let apis = apis_of(pool, cloud, wait).await?;
    let Some(reported) = reported_at(apis.iter()) else {
        return Ok(0);
    };
    let seldom = apis
        .iter()
        .filter(|api| ASKED_AS_SELDOM.contains(&api.name.as_str()));
    let all_asked_by = reported_at(seldom).unwrap_or(reported);

    let mut deleted = 0;
    for api in &apis {
        if api.has_left(Duration::minutes(wait)) || api.is_forgotten(all_asked_by) {
            deleted += forget_service(pool, cloud, api, deadline).await?;
        }
    }
    let unnamed_since = reported - Duration::minutes(stale_minutes);
    deleted += forget_unnamed_machines(pool, cloud, unnamed_since).await?;
    Ok(deleted)
}

async fn apis_of(pool: &PgPool, cloud: Cloud, wait: i64) -> Result<Vec<Api>, HandlerError> {
    let rows = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT "name", "regionName", "lastSeenAt",
                  "facts"->>'previousVouchedAt' AS "vouchedAt",
                  "facts"->>'{EMPTY_ANSWER_SINCE_FACT}' AS "emptySince",
                  "facts"->>'{CORE_ANSWERED_AT_FACT}' AS "coreAnsweredAt",
                  COALESCE("facts"->>'scrapeFailed' = 'true', FALSE)
                    AND "updatedAt" > now() - make_interval(mins => $3::int) AS "isFailing"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = '{api}' AND "name" IS NOT NULL"#,
        api = kind::API,
    )))
    .bind(cloud.project)
    .bind(cloud.id)
    .bind(wait)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let apis: Result<Vec<Api>, sqlx::Error> = rows.iter().map(Api::of).collect();
    apis.map_err(failed)
}

/// Takes a service of a region away: its parts and workers, and with the last of them the row of
/// its API, which is what lists it in the cloud's menu. All of it comes back if the service does.
async fn forget_service(
    pool: &PgPool,
    cloud: Cloud,
    api: &Api,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let (kinds, worker_family) = openstack_kinds_and_worker_family(&api.name);
    let mut deleted = 0;
    while !deadline.has_passed() {
        let parts = sqlx::query(AssertSqlSafe(format!(
            r#"DELETE FROM "OpenStackResource"
               WHERE "_id" IN (
                   SELECT "_id" FROM "OpenStackResource"
                   WHERE "projectId" = $1 AND "openStackCloudId" = $2
                     AND "regionName" IS NOT DISTINCT FROM $3
                     AND ("kind" = ANY($4::text[])
                       OR ("kind" = '{worker}' AND "facts"->>'family' = $5::text))
                   LIMIT $6
               )"#,
            worker = kind::SERVICE,
        )))
        .bind(cloud.project)
        .bind(cloud.id)
        .bind(&api.region)
        .bind(kinds)
        .bind(worker_family)
        .bind(BATCH_LIMIT)
        .execute(pool)
        .await
        .map_err(failed)?
        .rows_affected();
        deleted += parts;
        if parts < BATCH_LIMIT.unsigned_abs() {
            return Ok(deleted + forget_api(pool, cloud, api).await?);
        }
    }
    Ok(deleted)
}

async fn forget_api(pool: &PgPool, cloud: Cloud, api: &Api) -> Result<u64, HandlerError> {
    sqlx::query(AssertSqlSafe(format!(
        r#"DELETE FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = '{api}' AND "regionName" IS NOT DISTINCT FROM $3 AND "name" = $4"#,
        api = kind::API,
    )))
    .bind(cloud.project)
    .bind(cloud.id)
    .bind(&api.region)
    .bind(&api.name)
    .execute(pool)
    .await
    .map(|deleted| deleted.rows_affected())
    .map_err(failed)
}

/// Takes away the machines of the control plane that nothing was said of since `unnamed_since`:
/// somebody took them out of the agent's settings. One that is down is still reported.
async fn forget_unnamed_machines(
    pool: &PgPool,
    cloud: Cloud,
    unnamed_since: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    sqlx::query(AssertSqlSafe(format!(
        r#"DELETE FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = '{machine}' AND "lastSeenAt" < $3"#,
        machine = kind::CONTROL_PLANE,
    )))
    .bind(cloud.project)
    .bind(cloud.id)
    .bind(unnamed_since)
    .execute(pool)
    .await
    .map(|deleted| deleted.rows_affected())
    .map_err(failed)
}

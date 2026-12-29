//! What changed in the clouds of an incident's or an alert's resources, read the moment it is
//! investigated (Node's `CloudChangeLookBack`).
//!
//! A connection reads its accounts' activity logs on its own interval, and CloudTrail delivers up
//! to fifteen minutes late, so the change that broke a resource a minute ago is often no change
//! event yet. So the accounts of those resources are read once more, there and then:
//!
//! - only those accounts, and only the Regions the resources are in;
//! - only the time that the investigation looks at, and only while the regular reads may still
//!   have some of it to bring in ([`CLOUD_CHANGE_MAX_LOOK_BACK_HOURS`]);
//! - within a budget of its own for each connection, the connections side by side;
//! - with a copy of the connection's read state, so that the regular reads go on as before;
//! - once for a record in ten minutes, however many runs ask.
//!
//! What it finds is written as a regular read writes it ([`super::changes::record`]), by whoever
//! finds it first. Nothing here fails: an investigation goes on with the changes that are stored,
//! and is told whether one may be missing among them. What failed is read again by the next run.

use super::change_window::{LookBack, LookBackPlace, CLOUD_CHANGE_MAX_LOOK_BACK_HOURS};
use super::changes::{record, ChangeSink};
use super::{aws_changes, azure_changes, gcp_changes};
use crate::cloud_connections::normalize_cloud_provider;
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_live_reads::read_connection;
use crate::cloud_savings::clouds::Clouds;
use crate::network_controller::runner::is_telemetry_allowed;
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The requests that one connection's look back makes at most, and how long it goes on asking.
pub const LOOK_BACK_MAX_REQUESTS: u32 = 60;
pub const LOOK_BACK_MAX_DURATION: Duration = Duration::from_secs(20);
/// The connections and the resources that one look back reads at most.
const MAX_CONNECTIONS: usize = 5;
const MAX_RESOURCES: usize = 20;
/// A record's clouds are read back once in this long.
const READ_ONCE_IN: Duration = Duration::from_secs(10 * 60);
/// How long a look back has before another run of the record reads the clouds itself.
const TIME_TO_READ: Duration = Duration::from_secs(60);
const READ_ONCE_NAMESPACE: &str = "cloud-change-look-back";
/// What the shared cache says of a record: its clouds are being read, were read, or were read but
/// for a part.
const BEING_READ: &str = "reading";
const READ: &str = "1";
const READ_IN_PART: &str = "in part";

/// What a look back reads and writes with.
#[derive(Clone)]
pub struct LookBackDeps {
    /// The database.
    pub pool: PgPool,
    /// Where change events are stored.
    pub clickhouse: ClickHouseClient,
    /// The clouds' clients.
    pub clouds: Clouds,
    /// Where a change is claimed by whoever writes it, and a record by who reads it back.
    pub claims: Arc<dyn AtomicCacheBackend>,
    /// Which AWS sessions were OneUptime's own.
    pub cache: Arc<dyn CacheBackend>,
    /// The server's environment: whether it takes telemetry.
    pub env: EnvSource,
    /// What the connections' secrets are kept with.
    pub encryption_secret: String,
    pub previous_encryption_secret: Option<String>,
    /// How long one connection goes on asking: [`LOOK_BACK_MAX_DURATION`].
    pub max_duration: Duration,
}

impl std::fmt::Debug for LookBackDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LookBackDeps")
            .field("max_duration", &self.max_duration)
            .finish_non_exhaustive()
    }
}

/// An incident or an alert that is investigated.
#[derive(Debug, Clone, Copy)]
pub struct InvestigatedClouds<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// The incident or the alert.
    pub record_id: Uuid,
    /// The cloud resources it is linked to.
    pub cloud_resource_ids: &'a [Uuid],
    /// The start of the time that the investigation looks at.
    pub since: DateTime<Utc>,
    /// Its end.
    pub until: DateTime<Utc>,
}

/// What a look back did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LookBackOutcome {
    /// How many connections it read.
    pub connections: usize,
    /// How many changes were new, and are stored now.
    pub recorded: usize,
    /// Whether a change may be missing among the stored ones: a cloud did not tell all that was
    /// asked, or what it told is not stored yet.
    pub may_miss_changes: bool,
}

/// What may be missing among the stored changes after a look back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Missing {
    Nothing,
    /// What no other look would find either, such as the older changes of a busy account.
    Something,
    /// What failed on the way: another look may bring it in.
    WhatFailed,
}

/// Reads what changed in the clouds of a record's resources and stores what is new
/// (`readForSubject`). What stops it is logged.
pub async fn read_clouds_of_record(
    deps: &LookBackDeps,
    about: InvestigatedClouds<'_>,
) -> LookBackOutcome {
    match read_back(deps, about).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(
                project_id = %about.project_id, record_id = %about.record_id, %error,
                "What changed in the clouds of a record could not be read for its investigation"
            );
            LookBackOutcome {
                may_miss_changes: true,
                ..LookBackOutcome::default()
            }
        }
    }
}

async fn read_back(
    deps: &LookBackDeps,
    about: InvestigatedClouds<'_>,
) -> Result<LookBackOutcome, sqlx::Error> {
    let nothing = LookBackOutcome::default();
    // What changed before that was read long ago, and may be claimed no more: it would be stored
    // twice.
    let read_by_then = Utc::now() - chrono::Duration::hours(CLOUD_CHANGE_MAX_LOOK_BACK_HOURS);
    if about.cloud_resource_ids.is_empty() || about.until < read_by_then {
        return Ok(nothing);
    }
    let connections = places_of(&deps.pool, about).await?;
    if connections.is_empty()
        || !is_telemetry_allowed(&deps.pool, &deps.env, about.project_id).await?
    {
        return Ok(nothing);
    }
    let key = format!("{READ_ONCE_NAMESPACE}-{}", about.record_id);
    if let Some(may_miss_changes) = read_by_another_run(deps, &key).await {
        return Ok(LookBackOutcome {
            may_miss_changes,
            ..nothing
        });
    }
    let is_all_asked =
        connections.len() <= MAX_CONNECTIONS && about.cloud_resource_ids.len() <= MAX_RESOURCES;
    let reads = connections
        .into_iter()
        .take(MAX_CONNECTIONS)
        .map(|(connection_id, places)| async move {
            match read_connection_back(deps, about, connection_id, places).await {
                Ok(read) => read,
                Err(error) => {
                    tracing::warn!(
                        project_id = %about.project_id, %connection_id, %error,
                        "What changed in a cloud connection's accounts could not be read for an investigation"
                    );
                    (None, Missing::WhatFailed)
                }
            }
        });
    let reads = futures::future::join_all(reads).await;
    let of_the_rest = if is_all_asked {
        Missing::Nothing
    } else {
        Missing::Something
    };
    let missing = reads
        .iter()
        .fold(of_the_rest, |most, (_, missing)| most.max(*missing));
    note(deps, &key, missing).await;
    let recorded: Vec<usize> = reads.iter().filter_map(|(recorded, _)| *recorded).collect();
    Ok(LookBackOutcome {
        connections: recorded.len(),
        recorded: recorded.iter().sum(),
        may_miss_changes: missing != Missing::Nothing,
    })
}

/// The accounts and Regions of the record's resources, by the connection that reads them.
async fn places_of(
    pool: &PgPool,
    about: InvestigatedClouds<'_>,
) -> Result<Vec<(Uuid, Vec<LookBackPlace>)>, sqlx::Error> {
    let ids = about.cloud_resource_ids;
    let rows = sqlx::query(
        r#"SELECT "cloudConnectionId", COALESCE("cloudAccountId", '') AS "accountId",
                  COALESCE("cloudRegion", '') AS "region"
             FROM "CloudResource"
            WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
              AND "cloudConnectionId" IS NOT NULL
            ORDER BY array_position($2, "_id")"#,
    )
    .bind(about.project_id)
    .bind(&ids[..ids.len().min(MAX_RESOURCES)])
    .fetch_all(pool)
    .await?;
    let mut connections: Vec<(Uuid, Vec<LookBackPlace>)> = Vec::new();
    for row in rows {
        let connection_id: Uuid = row.try_get("cloudConnectionId")?;
        let (account_id, region): (String, String) =
            (row.try_get("accountId")?, row.try_get("region")?);
        if account_id.trim().is_empty() {
            continue;
        }
        let known = connections.iter().position(|(id, _)| *id == connection_id);
        let index = known.unwrap_or_else(|| {
            connections.push((connection_id, Vec::new()));
            connections.len() - 1
        });
        if let Some((_, places)) = connections.get_mut(index) {
            add_place(places, account_id.trim(), region.trim());
        }
    }
    Ok(connections)
}

/// Adds an account that a resource is in, and its Region unless it is in none
/// (`getLookBackPlaces`).
fn add_place(places: &mut Vec<LookBackPlace>, account_id: &str, region: &str) {
    let known = places
        .iter()
        .position(|place| place.account_id == account_id);
    let index = known.unwrap_or_else(|| {
        places.push(LookBackPlace {
            account_id: account_id.to_string(),
            regions: Vec::new(),
        });
        places.len() - 1
    });
    let is_in_none = region.is_empty() || region.eq_ignore_ascii_case("global");
    if let Some(place) = places.get_mut(index) {
        if !is_in_none && !place.regions.iter().any(|known| known == region) {
            place.regions.push(region.to_string());
        }
    }
}

/// Whether a change may be missing after another run of the record read its clouds back in the
/// last while, or while it still does. `None` when this run is to read them, as every run does
/// while the cache does not answer.
async fn read_by_another_run(deps: &LookBackDeps, key: &str) -> Option<bool> {
    let claimed = deps
        .claims
        .set_if_absent(key, BEING_READ.to_string(), TIME_TO_READ);
    match claimed.await {
        Ok(true) => None,
        Ok(false) => {
            let says = deps.cache.get(key).await.ok().flatten();
            Some(says.as_deref() != Some(READ))
        }
        Err(error) => {
            tracing::warn!(key, %error, "Whether a record's clouds were just read back is not known: they are read");
            None
        }
    }
}

/// Notes for the other runs of the record what may be missing. The next one reads the clouds
/// again after something failed.
async fn note(deps: &LookBackDeps, key: &str, missing: Missing) {
    let claims = &deps.claims;
    let read = |says: &str| claims.set_if_changed(key, says.to_string(), READ_ONCE_IN);
    let noted = match missing {
        Missing::Nothing => read(READ).await,
        Missing::Something => read(READ_IN_PART).await,
        Missing::WhatFailed => claims.delete_if_value(key, BEING_READ).await,
    };
    if let Err(error) = noted {
        tracing::warn!(key, %error, "It could not be noted that a record's clouds were read back");
    }
}

/// Reads one connection's accounts back and stores what is new: how many changes, and what may be
/// missing. A connection that is off or gone is not read, and nothing is missing of it.
async fn read_connection_back(
    deps: &LookBackDeps,
    about: InvestigatedClouds<'_>,
    connection_id: Uuid,
    places: Vec<LookBackPlace>,
) -> Result<(Option<usize>, Missing), String> {
    let connection = read_connection(&deps.pool, about.project_id, connection_id);
    let connection = connection.await.map_err(|error| error.to_string())?;
    let Some(mut connection) = connection.filter(|connection| connection.is_enabled) else {
        return Ok((None, Missing::Nothing));
    };
    let Some(provider) = normalize_cloud_provider(&connection.provider) else {
        return Ok((None, Missing::Nothing));
    };
    let settings = connection
        .settings(
            &deps.encryption_secret,
            deps.previous_encryption_secret.as_deref(),
        )
        .map_err(|error| error.message)?;
    let look_back = LookBack {
        since: about.since,
        until: about.until,
        places,
    };
    let budget = ReadBudget::new(LOOK_BACK_MAX_REQUESTS, deps.max_duration);
    let (clouds, state) = (&deps.clouds, &mut connection.pull_state);
    let read = async {
        match provider {
            "aws" => aws_changes::look_back(clouds, &settings, state, &budget, &look_back).await,
            "azure" => {
                azure_changes::look_back(clouds, &settings, state, &budget, &look_back).await
            }
            _ => gcp_changes::look_back(clouds, &settings, state, &budget, &look_back).await,
        }
    };
    // What was asked for in time is waited for a little longer.
    let read = tokio::time::timeout(deps.max_duration + deps.max_duration / 4, read)
        .await
        .map_err(|_| "the cloud did not answer in time".to_string())?
        .map_err(|error| error.message)?;
    if !read.warnings.is_empty() {
        let warnings = read.warnings.join(" ");
        tracing::warn!(%connection_id, "A look back at a cloud connection's changes: {warnings}");
    }
    let sink = ChangeSink {
        pool: &deps.pool,
        claims: Some(deps.claims.as_ref()),
        cache: Some(deps.cache.as_ref()),
        clickhouse: Some(&deps.clickhouse),
    };
    let written = record(&sink, about.project_id, provider, &read.changes, Utc::now()).await;
    let missing = if !written.unwritten.is_empty() || !written.being_written.is_empty() {
        Missing::WhatFailed
    } else if read.complete {
        Missing::Nothing
    } else {
        Missing::Something
    };
    Ok((Some(written.recorded), missing))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(account_id: &str, regions: &[&str]) -> LookBackPlace {
        LookBackPlace {
            account_id: account_id.to_string(),
            regions: regions.iter().map(ToString::to_string).collect(),
        }
    }

    #[test]
    fn each_account_is_read_once_in_the_regions_its_resources_are_in() {
        let mut places = Vec::new();
        for (account_id, region) in [
            ("111122223333", "eu-west-1"),
            ("111122223333", "us-east-1"),
            ("444455556666", "eu-west-1"),
            ("111122223333", "eu-west-1"),
        ] {
            add_place(&mut places, account_id, region);
        }
        assert_eq!(
            places,
            [
                place("111122223333", &["eu-west-1", "us-east-1"]),
                place("444455556666", &["eu-west-1"]),
            ]
        );
    }

    #[test]
    fn a_resource_without_a_region_of_its_own_names_none() {
        let mut places = Vec::new();
        for region in ["", "global", "Global"] {
            add_place(&mut places, "shop-prod", region);
        }
        assert_eq!(places, [place("shop-prod", &[])]);
    }
}

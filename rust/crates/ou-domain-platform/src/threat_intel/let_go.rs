//! Letting go of indicators that a feed's own settings leave no place for: those below the
//! feed's **Minimum Confidence**, and all of a feed that was deleted. (Node kept them until they
//! expired by themselves.)
//!
//! An indicator let go gets a newer version that ends now, so it matches nothing and marks
//! nothing from then on. It is not a revoked one, as one that its provider withdrew is: a feed
//! whose minimum is lowered again takes it in again.
//!
//! A feed that reads its source from the start, as one does whose minimum has changed, lets go
//! of what it holds below the minimum before it reads. The rest is done by the job that polls
//! the feeds: every minute for the feeds deleted in the last hour, and once an hour for every
//! feed that ClickHouse holds an indicator of. A deletion leaves nothing of a feed, so each pass
//! notes which feeds there are.

use super::indicator_rows::INDICATOR_TABLE;
use super::poller::feed_types;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// How long a statement over a feed's indicators may run.
const FEED_SECONDS: u32 = 60;
/// For how long after a feed was deleted each pass lets go of what it holds: a poll of it that
/// was under way may write more.
const AFTER_A_DELETION: Duration = Duration::hours(1);
/// What says which feeds the passes of the last hour saw. It is lost no sooner than what says
/// that every feed was looked at.
const SEEN_KEY: &str = "threat-intel-feeds-seen";
/// What says that every feed was looked at within the hour.
const LOOKED_AT_KEY: &str = "threat-intel-indicators-no-feed-keeps-looked-for";
const LOOK_AT_EVERY_FEED_EVERY: StdDuration = StdDuration::from_secs(60 * 60);

/// Which of a feed's indicators are let go.
#[derive(Debug, Clone, Copy)]
enum LetGo {
    /// Those with a confidence lower than this one. An indicator with none passes any minimum.
    Below(i64),
    /// All of them.
    All,
}

/// The feed's indicators that `which` names, each at its latest version, that are neither
/// withdrawn nor over.
fn push_held(
    statement: &mut Statement,
    ch: &ClickHouseClient,
    (project_id, feed_id): (Uuid, Uuid),
    which: LetGo,
    now: DateTime<Utc>,
) {
    statement.push_sql(
        "SELECT indicatorValue, stixId AS identityStixId, \
         argMax(feedName, version) AS feedNameLatest, \
         argMax(indicatorType, version) AS indicatorTypeLatest, \
         argMax(indicatorName, version) AS indicatorNameLatest, \
         argMax(confidence, version) AS confidenceLatest, \
         argMax(stixLabels, version) AS stixLabelsLatest, \
         argMax(validFrom, version) AS validFromLatest, \
         argMax(validUntil, version) AS validUntilLatest, \
         argMax(revoked, version) AS revokedLatest, \
         max(version) AS versionLatest, \
         max(retentionDate) AS retentionDateHighest FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(".{INDICATOR_TABLE} WHERE projectId = "));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND feedId = ");
    statement.push_param(ChParamType::String, feed_id.to_string());
    statement.push_sql(
        " GROUP BY indicatorValue, stixId HAVING revokedLatest = false AND validUntilLatest > ",
    );
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    if let LetGo::Below(minimum) = which {
        statement.push_sql(&format!(
            " AND confidenceLatest > 0 AND confidenceLatest < {minimum}"
        ));
    }
}

/// Lets go of those of a feed's indicators that `which` names, and says how many they were.
///
/// # Errors
///
/// When ClickHouse cannot be read or written.
async fn let_go(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    which: LetGo,
    now: DateTime<Utc>,
) -> Result<usize, String> {
    let settings = QuerySettings {
        max_execution_time_secs: Some(FEED_SECONDS),
        ..QuerySettings::default()
    };
    let ch = ch.reading_from_primary();
    let mut count = Statement::from_sql("SELECT toString(count()) AS held FROM (");
    push_held(&mut count, &ch, ids, which, now);
    count.push_sql(")");
    let held: usize = ch
        .query_statement_json_values(&count, &settings)
        .await
        .map_err(|error| format!("The feed's indicators could not be read: {error}"))?
        .first()
        .and_then(|row| row.get("held"))
        .and_then(Value::as_str)
        .and_then(|held| held.parse().ok())
        .ok_or("ClickHouse did not say how many indicators the feed holds")?;
    if held == 0 {
        return Ok(0);
    }
    let mut ended = Statement::from_sql("INSERT INTO ");
    ended.push_identifier(ch.database());
    ended.push_sql(&format!(
        ".{INDICATOR_TABLE} (projectId, feedId, feedName, stixId, indicatorType, indicatorValue, \
         indicatorName, confidence, stixLabels, validFrom, validUntil, revoked, version, \
         retentionDate, _id, createdAt) SETTINGS max_partitions_per_insert_block = {} SELECT ",
        // A partition is a month, and a feed's indicators end when their provider says.
        ch.insert_settings().max_partitions_per_insert_block
    ));
    ended.push_param(ChParamType::String, ids.0.to_string());
    ended.push_sql(", ");
    ended.push_param(ChParamType::String, ids.1.to_string());
    ended.push_sql(
        ", feedNameLatest, identityStixId, indicatorTypeLatest, indicatorValue, \
         indicatorNameLatest, confidenceLatest, stixLabelsLatest, validFromLatest, ",
    );
    ended.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    // Kept as long as any version it ends, and in the same partition.
    ended.push_sql(
        ", false, versionLatest + 1, retentionDateHighest, toString(generateUUIDv4()), now() FROM (",
    );
    push_held(&mut ended, &ch, ids, which, now);
    ended.push_sql(")");
    ch.execute_statement(&ended, &settings)
        .await
        .map_err(|error| format!("The feed's indicators could not be let go: {error}"))?;
    Ok(held)
}

/// Lets go of what a feed holds below its **Minimum Confidence**, 0 being none.
///
/// # Errors
///
/// When ClickHouse cannot be read or written.
pub(super) async fn let_go_below_minimum(
    ch: &ClickHouseClient,
    ids: (Uuid, Uuid),
    minimum_confidence: i64,
    now: DateTime<Utc>,
) -> Result<usize, String> {
    if minimum_confidence <= 0 {
        return Ok(0);
    }
    let_go(ch, ids, LetGo::Below(minimum_confidence), now).await
}

/// A feed that ClickHouse holds an indicator of that is neither withdrawn nor over.
struct HeldByFeed {
    /// Its project, and the feed.
    ids: (Uuid, Uuid),
    /// The lowest confidence among them; 0 when none has one.
    lowest_confidence: i64,
}

/// The feeds that ClickHouse holds an indicator of. An older version counts too, until
/// ClickHouse has merged it away: [`let_go`] reads the latest ones.
async fn feeds_with_indicators(
    ch: &ClickHouseClient,
    now: DateTime<Utc>,
) -> Result<Vec<HeldByFeed>, String> {
    let mut statement = Statement::from_sql(
        "SELECT projectId, feedId, toString(minIf(confidence, confidence > 0)) AS lowestConfidence FROM ",
    );
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(
        ".{INDICATOR_TABLE} WHERE revoked = false AND validUntil > "
    ));
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    statement.push_sql(" GROUP BY projectId, feedId");
    let settings = QuerySettings {
        max_execution_time_secs: Some(FEED_SECONDS),
        ..QuerySettings::default()
    };
    let rows = ch
        .reading_from_primary()
        .query_statement_json_values(&statement, &settings)
        .await
        .map_err(|error| format!("The feeds with indicators could not be read: {error}"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let text = |key: &str| row.get(key).and_then(Value::as_str);
            let id = |key: &str| text(key).and_then(|id| Uuid::parse_str(id).ok());
            Some(HeldByFeed {
                ids: (id("projectId")?, id("feedId")?),
                lowest_confidence: text("lowestConfidence")?.parse().ok()?,
            })
        })
        .collect())
}

/// The feeds deleted within the hour, each with its project: those that a pass saw since then
/// and that are gone. Notes the feeds that are there now.
///
/// # Errors
///
/// When PostgreSQL cannot be read, or the cache neither read nor written.
async fn deleted_within_the_hour(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<Vec<(Uuid, Uuid)>, String> {
    let there: HashMap<Uuid, Uuid> = sqlx::query_as::<_, (Uuid, Uuid)>(
        r#"SELECT "_id", "projectId" FROM "ThreatIntelFeed" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The feeds could not be read: {error}"))?
    .into_iter()
    .collect();
    let noted = deps
        .cache
        .get(SEEN_KEY)
        .await
        .map_err(|error| format!("The cache could not be read: {error}"))?;
    // Each feed with its project, and when a pass last saw it.
    let mut seen: HashMap<Uuid, (Uuid, i64)> = noted
        .and_then(|noted| serde_json::from_str(&noted).ok())
        .unwrap_or_default();
    let an_hour_ago = (now - AFTER_A_DELETION).timestamp();
    seen.retain(|feed, (_, at)| !there.contains_key(feed) && *at > an_hour_ago);
    let deleted: Vec<(Uuid, Uuid)> = seen
        .iter()
        .map(|(feed, (project, _))| (*project, *feed))
        .collect();
    seen.extend(
        there
            .into_iter()
            .map(|(feed, project)| (feed, (project, now.timestamp()))),
    );
    let noted = serde_json::to_string(&seen)
        .map_err(|error| format!("The feeds could not be noted: {error}"))?;
    deps.cache
        .set(SEEN_KEY, noted, LOOK_AT_EVERY_FEED_EVERY)
        .await
        .map_err(|error| format!("The cache could not be written: {error}"))?;
    Ok(deleted)
}

/// Lets go of what no feed keeps any more: the indicators of feeds deleted within the hour and,
/// once an hour, those of every feed that is gone and those below the minimum of every other
/// feed. Says how many they were.
///
/// # Errors
///
/// When a store cannot be read, or ClickHouse not be written.
pub(super) async fn let_go_of_what_no_feed_keeps(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    now: DateTime<Utc>,
) -> Result<usize, String> {
    let mut gone = 0;
    for ids in deleted_within_the_hour(deps, now).await? {
        gone += let_go(ch, ids, LetGo::All, now).await?;
    }
    let looked_at = deps.cache.get(LOOKED_AT_KEY).await;
    if !matches!(looked_at, Ok(None)) {
        return Ok(gone);
    }
    deps.cache
        .set(LOOKED_AT_KEY, now.to_rfc3339(), LOOK_AT_EVERY_FEED_EVERY)
        .await
        .map_err(|error| format!("The cache could not be written: {error}"))?;
    let held = feeds_with_indicators(ch, now).await?;
    // A minimum is a TAXII collection's or Google SecOps's; the others give each of their
    // indicators one confidence.
    let kept: HashMap<Uuid, i32> = sqlx::query_as::<_, (Uuid, i32)>(
        r#"SELECT "_id", CASE WHEN "feedType" = ANY($2) THEN 0 ELSE "minimumConfidence" END
           FROM "ThreatIntelFeed" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(held.iter().map(|feed| feed.ids.1).collect::<Vec<Uuid>>())
    .bind(vec![feed_types::LIST, feed_types::CROWDSEC])
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The feeds could not be read: {error}"))?
    .into_iter()
    .collect();
    for feed in held {
        let which = match kept.get(&feed.ids.1).copied().map(i64::from) {
            None => LetGo::All,
            Some(minimum) if (1..minimum).contains(&feed.lowest_confidence) => {
                LetGo::Below(minimum)
            }
            Some(_) => continue,
        };
        gone += let_go(ch, feed.ids, which, now).await?;
    }
    Ok(gone)
}

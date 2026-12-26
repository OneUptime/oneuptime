//! A streaming AWS account's readings, kept from its Firehose metric stream (Node's
//! `Server/Utils/CloudConnection/CloudStreamReadings.ts`, #9690, #15723).
//!
//! - The AWS Firehose ingest (`ou-ingest`) notes, for each datapoint of a key metric a resource's
//!   readings keep, the minute's summary (`count`, `sum`, `min`, `max`), merged once per minute
//!   into its five-minute period (`CLOUD_STREAM_READINGS_PERIOD_MS`) in the server's cache, its
//!   Valkey or its own, plus each account and Region's newest minute of *any* metric.
//! - The AWS connection read (`ou-domain-core`) loads the settled five-minute periods
//!   (`CLOUD_STREAM_READINGS_SETTLE_MS` after period end), computes each metric's read statistic
//!   (`Average`, `Sum`, `Maximum`, `Minimum`, `SampleCount`), and leaves those health/headline
//!   metrics to the stream only for accounts and Regions whose streamed readings are fresh
//!   (`CLOUD_STREAM_READINGS_FRESH_MS`).

use crate::aws_catalog::{key_metric_of_stored_name, DEFAULT_PERIOD_SECONDS};
use crate::cloud_health_catalog::{is_reading_key_of_type, reading_key};
use crate::discovery::cloud_monitored::MonitoredResource;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::{
    CacheBackend, CacheError, CacheScript, CacheStructures, OwnKeys, ScriptAnswer, ScriptInput,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The read's period: the readings a stream's minutes make (`CLOUD_STREAM_READINGS_PERIOD_MS`).
pub const CLOUD_STREAM_READINGS_PERIOD_MS: i64 = DEFAULT_PERIOD_SECONDS * 1000;

/// How long after a period ends its minutes have all arrived (`CLOUD_STREAM_READINGS_SETTLE_MS`).
pub const CLOUD_STREAM_READINGS_SETTLE_MS: i64 = 5 * 60 * 1000;

/// How recent the newest minute of an account and Region's metrics must be for the read to leave
/// its readings to the stream (`CLOUD_STREAM_READINGS_FRESH_MS`).
pub const CLOUD_STREAM_READINGS_FRESH_MS: i64 = 10 * 60 * 1000;

/// How long a period's readings are kept (`CLOUD_STREAM_READINGS_TTL_SECONDS`).
pub const CLOUD_STREAM_READINGS_TTL_SECONDS: i64 = 40 * 60;

/// The periods a read looks through, the newest first (`CLOUD_STREAM_READINGS_LOOKBACK_MS`).
pub const CLOUD_STREAM_READINGS_LOOKBACK_MS: i64 = 30 * 60 * 1000;

/// Minutes of one five-minute period.
const MINUTES_PER_PERIOD: usize = 5;

/// The namespace of the keys, Node's (`CloudStreamReadings.ts`).
const NAMESPACE: &str = "cloud-stream-readings";

/// How many fields are merged in one step (`MAX_FIELDS_PER_MERGE`).
const MAX_FIELDS_PER_MERGE: usize = 1000;

/// Merges a batch of one-minute summaries into the period `KEYS[1]`, each of its five minutes at
/// most once, and lets it expire `ARGV[1]` seconds after (`CLOUD_STREAM_READINGS_MERGE_SCRIPT`).
/// Of each summary: its field, which minute of the period it is, its count, sum, min and max.
static MERGE: CacheScript = CacheScript::new(
    r#"for i = 2, #ARGV, 6 do
  local field = ARGV[i]
  local minute = tonumber(ARGV[i + 1])
  local count = tonumber(ARGV[i + 2])
  local sum = tonumber(ARGV[i + 3])
  local low = tonumber(ARGV[i + 4])
  local high = tonumber(ARGV[i + 5])
  local stored = redis.call('HGET', KEYS[1], field)
  local minutes = '00000'
  if stored then
    local parts = {}
    for part in string.gmatch(stored, '[^,]+') do table.insert(parts, part) end
    minutes = parts[1]
    count = count + tonumber(parts[2])
    sum = sum + tonumber(parts[3])
    low = math.min(low, tonumber(parts[4]))
    high = math.max(high, tonumber(parts[5]))
  end
  if string.sub(minutes, minute, minute) ~= '1' then
    minutes = string.sub(minutes, 1, minute - 1) .. '1' .. string.sub(minutes, minute + 1)
    redis.call('HSET', KEYS[1], field, minutes .. ',' .. string.format('%.17g', count) .. ',' .. string.format('%.17g', sum) .. ',' .. string.format('%.17g', low) .. ',' .. string.format('%.17g', high))
  end
end
redis.call('EXPIRE', KEYS[1], ARGV[1])
return 1"#,
    merge,
);

/// Keeps each account and Region's newest minute in `KEYS[1]`, which expires `ARGV[1]` seconds
/// after: a late or duplicate delivery never moves it back (`CLOUD_STREAM_READINGS_NEWEST_SCRIPT`).
static NEWEST: CacheScript = CacheScript::new(
    r#"for i = 2, #ARGV, 2 do
  local stored = redis.call('HGET', KEYS[1], ARGV[i])
  if not stored or tonumber(ARGV[i + 1]) > tonumber(stored) then
    redis.call('HSET', KEYS[1], ARGV[i], ARGV[i + 1])
  end
end
redis.call('EXPIRE', KEYS[1], ARGV[1])
return 1"#,
    |own, input| {
        let key = input.key(1);
        for [source, minute] in input.args_from(2).as_chunks::<2>().0 {
            if minute.parse().unwrap_or(0) > own.hget_number(key, source)? {
                own.hset(key, source, minute)?;
            }
        }
        own.expire(key, input.seconds(1));
        Ok(ScriptAnswer::Integer(1))
    },
);

fn merge(own: &mut OwnKeys<'_>, input: ScriptInput<'_>) -> Result<ScriptAnswer, CacheError> {
    let key = input.key(1);
    for [field, place, count, sum, min, max] in input.args_from(2).as_chunks::<6>().0 {
        let number = |text: &str| text.parse::<f64>().unwrap_or(0.0);
        let index = place.parse::<usize>().unwrap_or(1).saturating_sub(1);
        let minute = StreamedReadingPeriod {
            minutes: only_minute(index),
            count: number(count),
            sum: number(sum),
            min: number(min),
            max: number(max),
        };
        let stored = read_streamed_reading_period(own.hget(key, field)?.as_deref());
        let merged = merge_periods(stored.as_ref(), minute);
        own.hset(key, field, write_streamed_reading_period(&merged))?;
    }
    own.expire(key, input.seconds(1));
    Ok(ScriptAnswer::Integer(1))
}

/// One minute of one series of a resource's reading (`StreamedReadingMinute`).
#[derive(Debug, Clone, PartialEq)]
pub struct StreamedReadingMinute {
    /// Resource identifier (`CloudResource.resourceIdentifier`), lower case.
    pub identifier: String,
    /// Resource type (e.g. `"AWS::EC2::Instance"`).
    pub resource_type: String,
    /// Reading key (`getCloudReadingKey`), e.g. `"aws/ec2/cpuutilization"`.
    pub key: String,
    /// Canonical lowercase dimension signature (`"name=value\n..."`).
    pub series: String,
    /// AWS account ID.
    pub account_id: String,
    /// AWS region.
    pub region: String,
    /// Start of the minute in Unix milliseconds.
    pub minute_ms: i64,
    /// Sample count in the minute.
    pub count: f64,
    /// Sum of observations in the minute.
    pub sum: f64,
    /// Minimum observation in the minute.
    pub min: f64,
    /// Maximum observation in the minute.
    pub max: f64,
}

/// What a five-minute period of one series holds (`StreamedReadingPeriod`).
#[derive(Debug, Clone, PartialEq)]
pub struct StreamedReadingPeriod {
    /// 5-character `'0'`/`'1'` flag string, one character per minute of the period.
    pub minutes: String,
    pub count: f64,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
}

/// Account and Region source delivered by a metric stream, with its newest datapoint minute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamedReadingSource {
    pub account_id: String,
    pub region: String,
    pub newest_ms: Option<i64>,
}

/// One reading assembled from settled streamed periods.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamedReadingValue {
    pub value: f64,
    pub time: String,
}

/// Readings collected for one resource from settled streamed periods.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamedCollectedReadings {
    pub provider: String,
    pub resource_type: String,
    pub readings: BTreeMap<String, StreamedReadingValue>,
}

/// Outcome of loading streamed readings for one connection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadedStreamedReadings {
    /// Readings keyed by lowercase `CloudResource.resourceIdentifier`.
    pub readings: HashMap<String, StreamedCollectedReadings>,
    /// Lowercase `"{account}|{region}"` sources with a minute noted within
    /// [`CLOUD_STREAM_READINGS_FRESH_MS`].
    pub fresh_sources: HashSet<String>,
}

/// Converts one streamed minute of a key metric's series into a [`StreamedReadingMinute`],
/// returning `None` if the resource's type does not keep a reading of this metric or the minute
/// holds no finite value (`toStreamedReadingMinute`).
#[allow(clippy::too_many_arguments)]
pub fn to_streamed_reading_minute(
    resource: &MonitoredResource,
    metric_name: &str,
    dimensions: &BTreeMap<String, String>,
    minute_ms: i64,
    count: f64,
    sum: f64,
    min: Option<f64>,
    max: Option<f64>,
) -> Option<StreamedReadingMinute> {
    let key = reading_key("aws", metric_name)?;
    if !is_reading_key_of_type("aws", &resource.resource_type, &key)
        || !count.is_finite()
        || count <= 0.0
        || !sum.is_finite()
    {
        return None;
    }

    let average = sum / count;
    let series = dimensions
        .iter()
        .map(|(name, value)| format!("{}={}", name.to_lowercase(), value.to_lowercase()))
        .collect::<Vec<_>>()
        .join("\n");

    Some(StreamedReadingMinute {
        identifier: resource.identifier().to_lowercase(),
        resource_type: resource.resource_type.clone(),
        key,
        series,
        account_id: resource.account_id.clone(),
        region: resource.region.clone(),
        minute_ms,
        count,
        sum,
        min: min.filter(|v| v.is_finite()).unwrap_or(average),
        max: max.filter(|v| v.is_finite()).unwrap_or(average),
    })
}

/// The five-minute period start containing `minute_ms` (`getStreamedReadingPeriodStart`).
pub fn streamed_reading_period_start(minute_ms: i64) -> i64 {
    minute_ms.div_euclid(CLOUD_STREAM_READINGS_PERIOD_MS) * CLOUD_STREAM_READINGS_PERIOD_MS
}

/// Canonical source key `"{account}|{region}"` in lower case (`getStreamedReadingSource`).
pub fn streamed_reading_source(account_id: &str, region: &str) -> String {
    format!("{}|{}", account_id.trim(), region.trim()).to_lowercase()
}

/// Valkey hash key for a connection's five-minute period (`getStreamedReadingsPeriodKey`).
pub fn streamed_readings_period_key(connection_id: &str, period_start: i64) -> String {
    format!("{NAMESPACE}-{connection_id}-{period_start}")
}

/// Valkey hash key for a connection's newest minutes per source (`getStreamedReadingsSourcesKey`).
pub fn streamed_readings_sources_key(connection_id: &str) -> String {
    format!("{NAMESPACE}-sources-{connection_id}")
}

/// Hash field inside a period hash (`getStreamedReadingField`).
pub fn streamed_reading_field(minute: &StreamedReadingMinute) -> String {
    let digest = hex::encode(Sha256::digest(minute.series.as_bytes()));
    format!(
        "{}|{}|{}|{}",
        minute.identifier,
        minute.key,
        &digest[..12],
        minute.resource_type
    )
}

fn parse_field(field: &str) -> Option<(&str, &str, &str)> {
    let mut parts = field.split('|');
    let identifier = parts.next()?;
    let key = parts.next()?;
    let _series_hash = parts.next()?;
    let resource_type = parts.next()?;
    if parts.next().is_some() || identifier.is_empty() || key.is_empty() {
        return None;
    }
    Some((identifier, key, resource_type))
}

/// Serializes a [`StreamedReadingPeriod`] as it is stored (`writeStreamedReadingPeriod`).
pub fn write_streamed_reading_period(period: &StreamedReadingPeriod) -> String {
    format!(
        "{},{},{},{},{}",
        period.minutes, period.count, period.sum, period.min, period.max
    )
}

/// Parses a stored period string (`readStreamedReadingPeriod`); `None` for malformed values.
pub fn read_streamed_reading_period(value: Option<&str>) -> Option<StreamedReadingPeriod> {
    let value = value?;
    let parts: Vec<&str> = value.split(',').collect();
    if parts.len() != 5 || parts[0].len() != MINUTES_PER_PERIOD {
        return None;
    }
    let count: f64 = parts[1].parse().ok()?;
    let sum: f64 = parts[2].parse().ok()?;
    let min: f64 = parts[3].parse().ok()?;
    let max: f64 = parts[4].parse().ok()?;
    if ![count, sum, min, max].iter().all(|v| v.is_finite()) || count <= 0.0 {
        return None;
    }
    Some(StreamedReadingPeriod {
        minutes: parts[0].to_string(),
        count,
        sum,
        min,
        max,
    })
}

fn minute_index_in_period(minute_ms: i64) -> usize {
    let offset = minute_ms - streamed_reading_period_start(minute_ms);
    usize::try_from(offset.div_euclid(60_000))
        .unwrap_or(0)
        .min(MINUTES_PER_PERIOD - 1)
}

/// The flags of a period of which one minute has come, the one at `index`.
fn only_minute(index: usize) -> String {
    let flag = |minute| if minute == index { '1' } else { '0' };
    (0..MINUTES_PER_PERIOD).map(flag).collect()
}

/// Merges one minute into its series' five-minute period (`mergeStreamedReadingMinute`): a minute
/// already marked in the period changes nothing.
pub fn merge_streamed_reading_minute(
    stored: Option<&StreamedReadingPeriod>,
    minute: &StreamedReadingMinute,
) -> StreamedReadingPeriod {
    let alone = StreamedReadingPeriod {
        minutes: only_minute(minute_index_in_period(minute.minute_ms)),
        count: minute.count,
        sum: minute.sum,
        min: minute.min,
        max: minute.max,
    };
    merge_periods(stored, alone)
}

/// `stored` and one more `minute`, as a period of its own.
fn merge_periods(
    stored: Option<&StreamedReadingPeriod>,
    minute: StreamedReadingPeriod,
) -> StreamedReadingPeriod {
    let Some(stored) = stored else {
        return minute;
    };
    let flags = || stored.minutes.chars().zip(minute.minutes.chars());
    if flags().any(|flags| flags == ('1', '1')) {
        return stored.clone();
    }
    let has_come = |(before, now)| if before == '1' { before } else { now };
    StreamedReadingPeriod {
        minutes: flags().map(has_come).collect(),
        count: minute.count + stored.count,
        sum: minute.sum + stored.sum,
        min: minute.min.min(stored.min),
        max: minute.max.max(stored.max),
    }
}

/// Computes the CloudWatch read statistic across one period's series (`readStreamedStatistic`).
pub fn read_streamed_statistic(statistic: &str, periods: &[StreamedReadingPeriod]) -> Option<f64> {
    if periods.is_empty() {
        return None;
    }
    let mut count = 0.0f64;
    let mut sum = 0.0f64;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for period in periods {
        count += period.count;
        sum += period.sum;
        min = min.min(period.min);
        max = max.max(period.max);
    }
    match statistic {
        "Sum" => Some(sum),
        "SampleCount" => Some(count),
        "Average" => (count > 0.0).then_some(sum / count),
        "Maximum" => Some(max),
        "Minimum" => Some(min),
        _ => None,
    }
}

fn iso_ms(time_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(time_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

struct NewestSettled {
    identifier: String,
    key: String,
    resource_type: String,
    period_start: i64,
    series: Vec<StreamedReadingPeriod>,
}

/// Computes per-resource readings from stored five-minute period hashes (`readStreamedReadings`),
/// selecting for each resource and reading key the newest period settled by
/// [`CLOUD_STREAM_READINGS_SETTLE_MS`].
pub fn read_streamed_readings(
    periods: &BTreeMap<i64, HashMap<String, String>>,
    now: DateTime<Utc>,
) -> HashMap<String, StreamedCollectedReadings> {
    let settled_before = now.timestamp_millis() - CLOUD_STREAM_READINGS_SETTLE_MS;
    let mut newest: HashMap<String, NewestSettled> = HashMap::new();

    for (&period_start, fields) in periods {
        if period_start + CLOUD_STREAM_READINGS_PERIOD_MS > settled_before {
            continue;
        }
        for (field, value) in fields {
            let Some((identifier, key, resource_type)) = parse_field(field) else {
                continue;
            };
            let Some(period) = read_streamed_reading_period(Some(value.as_str())) else {
                continue;
            };
            let reading = format!("{identifier}\n{key}");
            match newest.get_mut(&reading) {
                Some(known) if known.period_start > period_start => {}
                Some(known) if known.period_start == period_start => {
                    known.series.push(period);
                }
                _ => {
                    newest.insert(
                        reading,
                        NewestSettled {
                            identifier: identifier.to_string(),
                            key: key.to_string(),
                            resource_type: resource_type.to_string(),
                            period_start,
                            series: vec![period],
                        },
                    );
                }
            }
        }
    }

    let mut collected: HashMap<String, StreamedCollectedReadings> = HashMap::new();
    for entry in newest.into_values() {
        let Some(stored_metric) =
            key_metric_of_stored_name(&format!("amazonaws.com/{}", entry.key))
        else {
            continue;
        };
        let Some(value) = read_streamed_statistic(&stored_metric.metric.statistic, &entry.series)
            .filter(|v| v.is_finite())
        else {
            continue;
        };
        let resource_entry =
            collected
                .entry(entry.identifier)
                .or_insert_with(|| StreamedCollectedReadings {
                    provider: "aws".to_string(),
                    resource_type: entry.resource_type,
                    readings: BTreeMap::new(),
                });
        resource_entry.readings.insert(
            entry.key,
            StreamedReadingValue {
                value,
                time: iso_ms(entry.period_start),
            },
        );
    }
    collected
}

/// Accounts and Regions (`"{account}|{region}"` in lower case) whose stream noted a minute of any
/// metric within [`CLOUD_STREAM_READINGS_FRESH_MS`] (`getFreshStreamedReadingSources`).
pub fn fresh_streamed_reading_sources(
    newest_minutes: &HashMap<String, String>,
    now: DateTime<Utc>,
) -> HashSet<String> {
    let fresh_since = now.timestamp_millis() - CLOUD_STREAM_READINGS_FRESH_MS;
    let mut fresh = HashSet::new();
    for (source, value) in newest_minutes {
        if let Ok(minute_ms) = value.trim().parse::<f64>() {
            if minute_ms.is_finite() && minute_ms >= fresh_since as f64 {
                fresh.insert(source.to_lowercase());
            }
        }
    }
    fresh
}

/// Records one Firehose delivery's reading minutes and source freshness in the server's `cache`
/// (`CloudStreamReadings.noteDelivery`). Failures are logged and never fail the delivery.
pub async fn note_delivery(
    cache: &dyn CacheBackend,
    connection_id: &str,
    minutes: &[StreamedReadingMinute],
    sources: &[StreamedReadingSource],
) {
    if minutes.is_empty() && sources.is_empty() {
        return;
    }

    let mut by_period: BTreeMap<i64, Vec<&StreamedReadingMinute>> = BTreeMap::new();
    let mut newest: BTreeMap<String, i64> = BTreeMap::new();

    for minute in minutes {
        let period_start = streamed_reading_period_start(minute.minute_ms);
        by_period.entry(period_start).or_default().push(minute);
        let source = streamed_reading_source(&minute.account_id, &minute.region);
        newest
            .entry(source)
            .and_modify(|existing| *existing = (*existing).max(minute.minute_ms))
            .or_insert(minute.minute_ms);
    }

    for delivered in sources {
        let Some(newest_ms) = delivered.newest_ms.filter(|&ms| ms > 0) else {
            continue;
        };
        let source = streamed_reading_source(&delivered.account_id, &delivered.region);
        newest
            .entry(source)
            .and_modify(|existing| *existing = (*existing).max(newest_ms))
            .or_insert(newest_ms);
    }

    if newest.is_empty() {
        return;
    }

    if let Err(error) = keep(cache, connection_id, &by_period, &newest).await {
        tracing::warn!(
            "Cloud stream {connection_id}: its resources' readings could not be kept: {error}"
        );
    }
}

/// Keeps the minutes of each period, then the newest minute of each account and Region.
async fn keep(
    cache: &dyn CacheBackend,
    connection_id: &str,
    by_period: &BTreeMap<i64, Vec<&StreamedReadingMinute>>,
    newest: &BTreeMap<String, i64>,
) -> Result<(), CacheError> {
    let ttl = || std::iter::once(CLOUD_STREAM_READINGS_TTL_SECONDS.to_string());
    for (period_start, minutes) in by_period {
        let key = streamed_readings_period_key(connection_id, *period_start);
        for minutes in minutes.chunks(MAX_FIELDS_PER_MERGE) {
            let minutes = minutes.iter().flat_map(|minute| {
                let place = minute_index_in_period(minute.minute_ms) + 1;
                let numbers = [minute.count, minute.sum, minute.min, minute.max];
                [streamed_reading_field(minute), place.to_string()]
                    .into_iter()
                    .chain(numbers.map(|number| number.to_string()))
            });
            let args = ttl().chain(minutes).collect();
            cache.run_script(&MERGE, vec![key.clone()], args).await?;
        }
    }
    let sources = newest
        .iter()
        .flat_map(|(source, minute_ms)| [source.clone(), minute_ms.to_string()]);
    let args = ttl().chain(sources).collect();
    let key = streamed_readings_sources_key(connection_id);
    cache.run_script(&NEWEST, vec![key], args).await?;
    Ok(())
}

/// Loads settled streamed readings and fresh sources for `connection_id` at `now`
/// (`CloudStreamReadings.load`). Failures are logged and return empty so the read falls back to
/// CloudWatch.
pub async fn load(
    cache: &dyn CacheBackend,
    connection_id: &str,
    now: DateTime<Utc>,
) -> LoadedStreamedReadings {
    let newest_period = streamed_reading_period_start(now.timestamp_millis());
    let oldest = now.timestamp_millis() - CLOUD_STREAM_READINGS_LOOKBACK_MS;
    let mut period_starts = Vec::new();
    let mut start = newest_period;
    while start >= oldest {
        period_starts.push(start);
        start -= CLOUD_STREAM_READINGS_PERIOD_MS;
    }

    let kept = async {
        let sources_key = streamed_readings_sources_key(connection_id);
        let newest_minutes = cache.hash_entries(&sources_key).await?;
        let mut periods = BTreeMap::new();
        for period_start in period_starts {
            let key = streamed_readings_period_key(connection_id, period_start);
            periods.insert(period_start, cache.hash_entries(&key).await?);
        }
        Ok::<_, CacheError>((newest_minutes, periods))
    };
    match kept.await {
        Ok((newest_minutes, periods)) => LoadedStreamedReadings {
            readings: read_streamed_readings(&periods, now),
            fresh_sources: fresh_streamed_reading_sources(&newest_minutes, now),
        },
        Err(error) => {
            tracing::warn!(
                "Cloud connection {connection_id}: its streams' readings could not be read, so this read reads them from CloudWatch: {error}"
            );
            LoadedStreamedReadings::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aws_catalog::stored_metric_name;
    use ou_cache::testing::{each_server_cache, ValkeyAway};
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const ACCOUNT: &str = "123456789012";
    const REGION: &str = "us-east-1";
    const MINUTE: i64 = 60_000;

    fn period_ms() -> i64 {
        DateTime::parse_from_rfc3339("2026-11-19T12:00:00.000Z")
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(0)
    }

    fn alb() -> Result<MonitoredResource, Box<dyn std::error::Error>> {
        let attrs = BTreeMap::from([
            ("Namespace".to_string(), "AWS/ApplicationELB".to_string()),
            (
                "Dimensions.LoadBalancer".to_string(),
                "app/checkout/50dc6c495c0c9188".to_string(),
            ),
            ("resource.cloud.account.id".to_string(), ACCOUNT.to_string()),
            ("resource.cloud.region".to_string(), REGION.to_string()),
        ]);
        MonitoredResource::of(
            &stored_metric_name("AWS/ApplicationELB", "RequestCount"),
            &attrs,
        )
        .ok_or_else(|| "expected ALB resource".into())
    }

    fn alb_minute(
        resource: &MonitoredResource,
        metric: &str,
        minute: i64,
        count: f64,
        sum: f64,
        min: Option<f64>,
        max: Option<f64>,
    ) -> Result<StreamedReadingMinute, Box<dyn std::error::Error>> {
        let dims = BTreeMap::from([(
            "LoadBalancer".to_string(),
            "app/checkout/50dc6c495c0c9188".to_string(),
        )]);
        to_streamed_reading_minute(
            resource,
            &stored_metric_name("AWS/ApplicationELB", metric),
            &dims,
            period_ms() + minute * MINUTE,
            count,
            sum,
            min,
            max,
        )
        .ok_or_else(|| "expected reading minute".into())
    }

    #[test]
    fn minute_conversion_period_merge_and_statistics_match_node() -> TestResult {
        let resource = alb()?;
        let m = alb_minute(
            &resource,
            "RequestCount",
            2,
            1.0,
            120.0,
            Some(120.0),
            Some(120.0),
        )?;
        assert_eq!(m.key, "aws/applicationelb/requestcount");
        assert_eq!(m.series, "loadbalancer=app/checkout/50dc6c495c0c9188");

        // Metric not kept for readings is dropped.
        assert!(to_streamed_reading_minute(
            &resource,
            &stored_metric_name("AWS/ApplicationELB", "NewConnectionCount"),
            &BTreeMap::new(),
            period_ms(),
            1.0,
            4.0,
            Some(4.0),
            Some(4.0),
        )
        .is_none());

        // Non-finite or missing min/max fall back to average.
        let avg_fallback = alb_minute(
            &resource,
            "TargetResponseTime",
            0,
            4.0,
            2.0,
            Some(f64::NAN),
            Some(f64::INFINITY),
        )?;
        assert_eq!((avg_fallback.min, avg_fallback.max), (0.5, 0.5));

        // Duplicate minute merges idempotently.
        let m3 = alb_minute(
            &resource,
            "RequestCount",
            3,
            1.0,
            100.0,
            Some(100.0),
            Some(100.0),
        )?;
        let once = merge_streamed_reading_minute(None, &m3);
        let twice = merge_streamed_reading_minute(Some(&once), &m3);
        assert_eq!(once.minutes, "00010");
        assert_eq!(once, twice);

        // Statistics across multiple series.
        let periods = vec![
            StreamedReadingPeriod {
                minutes: "11111".to_string(),
                count: 10.0,
                sum: 50.0,
                min: 1.0,
                max: 9.0,
            },
            StreamedReadingPeriod {
                minutes: "11111".to_string(),
                count: 30.0,
                sum: 30.0,
                min: 0.0,
                max: 4.0,
            },
        ];
        assert_eq!(read_streamed_statistic("Sum", &periods), Some(80.0));
        assert_eq!(read_streamed_statistic("SampleCount", &periods), Some(40.0));
        assert_eq!(read_streamed_statistic("Average", &periods), Some(2.0));
        assert_eq!(read_streamed_statistic("Maximum", &periods), Some(9.0));
        assert_eq!(read_streamed_statistic("Minimum", &periods), Some(0.0));
        Ok(())
    }

    /// What a stream delivered is read number for number, by a server with a Valkey and by one
    /// without: a minute that comes again counts once, and a late one moves nothing back.
    #[tokio::test]
    async fn what_a_stream_delivered_is_read_with_and_without_valkey() -> TestResult {
        let resource = alb()?;
        let period = period_ms();
        let now = DateTime::<Utc>::from_timestamp_millis(period + 12 * MINUTE)
            .ok_or("invalid timestamp")?;
        let source = |minute: i64| StreamedReadingSource {
            account_id: ACCOUNT.to_string(),
            region: REGION.to_string(),
            newest_ms: Some(period + minute * MINUTE),
        };
        let mut requests = Vec::new();
        for (minute, sum) in [100.0, 120.0, 80.0, 110.0, 90.0].into_iter().enumerate() {
            let minute = i64::try_from(minute)?;
            let (min, max) = (Some(sum), Some(sum));
            requests.push(alb_minute(
                &resource,
                "RequestCount",
                minute,
                1.0,
                sum,
                min,
                max,
            )?);
        }
        let time = "TargetResponseTime";
        let errors = "HTTPCode_Target_5XX_Count";
        let mut others = Vec::new();
        for (metric, minute, count, sum, min, max) in [
            (time, 0, 3.0, 0.30000000000000004, 0.1, 0.2),
            (time, 2, 7.0, 1.4, 0.05, 0.6),
            (time, 2, 7.0, 1.4, 0.05, 0.6),
            (time, 6, 1.0, 1e-7, 1e-7, 1e-7),
            (
                errors,
                4,
                1.0,
                12_345_678_901.0,
                12_345_678_901.0,
                12_345_678_901.0,
            ),
        ] {
            let minute = alb_minute(&resource, metric, minute, count, sum, Some(min), Some(max));
            others.push(minute?);
        }

        let mut read = Vec::new();
        for cache in each_server_cache().await? {
            let connection = Uuid::new_v4().to_string();
            for _ in 0..3 {
                note_delivery(cache.as_ref(), &connection, &requests, &[source(3)]).await;
            }
            note_delivery(cache.as_ref(), &connection, &[], &[source(1)]).await;
            note_delivery(cache.as_ref(), &connection, &others, &[]).await;
            let sources_key = streamed_readings_sources_key(&connection);
            let sources = cache.hash_entries(&sources_key).await?;
            let newest = (period + 6 * MINUTE).to_string();
            assert_eq!(sources.get(&format!("{ACCOUNT}|{REGION}")), Some(&newest));
            read.push(load(cache.as_ref(), &connection, now).await);

            cache.delete(&sources_key).await?;
            for start in [period, period + 5 * MINUTE] {
                let key = streamed_readings_period_key(&connection, start);
                cache.delete(&key).await?;
            }
        }
        for loaded in &read {
            let readings = loaded.readings.get(&resource.identifier().to_lowercase());
            let requests =
                readings.and_then(|of_it| of_it.readings.get("aws/applicationelb/requestcount"));
            let all = StreamedReadingValue {
                value: 500.0,
                time: iso_ms(period),
            };
            assert_eq!(requests, Some(&all));
            let is_fresh = loaded
                .fresh_sources
                .contains(&format!("{ACCOUNT}|{REGION}"));
            assert!(is_fresh);
            assert_eq!(loaded, &read[0], "both read the same");
        }

        // Nothing is read while a Valkey is away, and the delivery goes on.
        note_delivery(&ValkeyAway, "1", &requests, &[source(3)]).await;
        let nothing = LoadedStreamedReadings::default();
        assert_eq!(load(&ValkeyAway, "1", now).await, nothing);
        Ok(())
    }
}

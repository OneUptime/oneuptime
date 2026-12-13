//! Today's AI usage counted in Valkey, under Node's keys, with Node's scripts: what one
//! server counts, another reads.

use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{TimeZone, Utc};
use fred::interfaces::{KeysInterface, LuaInterface};
use fred::types::Value as ValkeyValue;
use ou_ai::daily_usage::{
    day_id, lane_key, marker_key, project_key, AiDailyUsageCall, AiDailyUsageCounter,
    AI_DAILY_USAGE_TTL_SECONDS,
};
use ou_ai::governance::AiDailyUsageLane;
use ou_ai::store::AiDayUsage;
use ou_ai::tokens::AiTokenUsageSum;
use ou_db_pg::DbError;
use uuid::Uuid;

use crate::common::TestResult;

fn sums(model: Option<&str>, total: u64, read: u64, write: u64) -> AiTokenUsageSum {
    AiTokenUsageSum {
        total_tokens: total,
        cached_input_tokens: read,
        cache_creation_tokens: write,
        model_name: model.map(str::to_string),
    }
}

fn day(by_model: Vec<AiTokenUsageSum>, cents: i64) -> AiDayUsage {
    AiDayUsage {
        by_model,
        billed_cost_in_usd_cents: cents,
    }
}

#[test]
fn keys_are_nodes() {
    let project = Uuid::from_u128(9);
    let now = Utc
        .with_ymd_and_hms(2026, 12, 3, 23, 59, 59)
        .single()
        .unwrap_or_default();
    assert_eq!(day_id(now), "2026-12-03");
    assert_eq!(
        project_key(project, "2026-12-03"),
        format!("ai:daily-usage:2026-12-03:project:{project}")
    );
    assert_eq!(
        lane_key(project, AiDailyUsageLane::Incident, "2026-12-03"),
        Some(format!("ai:daily-usage:2026-12-03:incident:{project}"))
    );
    assert_eq!(
        lane_key(project, AiDailyUsageLane::Alert, "d"),
        Some(format!("ai:daily-usage:d:alert:{project}"))
    );
    assert_eq!(lane_key(project, AiDailyUsageLane::Project, "d"), None);
    assert_eq!(marker_key("k"), "k:summed");
}

#[tokio::test]
async fn without_valkey_every_check_sums_the_ai_logs() -> TestResult {
    let counter = AiDailyUsageCounter::without_valkey();
    assert!(format!("{counter:?}").contains("on_valkey: false"));
    let project = Uuid::new_v4();
    counter
        .record_call(&AiDailyUsageCall {
            project_id: project,
            now: Utc::now(),
            model_name: None,
            total_tokens: 5,
            cached_input_tokens: 0,
            cache_creation_tokens: 0,
            billed_cost_in_usd_cents: 0,
            lanes: Vec::new(),
        })
        .await;
    let never = || async { Err::<AiDayUsage, DbError>(DbError::Database("not asked".into())) };
    assert_eq!(
        counter.read_project_day(project, Utc::now(), never).await?,
        None
    );
    let never_lane =
        || async { Err::<Vec<AiTokenUsageSum>, DbError>(DbError::Database("not asked".into())) };
    assert_eq!(
        counter
            .read_lane_day(project, AiDailyUsageLane::Incident, Utc::now(), never_lane)
            .await?,
        None
    );
    // A client that never connected is no Valkey either.
    let unconnected = fred::types::Builder::default_centralized().build()?;
    let counter = AiDailyUsageCounter::on_valkey(unconnected);
    let never = || async { Err::<AiDayUsage, DbError>(DbError::Database("not asked".into())) };
    assert_eq!(
        counter.read_project_day(project, Utc::now(), never).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn the_day_is_counted_in_valkey_as_node_counts_it() -> TestResult {
    ou_testkit::trace_everything();
    let client = ou_testkit::or_skip!(valkey().await?);
    let counter = AiDailyUsageCounter::on_valkey(client.clone());
    assert!(format!("{counter:?}").contains("on_valkey: true"));
    let project = Uuid::new_v4();
    let now = Utc::now();
    let key = project_key(project, &day_id(now));
    let incident_key =
        lane_key(project, AiDailyUsageLane::Incident, &day_id(now)).ok_or("no key")?;

    // A call before the day's hash is built is left to the AI Logs.
    let call = AiDailyUsageCall {
        project_id: project,
        now,
        model_name: Some("acme-model".to_string()),
        total_tokens: 100,
        cached_input_tokens: 10,
        cache_creation_tokens: 4,
        billed_cost_in_usd_cents: 3,
        lanes: vec![AiDailyUsageLane::Incident, AiDailyUsageLane::Project],
    };
    counter.record_call(&call).await;
    assert!(hash_of(&client, &key).await?.is_empty());

    // The first check builds it from the AI Logs.
    let sums_asked = AtomicUsize::new(0);
    let summed = || async {
        sums_asked.fetch_add(1, Ordering::SeqCst);
        Ok(day(
            vec![sums(Some("acme-model"), 1000, 100, 0), sums(None, 50, 0, 0)],
            40,
        ))
    };
    assert_eq!(
        counter.read_project_day(project, now, summed).await?,
        Some((900 + 10 + 50, 40))
    );
    let hash = hash_of(&client, &key).await?;
    assert_eq!(
        hash.get("t:\"acme-model\"").map(String::as_str),
        Some("1000")
    );
    assert_eq!(
        hash.get("r:\"acme-model\"").map(String::as_str),
        Some("100")
    );
    assert_eq!(hash.get("w:\"acme-model\""), None);
    assert_eq!(hash.get("t:null").map(String::as_str), Some("50"));
    assert_eq!(hash.get("c").map(String::as_str), Some("40"));
    assert_eq!(hash.get("n").map(String::as_str), Some("1"));
    let ttl: i64 = client.ttl(&key).await?;
    assert!(ttl > 0 && ttl <= i64::try_from(AI_DAILY_USAGE_TTL_SECONDS)?);
    let marker_ttl: i64 = client.pttl(marker_key(&key)).await?;
    assert!(marker_ttl > 0 && marker_ttl <= 60_000);

    // A completed call is counted in the hashes that exist, on every server at once.
    counter.record_call(&call).await;
    let hash = hash_of(&client, &key).await?;
    assert_eq!(
        hash.get("t:\"acme-model\"").map(String::as_str),
        Some("1100")
    );
    assert_eq!(
        hash.get("r:\"acme-model\"").map(String::as_str),
        Some("110")
    );
    assert_eq!(hash.get("w:\"acme-model\"").map(String::as_str), Some("4"));
    assert_eq!(hash.get("c").map(String::as_str), Some("43"));
    // The lane's hash is not there yet: nothing is counted in it.
    assert!(hash_of(&client, &incident_key).await?.is_empty());

    // Within the minute the count is read, and the AI Logs are not summed.
    let not_again =
        || async { Err::<AiDayUsage, DbError>(DbError::Database("summed again".into())) };
    assert_eq!(
        counter.read_project_day(project, now, not_again).await?,
        Some((986 + 11 + 5 + 50, 43))
    );
    assert_eq!(sums_asked.load(Ordering::SeqCst), 1);

    // A minute on, the AI Logs are summed again: a field below them is raised, none lowered.
    let _: i64 = client.del(marker_key(&key)).await?;
    let raised = || async { Ok(day(vec![sums(Some("acme-model"), 1050, 120, 0)], 41)) };
    assert_eq!(
        counter.read_project_day(project, now, raised).await?,
        Some((1100 - 120 - 4 + 12 + 5 + 50, 43))
    );
    let hash = hash_of(&client, &key).await?;
    assert_eq!(
        hash.get("t:\"acme-model\"").map(String::as_str),
        Some("1100")
    );
    assert_eq!(
        hash.get("r:\"acme-model\"").map(String::as_str),
        Some("120")
    );

    // A sum that fails then leaves the count as it is.
    let _: i64 = client.del(marker_key(&key)).await?;
    let failing = || async { Err::<AiDayUsage, DbError>(DbError::Database("down".into())) };
    assert_eq!(
        counter.read_project_day(project, now, failing).await?,
        Some((1100 - 120 - 4 + 12 + 5 + 50, 43))
    );

    // A lane: built from its own sum, without cents; then calls in it are counted there.
    let lane_sum = || async { Ok(vec![sums(Some("acme-model"), 200, 0, 0)]) };
    assert_eq!(
        counter
            .read_lane_day(project, AiDailyUsageLane::Incident, now, lane_sum)
            .await?,
        Some(200)
    );
    counter.record_call(&call).await;
    let lane = hash_of(&client, &incident_key).await?;
    assert_eq!(
        lane.get("t:\"acme-model\"").map(String::as_str),
        Some("300")
    );
    assert_eq!(lane.get("c"), None);
    let no_lane = || async { Ok(Vec::new()) };
    assert_eq!(
        counter
            .read_lane_day(project, AiDailyUsageLane::Project, now, no_lane)
            .await?,
        None
    );
    let failing_lane =
        || async { Err::<Vec<AiTokenUsageSum>, DbError>(DbError::Database("down".into())) };
    let alert_key = lane_key(project, AiDailyUsageLane::Alert, &day_id(now)).ok_or("no key")?;
    assert_eq!(
        counter
            .read_lane_day(project, AiDailyUsageLane::Alert, now, failing_lane)
            .await,
        Err(DbError::Database("down".into()))
    );
    assert!(hash_of(&client, &alert_key).await?.is_empty());

    // A call with nothing to count, and one with only cents.
    let mut nothing = call.clone();
    (
        nothing.total_tokens,
        nothing.cached_input_tokens,
        nothing.cache_creation_tokens,
    ) = (0, 0, 0);
    nothing.billed_cost_in_usd_cents = 0;
    counter.record_call(&nothing).await;
    nothing.billed_cost_in_usd_cents = 2;
    counter.record_call(&nothing).await;
    assert_eq!(
        hash_of(&client, &key).await?.get("c").map(String::as_str),
        Some("48")
    );

    // A field Node wrote without JSON is the model's name as written; fields the hash keeps
    // for itself count for nothing.
    let other = Uuid::new_v4();
    let other_key = project_key(other, &day_id(now));
    let _: ValkeyValue = client
        .eval(
            "redis.call('HSET', KEYS[1], 't:raw-name', '7', 'r:raw-name', 'x', 'n', '1', 'zz', '5') return redis.call('SET', KEYS[2], '1', 'PX', 60000)",
            vec![other_key.clone(), marker_key(&other_key)],
            Vec::<String>::new(),
        )
        .await?;
    let not_asked = || async { Err::<AiDayUsage, DbError>(DbError::Database("not asked".into())) };
    assert_eq!(
        counter.read_project_day(other, now, not_asked).await?,
        Some((7, 0))
    );
    // Every key the test made goes, the markers with their hashes.
    for hash in [key, incident_key, other_key] {
        let _: i64 = client.del(vec![marker_key(&hash), hash]).await?;
    }
    Ok(())
}

#[tokio::test]
async fn valkey_that_fails_is_no_valkey() -> TestResult {
    ou_testkit::trace_everything();
    let client = ou_testkit::or_skip!(valkey().await?);
    let counter = AiDailyUsageCounter::on_valkey(client.clone());
    let project = Uuid::new_v4();
    let now = Utc::now();
    let key = project_key(project, &day_id(now));

    // The day's key holds something that is not a hash: the read fails, and the AI Logs
    // decide, twice in the minute (logged once).
    let _: () = client.set(&key, "text", None, None, false).await?;
    for _ in 0..2 {
        let never = || async { Err::<AiDayUsage, DbError>(DbError::Database("not asked".into())) };
        assert_eq!(counter.read_project_day(project, now, never).await?, None);
    }
    // A call cannot be counted in it either; nothing fails.
    counter
        .record_call(&AiDailyUsageCall {
            project_id: project,
            now,
            model_name: None,
            total_tokens: 1,
            cached_input_tokens: 0,
            cache_creation_tokens: 0,
            billed_cost_in_usd_cents: 0,
            lanes: Vec::new(),
        })
        .await;
    let _: i64 = client.del(&key).await?;

    // The hash cannot be kept: this check uses the AI Logs' sum.
    let spoiler = client.clone();
    let spoiled_key = key.clone();
    let summed = || async move {
        let _: () = spoiler
            .set(&spoiled_key, "text", None, None, false)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(day(vec![sums(None, 30, 0, 0)], 2))
    };
    assert_eq!(
        counter.read_project_day(project, now, summed).await?,
        Some((30, 2))
    );
    let _: i64 = client.del(&key).await?;
    let _: i64 = client.del(marker_key(&key)).await?;
    Ok(())
}

#[tokio::test]
async fn a_script_valkey_has_not_seen_is_sent_once() -> TestResult {
    let client = ou_testkit::or_skip!(valkey().await?);
    let script = format!("return '{}'", Uuid::new_v4());
    for _ in 0..2 {
        let answer =
            AiDailyUsageCounter::run_script(&client, &script, Vec::new(), Vec::new()).await?;
        assert!(matches!(
            answer,
            ValkeyValue::String(_) | ValkeyValue::Bytes(_)
        ));
    }
    Ok(())
}

/// A client of the test Valkey; `None` when there is none to test on.
pub async fn valkey() -> Result<Option<fred::clients::Client>, Box<dyn std::error::Error>> {
    use fred::interfaces::ClientLike;
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let client =
        fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?).build()?;
    tokio::time::timeout(std::time::Duration::from_secs(10), client.init()).await??;
    Ok(Some(client))
}

/// The fields of the hash `key`, as Valkey holds them.
pub async fn hash_of(
    client: &fred::clients::Client,
    key: &str,
) -> Result<std::collections::BTreeMap<String, String>, Box<dyn std::error::Error>> {
    use fred::interfaces::LuaInterface;
    let flat: Vec<String> = client
        .eval(
            "return redis.call('HGETALL', KEYS[1])",
            vec![key],
            Vec::<String>::new(),
        )
        .await?;
    Ok(flat
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[field, value]| (field.clone(), value.clone()))
        .collect())
}

/// Node's running counters, as its source holds them.
const NODE_COUNTER: &str =
    include_str!("../../../../../packages/Common/Server/Utils/AI/AiDailyUsageCounter.ts");

#[test]
fn the_counters_scripts_are_nodes_to_the_byte() {
    // Valkey keeps a script by the SHA-1 of its text: one byte apart, and the two servers
    // would each load their own.
    for (name, script) in [
        (
            "AI_DAILY_USAGE_READ_SCRIPT",
            ou_ai::daily_usage::AI_DAILY_USAGE_READ_SCRIPT,
        ),
        (
            "AI_DAILY_USAGE_MERGE_SCRIPT",
            ou_ai::daily_usage::AI_DAILY_USAGE_MERGE_SCRIPT,
        ),
        (
            "AI_DAILY_USAGE_RECORD_SCRIPT",
            ou_ai::daily_usage::AI_DAILY_USAGE_RECORD_SCRIPT,
        ),
    ] {
        let declared = format!("export const {name}: string = `{script}`;");
        assert!(NODE_COUNTER.contains(&declared), "{name} is not Node's");
    }
    for (constant, is_rusts) in [
        (
            "AI_DAILY_USAGE_KEY_PREFIX: string = \"ai:daily-usage:\";",
            ou_ai::daily_usage::AI_DAILY_USAGE_KEY_PREFIX == "ai:daily-usage:",
        ),
        (
            "AI_DAILY_USAGE_RECONCILE_EVERY_MS: number = 60 * 1000;",
            ou_ai::daily_usage::AI_DAILY_USAGE_RECONCILE_EVERY_MS == 60 * 1000,
        ),
        (
            "AI_DAILY_USAGE_TTL_SECONDS: number = 48 * 60 * 60;",
            ou_ai::daily_usage::AI_DAILY_USAGE_TTL_SECONDS == 48 * 60 * 60,
        ),
    ] {
        assert!(is_rusts && NODE_COUNTER.contains(constant), "{constant}");
    }
}

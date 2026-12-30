//! How full Valkey is, on OneUptime Health > Capacity and in its capacity plan (#17055).

use chrono::{Duration, Utc};
use ou_admin::capacity_plan::{
    read_capacity_plan, CapacityPlanFit, CapacityPlanReason, ScaleProfileName,
};
use ou_admin::instance_capacity::{CapacityCheck, CapacityState, CapacityValkey, ValkeyReading};
use ou_admin::instance_capacity_read::{
    read_capacity_answer_from, read_valkey_memory, CapacitySources,
};
use ou_admin::HealthSettings;
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;
use tokio::io::{copy, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

use crate::support::TestResult;

/// The memory a Valkey says it uses, and its `maxmemory`.
#[derive(Clone, Copy)]
struct Memory {
    used: u64,
    max: u64,
}

/// What Valkey answered, with `memory` for its own if it is what `INFO` says; none while the
/// rest of that answer is still to come.
fn said(answer: &[u8], memory: Memory) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(answer);
    let Some((length, info)) = text
        .split_once("\r\n")
        .filter(|(_, info)| info.starts_with("# ") || info.starts_with("txt:# "))
    else {
        return Some(answer.to_vec());
    };
    let (kind, length) = length.split_at(1);
    let info = info.get(..length.parse().ok()?)?;
    let info: Vec<String> = info
        .split("\r\n")
        .map(|line| match line.split_once(':') {
            Some(("used_memory", _)) => format!("used_memory:{}", memory.used),
            Some(("maxmemory", _)) => format!("maxmemory:{}", memory.max),
            _ => line.to_string(),
        })
        .collect();
    let info = info.join("\r\n");
    Some(format!("{kind}{}\r\n{info}\r\n", info.len()).into_bytes())
}

/// One connection to the Valkey at `valkey`, which says that its memory is `memory`.
async fn carry(near: TcpStream, valkey: String, memory: Memory) -> std::io::Result<()> {
    let (mut asks, mut answers) = near.into_split();
    let (mut from_valkey, mut to_valkey) = TcpStream::connect(valkey).await?.into_split();
    let asking = tokio::spawn(async move { copy(&mut asks, &mut to_valkey).await });
    let mut held = Vec::new();
    while from_valkey.read_buf(&mut held).await? > 0 {
        if let Some(said) = said(&held, memory) {
            answers.write_all(&said).await?;
            held.clear();
        }
    }
    asking.abort();
    Ok(())
}

/// The test's Valkey, but for the memory it says it has: its own limit is every test's.
async fn valkey_with(
    memory: Memory,
) -> Result<Option<ValkeyCacheBackend>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let mut url = url::Url::parse(&url)?;
    let valkey = format!(
        "{}:{}",
        url.host_str().unwrap_or("127.0.0.1"),
        url.port().unwrap_or(6379)
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((near, _)) = listener.accept().await {
            tokio::spawn(carry(near, valkey.clone(), memory));
        }
    });
    let _ = url.set_host(Some("127.0.0.1"));
    let _ = url.set_port(Some(port));
    Ok(Some(ValkeyCacheBackend::connect(url.as_str()).await?))
}

#[tokio::test]
async fn how_full_valkey_is_moves_the_capacity_page_and_the_plan() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Acme', 'acme')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    // 1 GB of telemetry a day, which `small` has room for.
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling" ("version", "projectId", "day", "productType", "dataIngestedInGB", "totalCostInUSD", "primaryEntityId", "createdAt")
           VALUES (1, $1, 'Yesterday', 'Logs', 1, 0, $2, $3)"#,
    )
    .bind(project)
    .bind(Uuid::new_v4())
    .bind(Utc::now() - Duration::days(1))
    .execute(&pool)
    .await?;
    let env = EnvSource::from_pairs([
        ("KUBERNETES_SERVICE_HOST", "10.0.0.1"),
        ("ONEUPTIME_SCALE", "small"),
        ("ONEUPTIME_SCALE_PROFILE", "small"),
    ]);
    let settings = HealthSettings::from_env(&env, false);

    // What the last Node release says of each reading.
    for (used, state, fit, takes_the_next) in [
        (20, CapacityState::Healthy, CapacityPlanFit::Ok, false),
        (90, CapacityState::NearLimit, CapacityPlanFit::Over, true),
    ] {
        let memory = Memory {
            used: used * 1_000_000,
            max: 100_000_000,
        };
        let Some(valkey) = valkey_with(memory).await? else {
            return Ok(());
        };
        assert_eq!(
            read_valkey_memory(&valkey).await,
            vec![ValkeyReading {
                instance: CapacityValkey::Valkey,
                used_bytes: Some(memory.used as f64),
                max_bytes: Some(memory.max as f64),
            }]
        );
        let sources = CapacitySources {
            pool: Some(&pool),
            valkey: Some(&valkey),
            clickhouse: None,
            settings: &settings,
        };
        let answer = read_capacity_answer_from(&sources).await;
        let shown = answer
            .results
            .iter()
            .find(|result| result.check == CapacityCheck::ValkeyMemory)
            .ok_or("Valkey's memory")?;
        assert_eq!(shown.state, state);
        assert_eq!(
            shown.valkey.as_ref().and_then(|valkey| valkey.percent),
            Some(used as f64)
        );
        let plan = read_capacity_plan(&sources, None, &settings.plan_install).await;
        let row = plan
            .fits
            .iter()
            .find(|row| row.resource == "valkey-memory")
            .ok_or("Valkey's memory in the plan")?;
        assert_eq!(row.fit, fit);
        assert_eq!(plan.current, Some(ScaleProfileName::Small));
        if takes_the_next {
            assert_eq!(plan.recommended, Some(ScaleProfileName::Medium));
            assert_eq!(plan.reason, CapacityPlanReason::Limits);
        }
    }

    // The default Docker Compose install has no Valkey, so there is nothing to read.
    let answer = read_capacity_answer_from(&CapacitySources {
        pool: Some(&pool),
        valkey: None,
        clickhouse: None,
        settings: &settings,
    })
    .await;
    assert_eq!(answer.results[0].check, CapacityCheck::ValkeyMemory);
    assert!(answer.results[0].is_not_applicable);
    Ok(())
}

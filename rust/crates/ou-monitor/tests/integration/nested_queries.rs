//! The deepest PromQL a monitor may ask, evaluated on a thread with a server's stack: each level of
//! it is a step of that stack, and one that runs out of room ends the process.

use chrono::{Duration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_monitor::metric_formula::evaluate_promql_query;
use ou_testkit::block_on_a_server_thread;
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use uuid::Uuid;

/// A ClickHouse that answers every query with one point of a metric: its address.
async fn clickhouse(at: i64) -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    let row = json!({"tsMs": at, "value": 2.5, "attributes": {"job": "api"}}).to_string();
    tokio::spawn(async move {
        while let Ok((mut connection, _)) = listener.accept().await {
            let answer = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{row}\n",
                row.len() + 1
            );
            tokio::spawn(async move {
                let _ = connection.read(&mut [0; 16 * 1024]).await;
                let _ = connection.write_all(answer.as_bytes()).await;
            });
        }
    });
    Ok(address)
}

#[test]
fn the_deepest_query_that_is_read_is_evaluated() -> Result<(), Box<dyn std::error::Error>> {
    let nestings = [
        ("(", ")"),
        ("-", ""),
        ("", " + up"),
        ("", " * 2"),
        ("1 ^ ", ""),
        ("abs(", ")"),
        ("sum(", ")"),
    ];
    for (before, after) in nestings {
        let evaluated = block_on_a_server_thread(move || async move {
            let now = Utc::now();
            let address = clickhouse(now.timestamp_millis() - 1_000).await?;
            let client = ClickHouseClient::new(ClickHouseConfig::new(address))
                .map_err(std::io::Error::other)?;
            let mut refusals = 0;
            for levels in (1..200).rev() {
                let query = format!("{}up{}", before.repeat(levels), after.repeat(levels));
                let start = now - Duration::minutes(5);
                match evaluate_promql_query(&client, Uuid::nil(), &query, start, now, &[]).await {
                    Ok(result) => return Ok((levels, refusals, result.series.len())),
                    Err(error) if error.to_string().contains("nested too deeply") => refusals += 1,
                    Err(error) => return Err(std::io::Error::other(error.to_string())),
                }
            }
            Err(std::io::Error::other("no level was read"))
        })??;
        let (levels, refusals, series) = evaluated;
        assert!(levels >= 60, "{before}up{after}: {levels} levels");
        assert!(
            refusals > 0 && series == 1,
            "{before}up{after}: {series} series"
        );
    }
    Ok(())
}

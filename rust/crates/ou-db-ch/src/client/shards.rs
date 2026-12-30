//! Which of its two tables an insert names (#22080).
//!
//! Each of OneUptime's tables is two: `LogItemV3Local` keeps the rows of a shard, and `LogItemV3`,
//! a Distributed table, hands the rows inserted into it out to the shards. With one shard, which is
//! how OneUptime comes, there is nothing to hand out, and rows go straight into the table that
//! keeps them. That stores a batch once, however often it is sent.
//!
//! ClickHouse waits a moment for more inserts into the same table, other servers' too, and writes
//! them as one part, so that it has few to merge. It also remembers what it has stored: a server
//! sends a batch again when no answer came, and it may have been stored all the same. The table
//! that keeps the rows remembers each batch of a write. A Distributed table hands on all of the
//! write as one block, so that only the whole is remembered: of two servers' batches written
//! together, each one sent again by itself was stored a second time.
//!
//! With several shards the Distributed table is needed. ClickHouse then knows a batch again only
//! when it had written it alone.

use super::{ClickHouseClient, ClickHouseError};
use crate::schema::is_analytics_table;
use crate::settings::QuerySettings;
use crate::statement::{ChParamType, Statement};
use parking_lot::Mutex;
use serde::Deserialize;
use std::borrow::Cow;
use std::time::{Duration, Instant};

/// How long what ClickHouse says of its shards holds: one may be added while OneUptime runs.
const HOLDS_FOR: Duration = Duration::from_secs(60);

/// How long an insert waits for ClickHouse to say it.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// What ClickHouse last said of its shards, for all clones of a client.
#[derive(Debug, Default)]
pub(super) struct Shards {
    said: Mutex<Option<Said>>,
}

#[derive(Debug, Clone, Copy)]
struct Said {
    is_one: bool,
    at: Instant,
}

/// The answer to the question for them.
#[derive(Debug, Deserialize)]
struct ShardCount {
    shards: u64,
}

impl ClickHouseClient {
    /// The table that an insert of rows of `table` names: the one that keeps them, while there is
    /// one shard, or else `table` itself.
    pub(super) async fn table_to_insert_into<'a>(&self, table: &'a str) -> Cow<'a, str> {
        if is_analytics_table(table) && self.has_one_shard().await {
            Cow::Owned(format!("{table}Local"))
        } else {
            Cow::Borrowed(table)
        }
    }

    /// Whether the tables are on one shard. ClickHouse is asked once a minute. While it does not
    /// answer, what it said before holds. Before it said anything there may be several.
    async fn has_one_shard(&self) -> bool {
        let Some(cluster) = &self.config.cluster else {
            return false;
        };
        let said = *self.shards.said.lock();
        if let Some(said) = said.filter(|said| said.at.elapsed() < HOLDS_FOR) {
            return said.is_one;
        }
        let answer = tokio::time::timeout(ANSWERS_WITHIN, self.count_shards(cluster)).await;
        let is_one = match (answer, said) {
            (Ok(Ok(shards)), _) => shards == 1,
            (_, Some(said)) => said.is_one,
            // Not kept: the next insert asks again.
            (_, None) => return false,
        };
        *self.shards.said.lock() = Some(Said {
            is_one,
            at: Instant::now(),
        });
        is_one
    }

    async fn count_shards(&self, cluster: &str) -> Result<u64, ClickHouseError> {
        let mut question = Statement::from_sql(
            "SELECT uniqExact(shard_num) AS shards FROM system.clusters WHERE cluster = ",
        );
        question.push_param(ChParamType::String, cluster);
        let rows = self
            .query_statement_rows::<ShardCount>(&question, &QuerySettings::default())
            .await?;
        Ok(rows.first().map_or(0, |count| count.shards))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::spawn_custom_ch_server;
    use super::*;
    use crate::schema::ClickHouseBaseline;
    use crate::ClickHouseConfig;
    use std::sync::Arc;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// A ClickHouse with as many shards as `shards` says, or, with none, one that cannot say; and
    /// what it was asked: `asked` for the shards of a cluster, and the table of each insert.
    struct Fake {
        shards: Arc<Mutex<Option<u64>>>,
        seen: Arc<Mutex<Vec<String>>>,
        client: ClickHouseClient,
    }

    impl Fake {
        async fn new(cluster: Option<&str>, shards: Option<u64>) -> TestResult<Self> {
            let shards = Arc::new(Mutex::new(shards));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let (say, see) = (Arc::clone(&shards), Arc::clone(&seen));
            let (url, _server) = spawn_custom_ch_server(move |line, body| {
                if body.contains("system.clusters") {
                    let is_ours = line.contains("=prod");
                    see.lock()
                        .push(if is_ours { "asked" } else { line }.to_string());
                    return match *say.lock() {
                        Some(shards) => (
                            "200 OK",
                            format!("{{\"shards\":\"{shards}\"}}\n").into_bytes(),
                        ),
                        None => ("500 Internal Server Error", b"Code: 999.".to_vec()),
                    };
                }
                let table = line
                    .split_once("query=INSERT+INTO+")
                    .and_then(|(_, rest)| rest.split_once("+FORMAT+JSONEachRow"))
                    .map_or(line, |(table, _)| table);
                see.lock().push(table.to_string());
                ("200 OK", Vec::new())
            })
            .await?;
            let mut config = ClickHouseConfig::new(url);
            config.cluster = cluster.map(str::to_string);
            Ok(Self {
                shards,
                seen,
                client: ClickHouseClient::new(config)?,
            })
        }

        /// Inserts a row of `table`, and answers what ClickHouse was asked for it.
        async fn insert(&self, table: &str) -> TestResult<Vec<String>> {
            self.client
                .insert_json_each_row_bytes(table, b"{\"a\":1}\n")
                .await?;
            Ok(std::mem::take(&mut *self.seen.lock()))
        }

        /// What ClickHouse said of its shards was a minute ago.
        fn a_minute_later(&self) -> TestResult {
            let mut said = self.client.shards.said.lock();
            let said = said.as_mut().ok_or("ClickHouse said nothing yet")?;
            said.at = said.at.checked_sub(HOLDS_FOR).ok_or("a minute")?;
            Ok(())
        }
    }

    #[tokio::test]
    async fn rows_go_straight_into_their_table_until_there_is_a_second_shard() -> TestResult {
        let clickhouse = Fake::new(Some("prod"), Some(1)).await?;
        assert_eq!(
            clickhouse.insert("LogItemV3").await?,
            ["asked", "LogItemV3Local"]
        );
        // It is not asked again for a minute, whichever clone of the client inserts.
        assert_eq!(clickhouse.insert("SpanItemV3").await?, ["SpanItemV3Local"]);
        clickhouse
            .client
            .clone()
            .insert_json_each_row_bytes("LogItemV3", b"{\"a\":1}\n")
            .await?;
        assert_eq!(
            std::mem::take(&mut *clickhouse.seen.lock()),
            ["LogItemV3Local"]
        );
        // A table that is not one of the two halves is named as it is.
        for table in ["ou_ch_schema_migrations", "LogItemV3Local"] {
            assert_eq!(clickhouse.insert(table).await?, [table]);
        }

        *clickhouse.shards.lock() = Some(2);
        assert_eq!(clickhouse.insert("LogItemV3").await?, ["LogItemV3Local"]);
        clickhouse.a_minute_later()?;
        assert_eq!(
            clickhouse.insert("LogItemV3").await?,
            ["asked", "LogItemV3"]
        );
        assert_eq!(clickhouse.insert("SpanItemV3").await?, ["SpanItemV3"]);
        Ok(())
    }

    #[tokio::test]
    async fn what_clickhouse_said_last_holds_while_it_does_not_answer() -> TestResult {
        let clickhouse = Fake::new(Some("prod"), None).await?;
        // It never said: there may be several shards, and the next insert asks again.
        for _ in 0..2 {
            assert_eq!(
                clickhouse.insert("LogItemV3").await?,
                ["asked", "LogItemV3"]
            );
        }
        *clickhouse.shards.lock() = Some(1);
        assert_eq!(
            clickhouse.insert("LogItemV3").await?,
            ["asked", "LogItemV3Local"]
        );
        *clickhouse.shards.lock() = None;
        clickhouse.a_minute_later()?;
        assert_eq!(
            clickhouse.insert("LogItemV3").await?,
            ["asked", "LogItemV3Local"]
        );
        assert_eq!(clickhouse.insert("LogItemV3").await?, ["LogItemV3Local"]);
        Ok(())
    }

    #[tokio::test]
    async fn without_its_cluster_a_client_inserts_through_the_distributed_table() -> TestResult {
        let clickhouse = Fake::new(None, Some(1)).await?;
        assert_eq!(clickhouse.insert("LogItemV3").await?, ["LogItemV3"]);
        // Nor does it when ClickHouse has no cluster of that name.
        let clickhouse = Fake::new(Some("prod"), Some(0)).await?;
        assert_eq!(
            clickhouse.insert("LogItemV3").await?,
            ["asked", "LogItemV3"]
        );
        Ok(())
    }

    #[test]
    fn each_table_rows_are_inserted_into_has_the_one_that_keeps_them() -> TestResult {
        let objects = ClickHouseBaseline::embedded()?.objects();
        let distributed = objects.iter().filter(|object| object.is_distributed());
        let mut tables = 0;
        for table in distributed {
            let keeps = format!("{}Local", table.name());
            let is_there = objects
                .iter()
                .any(|object| object.name() == keeps && !object.is_distributed());
            assert!(is_there, "{keeps}");
            tables += 1;
        }
        assert!(tables > 0);
        Ok(())
    }
}

//! The settings that go with every read, and which of them a server knows.
//!
//! ClickHouse refuses a statement with a setting that it does not know, and a ClickHouse of one's
//! own may be older than one of these. The read it refuses for that is sent again without the
//! settings it lacks, and so is every read after it for a while. A server that knows them all, as
//! the one that OneUptime comes with does, is never asked about them.

use super::{is_read_statement, with_credentials, ClickHouseClient};
use ou_config::ClickHouseReadEndpoint;
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use reqwest::header::HeaderMap;
use reqwest::{RequestBuilder, Response};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// What ClickHouse is told with every statement that reads, so that whether it answers, and how
/// fast, tells nothing of a row the caller may not read.
pub const READ_SETTINGS: [(&str, &str); 3] = [
    // It works the conditions out in the order they are written, the project's first. In an order
    // of its own that one comes last, as the rows are sorted by it.
    ("allow_reorder_prewhere_conditions", "0"),
    // It works one condition out after the other, each on the rows that those before it leave.
    ("enable_multiple_prewhere_read_steps", "1"),
    // It does not hand ten patterns and more to Hyperscan, which refuses some of those that
    // ClickHouse compiles, when it comes to a row.
    ("allow_hyperscan", "0"),
];

/// The first ClickHouse that knows all of [`READ_SETTINGS`].
const KNOWS_THEM_ALL: &str = "24.10";

/// How long it holds that a server lacks a setting. It may have been upgraded since, so the next
/// read is sent with all of them again.
const HOLDS_FOR: Duration = Duration::from_secs(600);

/// How long a read waits for its server to say which settings it has.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// Which of [`READ_SETTINGS`] the servers lack, by their URL: for every client of this process, as
/// some are made for one read alone.
static LACKED: Mutex<BTreeMap<String, Lacked>> = parking_lot::const_mutex(BTreeMap::new());

struct Lacked {
    names: Vec<&'static str>,
    said_at: Instant,
}

/// The settings that a read goes with which is sent to the server at `url`.
pub(super) fn of_server(url: &str) -> Vec<(&'static str, &'static str)> {
    let servers = LACKED.lock();
    let lacked = servers.get(url);
    let lacked = lacked.filter(|lacked| lacked.said_at.elapsed() < HOLDS_FOR);
    let has = |name| !lacked.is_some_and(|lacked| lacked.names.contains(&name));
    READ_SETTINGS
        .into_iter()
        .filter(|(name, _)| has(*name))
        .collect()
}

/// Whether an answer with `headers` is ClickHouse's refusal of a setting that it does not know
/// (`UNKNOWN_SETTING`).
fn names_an_unknown_setting(headers: &HeaderMap) -> bool {
    let code = headers.get("X-ClickHouse-Exception-Code");
    code.is_some_and(|code| code.as_bytes() == b"115")
}

impl ClickHouseClient {
    /// The settings that a read sent to the primary goes with, for a caller that sends its reads
    /// there itself: [`READ_SETTINGS`], without those that the primary lacks.
    pub fn primary_read_settings(&self) -> Vec<(&'static str, &'static str)> {
        of_server(&self.config.url)
    }

    /// Whether the primary, which answered a read of such a caller with `headers`, refused it for
    /// one of these settings. The read can then be sent once more, as
    /// [`Self::primary_read_settings`] leaves that one out from now on.
    pub async fn primary_lacks_a_read_setting(&self, headers: &HeaderMap) -> bool {
        names_an_unknown_setting(headers) && self.learns_what_it_lacks(None).await
    }

    /// Sends the request that `make` makes, which runs `sql`. A read that is refused for one of
    /// [`READ_SETTINGS`] is made and sent once more, without those that its server lacks.
    pub(super) async fn send(
        &self,
        sql: &str,
        make: impl Fn() -> RequestBuilder,
    ) -> Result<Response, reqwest::Error> {
        let response = make().send().outside().await?;
        let is_refused = names_an_unknown_setting(response.headers()) && is_read_statement(sql);
        if is_refused && self.learns_what_it_lacks(self.read_endpoint_for(sql)).await {
            return make().send().outside().await;
        }
        Ok(response)
    }

    /// Asks the read endpoint `read` or, without one, the primary which of [`READ_SETTINGS`] it
    /// has, and whether it lacks any. Where it cannot say, the next read asks again.
    async fn learns_what_it_lacks(&self, read: Option<&ClickHouseReadEndpoint>) -> bool {
        let (setting, url, username, password) = match read {
            Some(read) => (
                "CLICKHOUSE_READ_HOST",
                &read.url,
                &read.username,
                &read.password,
            ),
            None => (
                "CLICKHOUSE_HOST",
                &self.config.url,
                &self.config.username,
                &self.config.password,
            ),
        };
        let names = READ_SETTINGS.map(|(name, _)| name);
        let question = format!(
            "SELECT name FROM system.settings WHERE name IN ('{}')",
            names.join("', '")
        );
        let request = with_credentials(self.http.post(format!("{url}/")), username, password);
        let request = request.timeout(ANSWERS_WITHIN).body(question);
        let asked = async { request.send().await?.error_for_status()?.text().await };
        let Ok(known) = asked.outside().await else {
            return false;
        };
        let is_known = |name: &&str| known.lines().any(|line| line.trim() == *name);
        let lacks: Vec<&str> = names.into_iter().filter(|name| !is_known(name)).collect();
        if lacks.is_empty() {
            return false;
        }
        let now = Lacked {
            names: lacks.clone(),
            said_at: Instant::now(),
        };
        let before = LACKED.lock().insert(url.clone(), now);
        if before.is_none_or(|before| before.names != lacks) {
            tracing::warn!(
                "The ClickHouse of {setting} does not have the settings {}, with which OneUptime \
                 keeps what a person filters by away from the rows of other projects. OneUptime \
                 reads from it without them. Upgrade it to ClickHouse {KNOWS_THEM_ALL} or later.",
                lacks.join(", ")
            );
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::spawn_custom_ch_server;
    use super::super::{ClickHouseConfig, ClickHouseError};
    use super::*;
    use crate::settings::QuerySettings;
    use crate::statement::Statement;
    use ou_runtime::testing::PrintedLog;
    use std::sync::Arc;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const ORDER: &str = "allow_reorder_prewhere_conditions";
    const STEPS: &str = "enable_multiple_prewhere_read_steps";
    const HYPERSCAN: &str = "allow_hyperscan";

    /// A ClickHouse that knows the settings `knows` names, or, with none, one that cannot say; and
    /// what it was sent: `asked` for the question, and the settings of ours that each read had.
    struct Fake {
        knows: Arc<Mutex<Option<Vec<&'static str>>>>,
        seen: Arc<Mutex<Vec<String>>>,
        url: String,
    }

    impl Fake {
        async fn new(knows: Option<Vec<&'static str>>) -> TestResult<Self> {
            let knows = Arc::new(Mutex::new(knows));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let (says, sees) = (Arc::clone(&knows), Arc::clone(&seen));
            let (url, _server) = spawn_custom_ch_server(move |line, body| {
                let known = says.lock().clone();
                if body.contains("system.settings") {
                    sees.lock().push("asked".to_string());
                    return match known {
                        Some(known) => ("200 OK", known.join("\n").into_bytes()),
                        None => ("500 Internal Server Error", b"Code: 999.".to_vec()),
                    };
                }
                let sent = |name: &&str| line.contains(&format!("{name}="));
                let ours: Vec<&str> = [ORDER, STEPS, HYPERSCAN].into_iter().filter(sent).collect();
                sees.lock().push(ours.join(" "));
                let known = known.unwrap_or_default();
                let unknown = ours.iter().find(|name| !known.contains(name));
                let unknown = unknown
                    .copied()
                    .or(sent(&"of_another").then_some("of_another"));
                let Some(unknown) = unknown else {
                    return ("200 OK", b"1\n".to_vec());
                };
                let refusal = format!(
                    "Code: 115. DB::Exception: Setting {unknown} is neither a builtin setting nor \
                     started with the prefix 'SQL_' registered for user-defined settings. \
                     (UNKNOWN_SETTING)"
                );
                let status = "404 Not Found\r\nX-ClickHouse-Exception-Code: 115";
                (status, refusal.into_bytes())
            })
            .await?;
            Ok(Self { knows, seen, url })
        }

        fn client(&self) -> TestResult<ClickHouseClient> {
            Ok(ClickHouseClient::new(ClickHouseConfig::new(
                self.url.clone(),
            ))?)
        }

        /// What it was sent since this was last asked.
        fn sent(&self) -> Vec<String> {
            std::mem::take(&mut *self.seen.lock())
        }
    }

    fn all() -> String {
        [ORDER, STEPS, HYPERSCAN].join(" ")
    }

    /// An older ClickHouse refuses a read with a setting it does not know. It is asked once which
    /// of them it knows, and every read after that, whoever sends it, goes with those alone.
    #[tokio::test]
    async fn a_read_goes_with_the_settings_that_its_server_knows() -> TestResult {
        let fake = Fake::new(Some(vec![STEPS, HYPERSCAN])).await?;
        let client = fake.client()?;
        assert_eq!(client.execute("SELECT 1").await?.trim(), "1");
        let without = [STEPS, HYPERSCAN].join(" ");
        assert_eq!(fake.sent(), [all().as_str(), "asked", without.as_str()]);

        let statement = Statement::from_sql("SELECT 1");
        let settings = QuerySettings::interactive();
        let clone = client.clone();
        clone.query_with_settings("SELECT 1", &[]).await?;
        clone.query_json_rows::<u8>("SELECT 1").await?;
        clone.execute_statement(&statement, &settings).await?;
        clone.query_readonly_json_rows::<u8>("SELECT 1", 1).await?;
        clone
            .query_statement_within_budget(&statement, &settings)
            .await?;
        let patient = client.with_request_timeout(Duration::from_secs(60))?;
        patient.execute("SELECT 1").await?;
        assert_eq!(fake.sent(), vec![without; 6]);

        client.execute("ALTER TABLE t DELETE WHERE 1").await?;
        assert_eq!(fake.sent(), [""]);
        Ok(())
    }

    /// Whichever way the first read goes out.
    #[tokio::test]
    async fn every_kind_of_read_is_sent_again() -> TestResult {
        let statement = Statement::from_sql("SELECT 1");
        let settings = QuerySettings::interactive();
        for kind in 0..4 {
            let fake = Fake::new(Some(Vec::new())).await?;
            let client = fake.client()?;
            match kind {
                0 => drop(client.query_with_settings("SELECT 1", &[]).await?),
                1 => drop(client.execute_statement(&statement, &settings).await?),
                2 => drop(client.query_readonly_json_rows::<u8>("SELECT 1", 1).await?),
                _ => drop(
                    client
                        .query_statement_within_budget(&statement, &settings)
                        .await?,
                ),
            }
            assert_eq!(fake.sent(), [all().as_str(), "asked", ""], "{kind}");
        }
        Ok(())
    }

    /// The read endpoint may have another version than the primary.
    #[tokio::test]
    async fn each_server_is_asked_for_itself() -> TestResult {
        let primary = Fake::new(Some(vec![ORDER, STEPS, HYPERSCAN])).await?;
        let replica = Fake::new(Some(vec![HYPERSCAN])).await?;
        let mut config = ClickHouseConfig::new(primary.url.clone());
        config.read_endpoint = Some(ClickHouseReadEndpoint {
            url: replica.url.clone(),
            username: "reader".to_string(),
            password: "r-key".to_string(),
        });
        let client = ClickHouseClient::new(config)?;
        for _ in 0..2 {
            client.execute("SELECT 1").await?;
            client.reading_from_primary().execute("SELECT 1").await?;
        }
        assert_eq!(
            replica.sent(),
            [all().as_str(), "asked", HYPERSCAN, HYPERSCAN]
        );
        assert_eq!(primary.sent(), [all(), all()]);
        Ok(())
    }

    /// One that is just starting cannot say what it knows: nothing is learned of that.
    #[tokio::test]
    async fn a_server_that_cannot_say_is_asked_again_with_the_next_read() -> TestResult {
        let fake = Fake::new(None).await?;
        let client = fake.client()?;
        for _ in 0..2 {
            let refused = client.execute("SELECT 1").await;
            assert!(
                matches!(&refused, Err(ClickHouseError::Http(said)) if said.contains("Code: 115")),
                "{refused:?}"
            );
            assert_eq!(fake.sent(), [all(), "asked".to_string()]);
        }
        *fake.knows.lock() = Some(vec![HYPERSCAN]);
        client.execute("SELECT 1").await?;
        assert_eq!(fake.sent(), [all().as_str(), "asked", HYPERSCAN]);
        Ok(())
    }

    /// It may have been upgraded meanwhile, while OneUptime ran on.
    #[tokio::test]
    async fn a_server_is_sent_all_again_after_a_while() -> TestResult {
        let fake = Fake::new(Some(vec![HYPERSCAN])).await?;
        let client = fake.client()?;
        client.execute("SELECT 1").await?;
        *fake.knows.lock() = Some(vec![ORDER, STEPS, HYPERSCAN]);
        client.execute("SELECT 1").await?;
        assert_eq!(fake.sent(), [all().as_str(), "asked", HYPERSCAN, HYPERSCAN]);

        if let Some(lacked) = LACKED.lock().get_mut(&fake.url) {
            let earlier = lacked.said_at.checked_sub(HOLDS_FOR);
            lacked.said_at = earlier.ok_or("the clock began too late")?;
        }
        for _ in 0..2 {
            client.execute("SELECT 1").await?;
        }
        assert_eq!(fake.sent(), [all(), all()]);
        Ok(())
    }

    /// The caller's own mistake is told as it always was.
    #[tokio::test]
    async fn a_setting_that_is_not_ours_is_refused_as_before() -> TestResult {
        let fake = Fake::new(Some(vec![ORDER, STEPS, HYPERSCAN])).await?;
        let client = fake.client()?;
        let refused = client
            .query_with_settings("SELECT 1", &[("of_another", "1")])
            .await;
        assert!(
            matches!(&refused, Err(ClickHouseError::Http(said)) if said.contains("of_another")),
            "{refused:?}"
        );
        client.execute("SELECT 1").await?;
        assert_eq!(fake.sent().last(), Some(&all()));
        Ok(())
    }

    /// Also where a client is made for each read.
    #[tokio::test]
    async fn what_a_server_does_not_know_is_said_once() -> TestResult {
        let fake = Fake::new(Some(vec![HYPERSCAN])).await?;
        let printed = PrintedLog::default();
        let listening = printed.listen(None);
        for _ in 0..3 {
            fake.client()?.execute("SELECT 1").await?;
        }
        drop(listening);
        let lines = printed.lines();
        let [line] = lines.as_slice() else {
            return Err(format!("not one line: {lines:?}").into());
        };
        for said in [ORDER, STEPS, "CLICKHOUSE_HOST", "24.10"] {
            assert!(line.contains(said), "{line}");
        }
        assert!(!line.contains(HYPERSCAN), "{line}");
        Ok(())
    }
}

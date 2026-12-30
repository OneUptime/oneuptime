//! The datastores the server looks for as it starts (#14399): one attempt to
//! reach PostgreSQL or ClickHouse, with the server's settings, and how long
//! each is asked.
//!
//! PostgreSQL holds all that checks, incidents and paging need, and the server
//! waits for it ([`postgres_step`]): meanwhile `/status/live` answers,
//! `/status/ready` says why it waits, and the log says what to check. ClickHouse
//! and Valkey it goes on without (#17777): it gives each a little time to
//! answer, and uses it as soon as it is there.

use std::time::{Duration, Instant};

use ou_app::datastore_wait::{
    until_it_is_there, with_hint, Datastore, DatastoreFailure, DatastoreWait, HintOptions,
};
use ou_app::datastores::{ask_valkey, valkey_endpoint_label};
use ou_app::{BootProgress, BootStep};
use ou_cache::CacheMode;
use ou_config::{ClickHouseSettings, DatastoreConfig, EnvSource};
use ou_db_pg::pooler::ask_as_the_server_does;
use sqlx::postgres::PgConnectOptions;
use tokio::sync::watch;

use crate::migrate::{clickhouse_client, postgres_options};

/// How long ClickHouse has to answer a server that brings its tables to this release as it
/// starts: long enough for one that starts with it.
pub(crate) const CLICKHOUSE_HAS: Duration = Duration::from_secs(15);

/// How long Valkey has to answer a server that starts.
pub(crate) const VALKEY_HAS: Duration = Duration::from_secs(5);

/// How long one attempt to reach ClickHouse may take.
const ATTEMPT_WAIT: Duration = Duration::from_secs(5);

/// How soon ClickHouse is asked again in the time it has to answer.
const ASKED_AGAIN_AFTER: Duration = Duration::from_millis(500);

/// Where the server hears of a boot that cannot go on.
pub(crate) type Fatal = Option<watch::Sender<Option<String>>>;

/// The boot step that asks PostgreSQL until it answers. What waiting cannot
/// help - a failure that cannot be placed, after three more tries, or the end
/// of the time `DATASTORE_BOOT_WAIT_TIMEOUT_MS` gives - ends the process, as
/// Node's boot ended, and Docker or Kubernetes starts it again. `/status/ready`
/// says meanwhile that it waits for PostgreSQL and why, the log also where it is
/// and what to check.
pub(crate) fn postgres_step(env: &EnvSource, wait: DatastoreWait, fatal: Fatal) -> BootStep {
    let settings = DatastoreConfig::from_env(env).postgres;
    let target = format!("{}:{}", settings.host, settings.port);
    let limit = Duration::from_millis(settings.connect_timeout_ms.max(1));
    let name = Datastore::Postgres.name();
    let env = env.clone();
    BootStep::saying(name, move |progress: BootProgress| {
        let (env, target, fatal) = (env.clone(), target.clone(), fatal.clone());
        async move {
            let ask = || {
                // With the password its file holds by now.
                let settings = DatastoreConfig::from_env(&env).postgres;
                ask_postgres(postgres_options(&settings), limit)
            };
            let waits = |in_short: &str| progress.waits_for(format!("{name}: {in_short}"));
            let answered = wait
                .until_it_answers(
                    Datastore::Postgres,
                    &target,
                    HintOptions::default(),
                    ask,
                    waits,
                )
                .await;
            match answered {
                Ok(()) => Ok(format!("{name} at {target} answers")),
                Err(ended) => {
                    let message = ended.into_message();
                    if let Some(fatal) = &fatal {
                        fatal.send_replace(Some(message.clone()));
                    }
                    Err(message)
                }
            }
        }
    })
}

/// Asks PostgreSQL as the server will: a pooler that keeps no prepared statements fails here,
/// with what to set.
pub(crate) async fn ask_postgres(
    options: PgConnectOptions,
    limit: Duration,
) -> Result<(), DatastoreFailure> {
    match tokio::time::timeout(limit, ask_as_the_server_does(&options)).await {
        Ok(answer) => answer.map_err(|err| DatastoreFailure::of_postgres(&err)),
        Err(_) => Err(no_answer(Datastore::Postgres)),
    }
}

/// Asks the ClickHouse of `settings` until it answers, for no longer than `at_most`: what is
/// wrong with it, when it does not.
pub(crate) async fn clickhouse_within(
    settings: &ClickHouseSettings,
    at_most: Duration,
) -> Result<(), String> {
    let started = Instant::now();
    loop {
        let Err(failure) = ask_clickhouse(settings).await else {
            return Ok(());
        };
        if started.elapsed() + ASKED_AGAIN_AFTER > at_most {
            return Err(failure.describe());
        }
        tokio::time::sleep(ASKED_AGAIN_AFTER).await;
    }
}

/// Asks the ClickHouse `env` names until it answers, however long that takes. The log says
/// meanwhile what is wrong with it.
pub(crate) async fn until_clickhouse_is_there(env: &EnvSource) {
    let settings = DatastoreConfig::from_env(env).clickhouse;
    let target = valkey_endpoint_label(&settings.url);
    until_it_is_there(
        Datastore::ClickHouse,
        &target,
        HintOptions::default(),
        || ask_clickhouse(&settings),
    )
    .await;
}

async fn ask_clickhouse(settings: &ClickHouseSettings) -> Result<(), DatastoreFailure> {
    let client = clickhouse_client(settings)
        .map_err(|err| DatastoreFailure::of_message(Datastore::ClickHouse, &err))?;
    // Outside OneUptime's database, which the migrations may yet make.
    let ask = client.execute_on_server("SELECT 1");
    match tokio::time::timeout(ATTEMPT_WAIT, ask).await {
        Ok(answer) => answer
            .map(drop)
            .map_err(|err| DatastoreFailure::of_clickhouse(&err)),
        Err(_) => Err(no_answer(Datastore::ClickHouse)),
    }
}

/// What a datastore answered that was asked once.
pub(crate) struct Asked {
    /// Its key in a report.
    pub key: &'static str,
    /// "ok", or why it did not answer.
    pub answer: String,
    /// What to change, if this release refuses the TLS of the datastore: waiting does not help.
    pub refused: Option<String>,
}

impl Asked {
    fn of(
        datastore: Datastore,
        target: &str,
        options: HintOptions,
        answer: Result<(), DatastoreFailure>,
    ) -> Self {
        let failure = answer.err();
        Self {
            key: match datastore {
                Datastore::Postgres => "postgres",
                Datastore::Valkey => "valkey",
                Datastore::ClickHouse => "clickhouse",
            },
            answer: failure
                .as_ref()
                .map_or_else(|| "ok".to_string(), DatastoreFailure::describe),
            refused: failure
                .filter(DatastoreFailure::is_tls_refused)
                .map(|failure| refusal(datastore, target, &failure, options)),
        }
    }
}

/// Why this release cannot use the `datastore` at `target`, with what to change: a line an update
/// reads (`CheckConnectionPooler.js`, `oneuptime update`).
pub(crate) fn refusal(
    datastore: Datastore,
    target: &str,
    failure: &DatastoreFailure,
    options: HintOptions,
) -> String {
    format!(
        "could not use {} at {target}: {}.{}",
        datastore.name(),
        failure.describe(),
        with_hint(datastore, failure, options)
    )
}

/// Asks the ClickHouse and the Valkey the settings lead to, if they lead to one, whether this
/// release can use them.
pub(crate) async fn ask_clickhouse_and_valkey(env: &EnvSource) -> Vec<Asked> {
    let clickhouse = DatastoreConfig::from_env(env).clickhouse;
    // The server says what is wrong with Valkey's settings when it starts.
    let valkey = match CacheMode::from_env(env) {
        Ok(CacheMode::Valkey { url, tls }) => Some((url, tls)),
        Ok(CacheMode::InProcess { .. }) | Err(_) => None,
    };
    let ask_valkey = async {
        let (url, tls) = valkey.as_ref()?;
        let answer = ask_valkey(url, tls).await;
        let options = HintOptions::of_valkey_url(url);
        let target = valkey_endpoint_label(url);
        Some(Asked::of(Datastore::Valkey, &target, options, answer))
    };
    let (answer, valkey) = tokio::join!(ask_clickhouse(&clickhouse), ask_valkey);
    let target = valkey_endpoint_label(&clickhouse.url);
    let options = HintOptions::default();
    let clickhouse = Asked::of(Datastore::ClickHouse, &target, options, answer);
    std::iter::once(clickhouse).chain(valkey).collect()
}

fn no_answer(datastore: Datastore) -> DatastoreFailure {
    DatastoreFailure::of_message(datastore, "it did not answer in time")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use ou_app::boot::{self, BootPolicy};
    use ou_testkit::{or_skip, TestPgDatabase, TestPgRole};
    use ou_tls::testing::{
        cases, postgres_over_tls, Certificate, Server, Speaks, TestError, Wanted,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use url::Url;

    /// What each of the certificates no datastore may show is called while the server waits, and
    /// the setting that is named with it: `CA` and `HOST` with the datastore's own name for it.
    const REFUSED: [(&str, &str, &str); 6] = [
        (
            "of another CA",
            "no CA this server trusts signed its certificate (UNABLE_TO_VERIFY_LEAF_SIGNATURE)",
            "Check {CA} in config.env (Helm: ",
        ),
        (
            "for another name",
            "its certificate is for another host: localhost is not in the cert's altnames: DNS:other.example.com (ERR_TLS_CERT_ALTNAME_INVALID)",
            "Check {HOST} in config.env (Helm: ",
        ),
        (
            "expired",
            "its certificate has expired (CERT_HAS_EXPIRED)",
            "and renew it",
        ),
        (
            "under an expired CA",
            "the CA that signed its certificate has expired (CERT_HAS_EXPIRED)",
            "own certificate in {CA} in config.env (Helm: ",
        ),
        (
            "under a CA that is not marked as one",
            "the CA that signed its certificate may not sign for servers (INVALID_PURPOSE)",
            "own certificate in {CA} in config.env (Helm: ",
        ),
        (
            "for clients",
            "its certificate is not made for a server (INVALID_PURPOSE)",
            "(serverAuth)",
        ),
    ];

    /// The settings of a PostgreSQL at one port, and of a Valkey and a ClickHouse at another, all
    /// three checked against `ca`.
    fn checked_against(ca: &str, postgres: u16, other: u16) -> EnvSource {
        EnvSource::from_pairs([
            ("DATABASE_HOST", "localhost".to_string()),
            ("DATABASE_PORT", postgres.to_string()),
            ("DATABASE_SSL_CA", ca.to_string()),
            ("DATABASE_SSL_REJECT_UNAUTHORIZED", "true".to_string()),
            ("VALKEY_HOST", "localhost".to_string()),
            ("VALKEY_PORT", other.to_string()),
            ("VALKEY_TLS_CA", ca.to_string()),
            ("CLICKHOUSE_HOST", "localhost".to_string()),
            ("CLICKHOUSE_PORT", other.to_string()),
            ("CLICKHOUSE_TLS_CA", ca.to_string()),
        ])
    }

    /// What an update hears of the three.
    async fn ask_all(env: &EnvSource) -> Vec<Asked> {
        let settings = DatastoreConfig::from_env(env).postgres;
        let target = format!("{}:{}", settings.host, settings.port);
        let answer = ask_postgres(postgres_options(&settings), ATTEMPT_WAIT).await;
        let options = HintOptions::default();
        let postgres = Asked::of(Datastore::Postgres, &target, options, answer);
        std::iter::once(postgres)
            .chain(ask_clickhouse_and_valkey(env).await)
            .collect()
    }

    /// The dates, the name or the signer of a certificate that is refused, and the setting it is
    /// about, whichever datastore shows it (#17370).
    #[tokio::test]
    async fn a_refused_certificate_is_named_with_the_setting_to_change() -> Result<(), TestError> {
        for case in cases()? {
            let postgres = postgres_over_tls(Speaks::Tls13, &case.certificate, None).await?;
            // To the others it only has to show a certificate.
            let context = Speaks::Tls13.server(&case.certificate, None)?;
            let other =
                Server::answering(context, "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await?;
            let env = checked_against(&case.ca.pem()?, postgres.port(), other.port());
            let mut keys = Vec::new();
            for asked in ask_all(&env).await {
                keys.push(asked.key);
                let Some((_, cause, setting)) = REFUSED.iter().find(|row| row.0 == case.kind)
                else {
                    assert_eq!(case.refused, None, "{}", case.kind);
                    assert_eq!(asked.refused, None, "{}, {}", case.kind, asked.key);
                    continue;
                };
                let (name, host, ca) = match asked.key {
                    "postgres" => ("PostgreSQL", "DATABASE_HOST", "DATABASE_SSL_CA"),
                    "valkey" => ("Valkey", "VALKEY_HOST", "VALKEY_TLS_CA"),
                    _ => ("ClickHouse", "CLICKHOUSE_HOST", "CLICKHOUSE_TLS_CA"),
                };
                let setting = setting.replace("{CA}", ca).replace("{HOST}", host);
                let said = asked.refused.unwrap_or_default();
                assert_eq!(asked.answer, format!("TLS failed: {cause}"), "{name}");
                assert!(
                    said.starts_with(&format!("could not use {name} at localhost:"))
                        && said.contains(&format!(": TLS failed: {cause}. Check "))
                        && said.contains(&setting),
                    "{}, {name}: {said}",
                    case.kind
                );
            }
            assert_eq!(keys, ["postgres", "clickhouse", "valkey"]);
        }
        Ok(())
    }

    /// A server that starts says on `/status/ready` what is wrong with a certificate it refuses,
    /// without the address and the names the log has (#18872).
    #[tokio::test]
    async fn a_start_that_refuses_a_certificate_says_what_is_wrong_with_it() -> Result<(), TestError>
    {
        let all = cases()?;
        for (kind, said) in [
            (
                "of another CA",
                "PostgreSQL: TLS failed: no CA this server trusts signed its certificate",
            ),
            (
                "for another name",
                "PostgreSQL: TLS failed: its certificate is for another host",
            ),
        ] {
            let case = all.iter().find(|case| case.kind == kind).ok_or(kind)?;
            let server = postgres_over_tls(Speaks::Tls13, &case.certificate, None).await?;
            let env = checked_against(&case.ca.pem()?, server.port(), server.port());
            let step = postgres_step(&env, DatastoreWait::from_env(&env), None);
            let boot = boot::start(vec![step], BootPolicy::default(), "OneUptime".to_string());
            tokio::time::timeout(Duration::from_secs(30), async {
                while boot.waiting_for().as_deref() != Some(said) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .map_err(|_| format!("{kind}: {:?}", boot.waiting_for()))?;
        }
        Ok(())
    }

    /// Node read a CA in a `TRUSTED CERTIFICATE` block (`openssl x509 -trustout`), this release
    /// does not: an update says so while the old one still runs (#17370).
    #[tokio::test]
    async fn a_ca_this_release_does_not_read_is_named() -> Result<(), TestError> {
        let certificate = Certificate::self_signed(Wanted::plain_self_signed())?;
        let server = postgres_over_tls(Speaks::Tls13, &certificate, None).await?;
        let ca = certificate
            .pem()?
            .replace("CERTIFICATE", "TRUSTED CERTIFICATE");
        let env = checked_against(&ca, server.port(), server.port());
        let mut said = Vec::new();
        for asked in ask_all(&env).await {
            let refused = asked.refused.unwrap_or_default();
            assert!(refused.contains("_CA, "), "{refused}");
            said.push(asked.answer);
        }
        assert_eq!(
            said,
            [
                "TLS failed: the CA given holds no certificate that can be read",
                "TLS failed: CLICKHOUSE_TLS_CA holds no PEM certificate",
                "TLS failed: VALKEY_TLS_CA holds no PEM certificate",
            ]
        );
        Ok(())
    }

    /// The settings of a ClickHouse at `host` and `port`.
    fn clickhouse(host: &str, port: u16) -> ClickHouseSettings {
        let port = port.to_string();
        let env = EnvSource::from_pairs([("CLICKHOUSE_HOST", host), ("CLICKHOUSE_PORT", &port)]);
        DatastoreConfig::from_env(&env).clickhouse
    }

    /// One that answers is there at once, also when it comes in the time it has; of one that does
    /// not come, the server hears what is wrong with it when that time is over.
    #[tokio::test]
    async fn clickhouse_has_its_time_to_answer() -> Result<(), Box<dyn std::error::Error>> {
        let free = TcpListener::bind("127.0.0.1:0").await?;
        let settings = clickhouse("127.0.0.1", free.local_addr()?.port());
        drop(free);
        let (started, at_most) = (Instant::now(), Duration::from_millis(1200));
        let away = clickhouse_within(&settings, at_most).await;
        assert_eq!(
            away.err().as_deref(),
            Some("connection refused (ECONNREFUSED)")
        );
        // It gives up once there is no time to ask again, however slow the machine is.
        let took = started.elapsed();
        assert!(
            took + ASKED_AGAIN_AFTER > at_most && took < Duration::from_secs(10),
            "{took:?}"
        );

        // It starts: it answers the third time it is asked.
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&asked);
        let answers = move || async move {
            match counted.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => (StatusCode::SERVICE_UNAVAILABLE, "starting"),
                _ => (StatusCode::OK, "1\n"),
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let settings = clickhouse("127.0.0.1", listener.local_addr()?.port());
        let starts = Router::new().route("/", post(answers));
        let server = tokio::spawn(async move { axum::serve(listener, starts).await });
        let there = clickhouse_within(&settings, Duration::from_secs(20)).await;
        assert_eq!(there, Ok(()));
        assert!(asked.load(Ordering::SeqCst) >= 3);
        server.abort();

        let nowhere = clickhouse("invalid host with spaces", 8123);
        assert!(clickhouse_within(&nowhere, Duration::ZERO).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_postgresql_that_answers_nothing_is_given_up_on(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let silent = TcpListener::bind("127.0.0.1:0").await?;
        let silent_port = silent.local_addr()?.port();
        let silent_task = tokio::spawn(async move {
            let _held = silent.accept().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let options = PgConnectOptions::new()
            .host("127.0.0.1")
            .port(silent_port)
            .username("postgres");
        let refused = ask_postgres(options, Duration::from_millis(30)).await;
        assert_eq!(refused, Err(no_answer(Datastore::Postgres)));
        silent_task.abort();
        Ok(())
    }

    /// A server that starts while PostgreSQL's password is rotated takes the new one once its
    /// file holds it (#17484).
    #[tokio::test]
    async fn the_wait_for_postgresql_takes_the_password_its_file_comes_to_hold(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let role = or_skip!(TestPgRole::create("the-second-password").await?);
        let db = or_skip!(TestPgDatabase::create_empty().await?);
        let url = Url::parse(db.url())?;
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("password");
        std::fs::write(&file, "the-first-password")?;
        let mut env = EnvSource::from_pairs([
            ("DATABASE_HOST", url.host_str().unwrap_or_default()),
            ("DATABASE_PORT", &url.port().unwrap_or(5432).to_string()),
            ("DATABASE_USERNAME", role.name()),
            ("DATABASE_PASSWORD_FILE", &file.to_string_lossy()),
            ("DATABASE_NAME", db.name()),
        ]);
        env.expand_secret_files()?;
        let step = postgres_step(&env, DatastoreWait::from_env(&env), None);
        let boot = boot::start(vec![step], BootPolicy::default(), "OneUptime".to_string());
        let pause = || tokio::time::sleep(Duration::from_millis(20));
        tokio::time::timeout(Duration::from_secs(60), async {
            while boot.waiting_for().as_deref() != Some("PostgreSQL: authentication failed") {
                pause().await;
            }
            std::fs::write(&file, "the-second-password")?;
            while boot.waiting_for().is_some() {
                pause().await;
            }
            Ok(())
        })
        .await?
    }
}

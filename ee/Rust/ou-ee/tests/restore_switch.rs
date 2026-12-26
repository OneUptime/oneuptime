//! The switch to the restored database at the end of a restore (`PostgresDatabases::switch_over`),
//! on a real PostgreSQL, when something goes wrong in the middle of it (#17866): it happens whole
//! or not at all, and people go on working through it.

use ou_ee::backup_postgres::{suffixed_database_name, PostgresDatabases};
use ou_testkit::{or_skip, TestPgDatabase, TestPgRole};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::sleep;

type Fallible<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Long enough for a busy machine's PostgreSQL to answer.
const WAIT: Duration = Duration::from_secs(2);

/// A live database and a restored one beside it. Each says in its table which of them it is.
struct Restore {
    live: TestPgDatabase,
    options: PgConnectOptions,
    restored: String,
    aside: String,
}

fn databases_of(options: PgConnectOptions) -> PostgresDatabases {
    let pool = PgPoolOptions::new().connect_lazy_with(options);
    PostgresDatabases::of(&pool)
}

impl Restore {
    async fn ready() -> Fallible<Option<Self>> {
        let Some(live) = TestPgDatabase::create_empty().await? else {
            return Ok(None);
        };
        let restore = Self {
            options: live.url().parse()?,
            restored: suffixed_database_name(live.name(), "_restored"),
            aside: suffixed_database_name(live.name(), "_aside"),
            live,
        };
        let databases = databases_of(restore.options.clone());
        databases.create(&restore.restored, "UTF8").await?;
        for (database, data) in [
            (restore.live.name(), "current"),
            (&restore.restored, "restored"),
        ] {
            let table = format!("CREATE TABLE data AS SELECT '{data}'::text AS name");
            restore.run_in(database, &table).await?;
        }
        Ok(Some(restore))
    }

    async fn run_in(&self, database: &str, statement: &str) -> Result<(), sqlx::Error> {
        let options = self.options.clone().database(database);
        let mut connection = PgConnection::connect_with(&options).await?;
        sqlx::raw_sql(AssertSqlSafe(statement))
            .execute(&mut connection)
            .await?;
        connection.close().await
    }

    /// The data in the database called `name`, or that there is none.
    async fn data_in(&self, name: &str) -> String {
        let options = self.options.clone().database(name);
        let read = async {
            let mut connection = PgConnection::connect_with(&options).await?;
            let data = sqlx::query_scalar("SELECT name FROM data").fetch_one(&mut connection);
            data.await
        };
        let none = |err: sqlx::Error| match err.to_string() {
            err if err.contains("does not exist") => "none".to_string(),
            err => err,
        };
        read.await.unwrap_or_else(none)
    }

    /// What the live name, the restored one and the one for the data from before stand for.
    async fn names(&self) -> [String; 3] {
        [
            self.data_in(self.live.name()).await,
            self.data_in(&self.restored).await,
            self.data_in(&self.aside).await,
        ]
    }

    /// The switch, made over a way that breaks at `breaks`.
    async fn switch_over(&self, breaks: Breaks) -> Fallible<Result<(), String>> {
        let port = way_that_breaks(self.options.clone(), breaks).await?;
        let options = self.options.clone().host("127.0.0.1").port(port);
        let databases = databases_of(options).with_switch_wait(WAIT);
        Ok(databases.switch_over(&self.restored, &self.aside).await)
    }

    async fn clean_up(&self) -> Result<(), sqlx::Error> {
        let databases = databases_of(self.options.clone());
        databases.drop(&self.restored).await?;
        databases.drop(&self.aside).await
    }
}

/// How the way to PostgreSQL breaks, once: at the first message with the words `at` in it.
#[derive(Debug, Clone)]
struct Breaks {
    at: String,
    /// Whether PostgreSQL still gets the message, and does what it asks.
    is_passed_on: bool,
    then: Then,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Then {
    /// Both sides see the connection end.
    Closes,
    /// The same, and nobody reaches PostgreSQL any more.
    ClosesForGood,
    /// PostgreSQL is not told, and goes on waiting.
    ClosesUnnoticed,
    /// Neither side is told.
    Hangs,
}

/// The port of a way to the server of `options` that breaks as told.
async fn way_that_breaks(options: PgConnectOptions, breaks: Breaks) -> io::Result<u16> {
    let server = (options.get_host().to_string(), options.get_port());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let is_broken = Arc::new(AtomicBool::new(false));
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            if breaks.then == Then::ClosesForGood && is_broken.load(Ordering::SeqCst) {
                continue;
            }
            let (server, breaks) = (server.clone(), breaks.clone());
            let is_broken = Arc::clone(&is_broken);
            tokio::spawn(async move {
                let server = TcpStream::connect(server).await?;
                pass_on(client, server, &breaks, &is_broken).await
            });
        }
    });
    Ok(port)
}

async fn pass_on(
    mut client: TcpStream,
    mut server: TcpStream,
    breaks: &Breaks,
    is_broken: &AtomicBool,
) -> io::Result<()> {
    let (mut asked, mut answered) = (vec![0; 16 * 1024], vec![0; 16 * 1024]);
    loop {
        tokio::select! {
            read = client.read(&mut asked) => {
                let message = &asked[..read?];
                if message.is_empty() {
                    return Ok(());
                }
                let is_it = String::from_utf8_lossy(message).contains(&breaks.at);
                if !is_it || is_broken.swap(true, Ordering::SeqCst) {
                    server.write_all(message).await?;
                    continue;
                }
                if breaks.is_passed_on {
                    server.write_all(message).await?;
                    server.readable().await?;
                }
                if breaks.then == Then::ClosesUnnoticed {
                    drop(client);
                }
                if matches!(breaks.then, Then::ClosesUnnoticed | Then::Hangs) {
                    sleep(WAIT * 20).await;
                }
                return Ok(());
            }
            read = server.read(&mut answered) => {
                let message = &answered[..read?];
                if message.is_empty() {
                    return Ok(());
                }
                client.write_all(message).await?;
            }
        }
    }
}

/// Whatever moment the connection breaks at before PostgreSQL has made the switch, it undoes what
/// it had done: OneUptime goes on with its current data, and so the restore says.
#[tokio::test]
async fn a_switch_that_breaks_off_was_never_made() -> Fallible<()> {
    let restore = or_skip!(Restore::ready().await?);
    let first = format!("ALTER DATABASE \"{}\"", restore.live.name());
    let second = format!("ALTER DATABASE \"{}\"", restore.restored);
    for (at, is_passed_on, then) in [
        ("BEGIN", false, Then::Closes),
        (first.as_str(), false, Then::Closes),
        (first.as_str(), true, Then::Closes),
        (second.as_str(), false, Then::Closes),
        (second.as_str(), true, Then::Closes),
        (second.as_str(), true, Then::ClosesUnnoticed),
        (second.as_str(), true, Then::Hangs),
        ("COMMIT", false, Then::Closes),
    ] {
        let breaks = Breaks {
            at: at.to_string(),
            is_passed_on,
            then,
        };
        let said = restore.switch_over(breaks.clone()).await?;
        let said = said.err().unwrap_or_default();
        let (starts, ends) = (
            "Could not switch to the restored database: ",
            ". The current database was kept.",
        );
        assert!(said.starts_with(starts), "{breaks:?}: {said}");
        assert!(said.ends_with(ends), "{breaks:?}: {said}");
        let names = restore.names().await;
        assert_eq!(names, ["current", "restored", "none"], "{breaks:?}");
    }
    restore.clean_up().await?;
    Ok(())
}

/// The connection breaks after PostgreSQL has made the switch and before its answer arrives: the
/// restore finds that it was made and goes on. Where PostgreSQL does not answer any more, the
/// restore says how to find out.
#[tokio::test]
async fn a_switch_whose_answer_is_lost_was_made() -> Fallible<()> {
    for then in [Then::Closes, Then::Hangs, Then::ClosesForGood] {
        let restore = or_skip!(Restore::ready().await?);
        let breaks = Breaks {
            at: "COMMIT".to_string(),
            is_passed_on: true,
            then,
        };
        let switched = restore.switch_over(breaks).await?;
        if then == Then::ClosesForGood {
            let said = switched.err().unwrap_or_default();
            let ends = format!(". PostgreSQL does not answer any more. If it has a database called {}, that is the data from before, and the restored data is in its place.", restore.aside);
            assert!(said.ends_with(&ends), "{said}");
        } else {
            assert_eq!(switched, Ok(()), "{then:?}");
        }
        assert_eq!(restore.names().await, ["restored", "none", "current"]);
        restore.clean_up().await?;
    }
    Ok(())
}

/// Whoever is connected, and connects again as soon as the connection ends, reads the current data
/// before the switch and the restored data after it.
#[tokio::test]
async fn people_go_on_through_a_switch() -> Fallible<()> {
    const PEOPLE: usize = 8;
    let restore = or_skip!(Restore::ready().await?);
    let (tell, mut told) = mpsc::unbounded_channel();
    let people: Vec<_> = (0..PEOPLE)
        .map(|person| {
            let (tell, options) = (tell.clone(), restore.options.clone());
            tokio::spawn(async move {
                loop {
                    let Ok(mut connection) = PgConnection::connect_with(&options).await else {
                        continue;
                    };
                    while let Ok(data) = sqlx::query_scalar::<_, String>("SELECT name FROM data")
                        .fetch_one(&mut connection)
                        .await
                    {
                        if tell.send((person, data)).is_err() {
                            return;
                        }
                        sleep(Duration::from_millis(2)).await;
                    }
                }
            })
        })
        .collect();
    let mut last = vec![String::new(); PEOPLE];
    let mut switched = false;
    while last.iter().any(|data| data != "restored") {
        let Some((person, data)) = told.recv().await else {
            break;
        };
        assert!(
            data == "restored" || last[person] != "restored",
            "person {person} went back to the {data} data"
        );
        last[person] = data;
        if !switched && last.iter().all(|data| data == "current") {
            let databases = databases_of(restore.options.clone());
            let done = databases.switch_over(&restore.restored, &restore.aside);
            assert_eq!(done.await, Ok(()));
            switched = true;
        }
    }
    assert!(switched);
    for person in people {
        person.abort();
    }
    assert_eq!(restore.names().await, ["restored", "none", "current"]);
    restore.clean_up().await?;
    Ok(())
}

/// A connection that OneUptime's user may not end, as a superuser's, keeps the live database where
/// it is, and the restore says why.
#[tokio::test]
async fn a_connection_that_may_not_be_ended_stops_the_switch() -> Fallible<()> {
    let restore = or_skip!(Restore::ready().await?);
    let role = or_skip!(TestPgRole::create("a-password-of-the-test").await?);
    let live = restore.live.name();
    let owned_by = async |owner: &str| {
        for database in [live, &restore.restored] {
            let owner = format!("ALTER DATABASE \"{database}\" OWNER TO {owner}");
            restore.run_in("postgres", &owner).await?;
        }
        Ok::<(), sqlx::Error>(())
    };
    // It may rename databases, and end nobody's connection but its own.
    let rights = format!("ALTER ROLE \"{}\" NOSUPERUSER CREATEDB", role.name());
    restore.run_in("postgres", &rights).await?;
    owned_by(&format!("\"{}\"", role.name())).await?;

    let mut administrator = PgConnection::connect_with(&restore.options).await?;
    let options = restore.options.clone().username(role.name());
    let options = options.password("a-password-of-the-test");
    // PostgreSQL itself waits for 5 seconds before it says that a database is in use, and longer
    // on a busy machine. It is asked again until the wait is over.
    let databases = databases_of(options).with_switch_wait(WAIT * 4);
    let said = databases.switch_over(&restore.restored, &restore.aside);
    let said = said.await.err().unwrap_or_default();
    owned_by("CURRENT_USER").await?;

    let starts = format!("Could not switch to the restored database: Connections to {live} did not close within 8 seconds (");
    assert!(said.starts_with(&starts), "{said}");
    assert!(said.contains(" to terminate "), "{said}");
    let ends = "). The current database was kept.";
    assert!(said.ends_with(ends), "{said}");
    administrator.ping().await?;
    let names = restore.names().await;
    assert_eq!(names, ["current", "restored", "none"]);
    drop(administrator);
    restore.clean_up().await?;
    Ok(())
}

//! An Oracle database, for code that must not block.

use crate::relay::Relay;
use crate::settings::OracleSettings;
use crate::{not_started, Bind, Login, OracleReader, ENDED, READ_ORACLE_FLAG};
use ou_database_agent::rows::Row;
use ou_http_kit::Hosts;
use std::process::Command;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{spawn_blocking, JoinHandle, JoinSet};
use tokio::time::timeout;

/// How long a database may take to say goodbye.
const PARTING: Duration = Duration::from_secs(5);

/// How long an Oracle database may take.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// For each address, to accept the client.
    pub connect: Duration,
    /// For each answer.
    pub statement: Duration,
}

/// A connection to an Oracle database, which is only read.
#[derive(Debug)]
pub struct OracleDatabase {
    asks: mpsc::Sender<Asked>,
    /// Waits for the answers, which blocks.
    reading: JoinHandle<()>,
    /// Carries the connection, for as long as it is kept.
    _carried: JoinSet<()>,
}

#[derive(Debug)]
struct Asked {
    sql: String,
    binds: Vec<Bind>,
    max_rows: usize,
    answer: oneshot::Sender<Result<Vec<Row>, String>>,
}

impl OracleDatabase {
    /// Signs in to the database that `settings` name, from a process of this program started with
    /// [`READ_ORACLE_FLAG`]. `hosts` says where each host is, those too that a listener sends the
    /// client on to.
    pub async fn open(
        settings: &OracleSettings,
        hosts: &dyn Hosts,
        limits: Limits,
    ) -> Result<Self, String> {
        let program = std::env::current_exe().map_err(|error| not_started(&error))?;
        let mut command = Command::new(program);
        command.arg(READ_ORACLE_FLAG);
        Self::open_through(command, settings, hosts, limits).await
    }

    /// Signs in, from the process `command` starts.
    pub async fn open_through(
        command: Command,
        settings: &OracleSettings,
        hosts: &dyn Hosts,
        limits: Limits,
    ) -> Result<Self, String> {
        let relay = Relay::start(&settings.connect_string, hosts).await?;
        let login = Login {
            user: settings.user.clone(),
            password: settings.password.clone(),
            connect_string: relay.descriptor().to_string(),
            connect_timeout: limits.connect,
            statement_timeout: limits.statement,
        };
        let (asks, asked) = mpsc::channel(1);
        let (opened, opening) = oneshot::channel();
        let reading = spawn_blocking(move || {
            let connected = OracleReader::connect(command, login);
            let (reader, said) = match connected {
                Ok(reader) => (Some(reader), Ok(())),
                Err(why) => (None, Err(why)),
            };
            // Nobody waits for it any longer where this fails, and then nothing is asked either.
            let _ = opened.send(said);
            if let Some(reader) = reader {
                answer_all(reader, asked);
            }
        });
        let signed_in = async { opening.await.unwrap_or_else(|_| Err(ENDED.to_string())) };
        let carried = relay.carry(signed_in, hosts, limits.connect).await?;
        Ok(Self {
            asks,
            reading,
            _carried: carried,
        })
    }

    /// The rows of `sql`, at most `max_rows`, read in a transaction that can change nothing. Their
    /// columns' names are in lower case.
    pub async fn query(
        &self,
        sql: &str,
        binds: Vec<Bind>,
        max_rows: usize,
    ) -> Result<Vec<Row>, String> {
        let (answer, answered) = oneshot::channel();
        let asked = Asked {
            sql: sql.to_string(),
            binds,
            max_rows,
            answer,
        };
        self.asks.send(asked).await.map_err(|_| ENDED)?;
        answered.await.map_err(|_| ENDED)?
    }

    /// Signs off. A database that says nothing to that is left.
    pub async fn close(self) {
        let Self {
            asks,
            reading,
            _carried,
        } = self;
        drop(asks);
        let _ = timeout(PARTING, reading).await;
    }
}

/// Answers what is asked of `reader` until nobody can ask any longer, and signs off then.
fn answer_all(mut reader: OracleReader, mut asked: mpsc::Receiver<Asked>) {
    while let Some(ask) = asked.blocking_recv() {
        let rows = reader.query(ask.sql, ask.binds, ask.max_rows);
        let _ = ask.answer.send(rows);
    }
    reader.close();
}

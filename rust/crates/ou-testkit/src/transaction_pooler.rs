//! A connection pooler in front of a test's PostgreSQL, which hands out its connections by
//! transaction as PgBouncer does with `pool_mode = transaction`.
//!
//! What a session leaves on a connection stays there for whoever gets the connection next: a
//! prepared statement, a `LISTEN`, an advisory lock. The connection used last is used first.

use crate::{TestkitError, PG_URL_VAR};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use url::Url;

const SSL_REQUEST: [u8; 4] = 80_877_103_u32.to_be_bytes();
const GSS_REQUEST: [u8; 4] = 80_877_104_u32.to_be_bytes();
const CANCEL_REQUEST: [u8; 4] = 80_877_102_u32.to_be_bytes();

/// What becomes of the statements a client prepares under a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparedStatements {
    /// Each is prepared again on whichever connection it runs, as PgBouncer does from 1.21 on
    /// with `max_prepared_statements` above 0.
    Kept,
    /// Each stays on the connection it was prepared on, as with an older PgBouncer.
    Lost,
}

/// A pooler that runs until it is dropped.
#[derive(Debug)]
pub struct TransactionPooler {
    url: String,
    accepting: JoinHandle<()>,
}

impl TransactionPooler {
    /// Starts one in front of the database at `database_url`.
    pub async fn start(
        database_url: &str,
        statements: PreparedStatements,
    ) -> Result<Self, TestkitError> {
        let not_usable = |reason: String| TestkitError::InvalidUrl {
            var: PG_URL_VAR,
            reason,
        };
        let mut url = Url::parse(database_url).map_err(|error| not_usable(error.to_string()))?;
        let host = url.host_str().unwrap_or_default().to_string();
        let upstream = format!("{host}:{}", url.port().unwrap_or(5432));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(sqlx::Error::Io)?;
        let port = listener.local_addr().map_err(sqlx::Error::Io)?.port();
        url.set_host(Some("127.0.0.1"))
            .map_err(|error| not_usable(error.to_string()))?;
        url.set_port(Some(port))
            .map_err(|()| not_usable("it takes no port".to_string()))?;
        let shared = Arc::new(Shared {
            upstream,
            statements,
            idle: Mutex::default(),
        });
        let accepting = tokio::spawn(async move {
            // Ended with this task, and the connections with them.
            let mut clients = JoinSet::new();
            let mut number = 0_u64;
            while let Ok((stream, _)) = listener.accept().await {
                number += 1;
                let client = Client {
                    side: Side::new(stream),
                    shared: Arc::clone(&shared),
                    statements: HashMap::new(),
                    number,
                };
                clients.spawn(client.serve());
            }
        });
        Ok(Self {
            url: url.to_string(),
            accepting,
        })
    }

    /// The database's URL, through this pooler.
    pub fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for TransactionPooler {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

struct Shared {
    upstream: String,
    statements: PreparedStatements,
    /// PostgreSQL's connections nobody uses, the one used last at the end.
    idle: Mutex<Vec<Server>>,
}

impl Shared {
    fn give_back(&self, server: Server) {
        self.idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(server);
    }

    /// A connection nobody uses, once there is one.
    async fn take(&self) -> Server {
        loop {
            let idle = self
                .idle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop();
            if let Some(server) = idle {
                return server;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

/// A message of PostgreSQL's protocol: its kind and what it holds.
type Message = (u8, Vec<u8>);

/// One end of a conversation, with what came in and was not read yet.
struct Side {
    stream: TcpStream,
    unread: Vec<u8>,
}

impl Side {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            unread: Vec::new(),
        }
    }

    /// Reads until `length` bytes are there. Given up halfway, it loses nothing.
    async fn fill(&mut self, length: usize) -> io::Result<()> {
        while self.unread.len() < length {
            let mut chunk = [0_u8; 8192];
            match self.stream.read(&mut chunk).await? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                read => self.unread.extend_from_slice(&chunk[..read]),
            }
        }
        Ok(())
    }

    /// A packet that begins with its length, without it: `skip` bytes come before the length.
    async fn packet(&mut self, skip: usize) -> io::Result<Vec<u8>> {
        self.fill(skip + 4).await?;
        let length = self.unread[skip..skip + 4]
            .iter()
            .fold(0_usize, |length, byte| (length << 8) | usize::from(*byte));
        self.fill(skip + length.max(4)).await?;
        let rest = self.unread.split_off(skip + length.max(4));
        let packet = std::mem::replace(&mut self.unread, rest);
        Ok(packet)
    }

    async fn next(&mut self) -> io::Result<Message> {
        let packet = self.packet(1).await?;
        Ok((packet[0], packet[5..].to_vec()))
    }

    async fn send(&mut self, (kind, body): &Message) -> io::Result<()> {
        let length = u32::try_from(body.len() + 4).map_err(io::Error::other)?;
        let mut packet = vec![*kind];
        packet.extend_from_slice(&length.to_be_bytes());
        packet.extend_from_slice(body);
        self.stream.write_all(&packet).await
    }
}

/// One of PostgreSQL's connections, and the statements the pooler prepared on it.
struct Server {
    side: Side,
    prepared: HashSet<Vec<u8>>,
}

/// What an answer of PostgreSQL's is about, in the order it was asked.
#[derive(PartialEq)]
enum Asked {
    /// A statement the client prepares.
    ByClient,
    /// A statement the pooler prepares again: the client does not hear of it.
    ByPooler,
    /// The end of a batch.
    Sync,
}

struct Client {
    side: Side,
    shared: Arc<Shared>,
    /// What the client prepared, by the name it knows it by.
    statements: HashMap<Vec<u8>, Vec<u8>>,
    number: u64,
}

impl Client {
    async fn serve(mut self) {
        let Ok(server) = self.sign_in().await else {
            return;
        };
        self.shared.give_back(server);
        while let Ok(message) = self.side.next().await {
            if message.0 == b'X' {
                return;
            }
            let mut server = self.shared.take().await;
            // One a client leaves within a transaction is closed.
            if self.transaction(&mut server, message).await.is_err() {
                return;
            }
            self.shared.give_back(server);
        }
    }

    /// The client signs in on a new connection of PostgreSQL's, which serves everybody then.
    async fn sign_in(&mut self) -> io::Result<Server> {
        let start = loop {
            let packet = self.side.packet(0).await?;
            match packet.get(4..8) {
                Some(code) if code == SSL_REQUEST || code == GSS_REQUEST => {
                    self.side.stream.write_all(b"N").await?;
                }
                Some(code) if code != CANCEL_REQUEST => break packet,
                _ => return Err(io::ErrorKind::ConnectionAborted.into()),
            }
        };
        let mut server = Side::new(TcpStream::connect(&self.shared.upstream).await?);
        server.stream.write_all(&start).await?;
        loop {
            let message = server.next().await?;
            self.side.send(&message).await?;
            match message.0 {
                b'Z' => break,
                b'E' => return Err(io::ErrorKind::PermissionDenied.into()),
                // Each but "signed in" (0) and the last of a SCRAM exchange (12) wants an answer.
                b'R' if !matches!(message.1.get(3), Some(0 | 12)) => {
                    let answer = self.side.next().await?;
                    server.send(&answer).await?;
                }
                _ => {}
            }
        }
        Ok(Server {
            side: server,
            prepared: HashSet::new(),
        })
    }

    /// Carries the client's messages, `first` before the others, to `server` and its answers
    /// back until no transaction is open.
    async fn transaction(&mut self, server: &mut Server, first: Message) -> io::Result<()> {
        let mut asked = VecDeque::new();
        self.ask(server, first, &mut asked).await?;
        loop {
            tokio::select! {
                message = self.side.next() => self.ask(server, message?, &mut asked).await?,
                answer = server.side.next() => {
                    let answer = answer?;
                    match answer.0 {
                        b'1' if asked.pop_front() == Some(Asked::ByPooler) => continue,
                        // What came after a failed statement was passed over.
                        b'Z' => while asked.pop_front().is_some_and(|about| about != Asked::Sync) {},
                        _ => {}
                    }
                    self.side.send(&answer).await?;
                    if answer.0 == b'Z' && answer.1 == b"I" && asked.is_empty() {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Passes one of the client's messages on.
    async fn ask(
        &mut self,
        server: &mut Server,
        (kind, mut body): Message,
        asked: &mut VecDeque<Asked>,
    ) -> io::Result<()> {
        // Where the name of a statement stands: after a portal's, or after what is described.
        let before_name = match kind {
            b'P' => Some(0),
            b'B' => body.iter().position(|byte| *byte == 0).map(|end| end + 1),
            b'D' | b'C' if body.first() == Some(&b'S') => Some(1),
            _ => None,
        };
        if let Some(before) = before_name {
            body = self.named(server, kind, before, body, asked).await?;
        }
        match kind {
            b'X' => return Err(io::ErrorKind::ConnectionAborted.into()),
            b'P' => asked.push_back(Asked::ByClient),
            b'Q' | b'S' => asked.push_back(Asked::Sync),
            _ => {}
        }
        server.side.send(&(kind, body)).await
    }

    /// The message with the name its statement has on `server`, where it is prepared first if
    /// it is not there.
    async fn named(
        &mut self,
        server: &mut Server,
        kind: u8,
        before: usize,
        body: Vec<u8>,
        asked: &mut VecDeque<Asked>,
    ) -> io::Result<Vec<u8>> {
        let end = body[before..]
            .iter()
            .position(|byte| *byte == 0)
            .map_or(body.len(), |length| before + length);
        let name = body[before..end].to_vec();
        if name.is_empty() || self.shared.statements == PreparedStatements::Lost {
            return Ok(body);
        }
        let given = [format!("{}_", self.number).as_bytes(), &name].concat();
        match kind {
            b'P' => {
                self.statements.insert(name, body[end..].to_vec());
                server.prepared.insert(given.clone());
            }
            b'C' => {
                self.statements.remove(&name);
                server.prepared.remove(&given);
            }
            _ => {
                if let Some(statement) = self.statements.get(&name) {
                    if server.prepared.insert(given.clone()) {
                        let again = [given.as_slice(), statement.as_slice()].concat();
                        server.side.send(&(b'P', again)).await?;
                        asked.push_back(Asked::ByPooler);
                    }
                }
            }
        }
        Ok([&body[..before], &given, &body[end..]].concat())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestPgDatabase;
    use sqlx::postgres::PgPoolOptions;
    use sqlx::{Connection, PgConnection};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn a_pooler_that_keeps_prepared_statements_serves_a_pool() -> TestResult {
        let database = crate::or_skip!(TestPgDatabase::create_empty().await?);
        let pooler = TransactionPooler::start(database.url(), PreparedStatements::Kept).await?;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(pooler.url())
            .await?;
        sqlx::query("CREATE TABLE counted (n int)")
            .execute(&pool)
            .await?;
        let mut writers = JoinSet::new();
        for n in 0..20 {
            let pool = pool.clone();
            writers.spawn(async move {
                let mut transaction = pool.begin().await?;
                sqlx::query("INSERT INTO counted VALUES ($1)")
                    .bind(n)
                    .execute(&mut *transaction)
                    .await?;
                transaction.commit().await
            });
        }
        while let Some(written) = writers.join_next().await {
            written??;
        }
        // A statement that fails leaves the connection usable.
        assert!(sqlx::query("SELECT 1 / $1")
            .bind(0)
            .execute(&pool)
            .await
            .is_err());
        let sum: i64 = sqlx::query_scalar("SELECT sum(n) FROM counted")
            .fetch_one(&pool)
            .await?;
        assert_eq!(sum, 190);
        Ok(())
    }

    #[tokio::test]
    async fn what_a_session_leaves_stays_on_the_connection() -> TestResult {
        let database = crate::or_skip!(TestPgDatabase::create_empty().await?);
        for statements in [PreparedStatements::Lost, PreparedStatements::Kept] {
            let pooler = TransactionPooler::start(database.url(), statements).await?;
            let mut one = PgConnection::connect(pooler.url()).await?;
            let mut other = PgConnection::connect(pooler.url()).await?;
            sqlx::query("SELECT 1").execute(&mut one).await?;
            let again = sqlx::query("SELECT 1").execute(&mut other).await;
            let refusal = again.err().and_then(|error| {
                let database = error.into_database_error()?;
                database.code().map(|code| code.to_string())
            });
            let expected = (statements == PreparedStatements::Lost).then(|| "42P05".to_string());
            assert_eq!(refusal, expected, "{statements:?}");
        }
        Ok(())
    }
}

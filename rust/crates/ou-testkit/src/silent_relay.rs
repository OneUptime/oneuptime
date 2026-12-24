//! A relay in front of a test's PostgreSQL that falls silent when a test asks it to.
//!
//! What a server sees when PostgreSQL's machine loses its power, a cloud fails over, or a
//! firewall forgets a connection (#17633): its end of the connection stays open, takes what is
//! written to it, and never hears anything again. A new connection works.

use crate::{TestkitError, PG_URL_VAR};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use url::Url;

/// How much is passed on at once.
const CHUNK: usize = 16 * 1024;

/// What the connections of a relay share.
#[derive(Debug)]
struct Shared {
    /// How many connections were taken.
    taken: AtomicU64,
    /// How many more messages PostgreSQL gets before the relay falls silent; 0 for no end.
    messages_left: AtomicU64,
    /// The connections up to this number pass nothing any more.
    silent_up_to: watch::Sender<u64>,
}

impl Shared {
    fn fall_silent(&self) {
        let taken = self.taken.load(Ordering::SeqCst);
        self.silent_up_to.send_replace(taken);
    }

    /// PostgreSQL got a message.
    fn message_passed(&self) {
        let count = |left: u64| left.checked_sub(1);
        let left = self
            .messages_left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, count);
        if left == Ok(1) {
            self.fall_silent();
        }
    }
}

/// A relay that runs until it is dropped.
#[derive(Debug)]
pub struct SilentRelay {
    url: String,
    shared: Arc<Shared>,
    accepting: JoinHandle<()>,
}

impl SilentRelay {
    /// Starts one in front of the database at `database_url`.
    pub async fn start(database_url: &str) -> Result<Self, TestkitError> {
        let not_usable = |reason: String| TestkitError::InvalidUrl {
            var: PG_URL_VAR,
            reason,
        };
        let mut url = Url::parse(database_url).map_err(|error| not_usable(error.to_string()))?;
        let host = url.host_str().unwrap_or_default().to_string();
        let database = format!("{host}:{}", url.port().unwrap_or(5432));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(sqlx::Error::Io)?;
        let port = listener.local_addr().map_err(sqlx::Error::Io)?.port();
        url.set_host(Some("127.0.0.1"))
            .map_err(|error| not_usable(error.to_string()))?;
        url.set_port(Some(port))
            .map_err(|()| not_usable("it takes no port".to_string()))?;
        let shared = Arc::new(Shared {
            taken: AtomicU64::new(0),
            messages_left: AtomicU64::new(0),
            silent_up_to: watch::Sender::new(0),
        });
        let all = Arc::clone(&shared);
        let accepting = tokio::spawn(async move {
            // Ended with this task, and the connections with them.
            let mut clients = JoinSet::new();
            while let Ok((client, _)) = listener.accept().await {
                let number = all.taken.fetch_add(1, Ordering::SeqCst) + 1;
                clients.spawn(relay(client, database.clone(), number, Arc::clone(&all)));
            }
        });
        Ok(Self {
            url: url.to_string(),
            shared,
            accepting,
        })
    }

    /// The database's URL, through this relay.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// How many connections it has taken since it started.
    pub fn connections(&self) -> u64 {
        self.shared.taken.load(Ordering::SeqCst)
    }

    /// Nothing passes any more over the connections there are now. None is closed; PostgreSQL's
    /// sessions behind them end, as with a machine that is gone. A new connection passes as
    /// before.
    pub fn fall_silent(&self) {
        self.shared.fall_silent();
    }

    /// Falls silent once PostgreSQL got `messages` more, over whichever connections. It does
    /// what the last one asks for, and nobody hears its answer. A statement is a message, and
    /// one more the first time its connection runs it.
    pub fn fall_silent_after(&self, messages: u64) {
        self.shared.messages_left.store(messages, Ordering::SeqCst);
    }

    /// How many messages of [`fall_silent_after`](Self::fall_silent_after) PostgreSQL has still to
    /// get; 0 once it fell silent.
    pub fn messages_left(&self) -> u64 {
        self.shared.messages_left.load(Ordering::SeqCst)
    }

    /// Nothing passes any more over any connection, a new one included, until
    /// [`answer_new_ones`](Self::answer_new_ones).
    pub fn go_dark(&self) {
        self.shared.silent_up_to.send_replace(u64::MAX);
    }

    /// A new connection passes again; those taken until now stay silent.
    pub fn answer_new_ones(&self) {
        self.shared.fall_silent();
    }
}

impl Drop for SilentRelay {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

/// Passes on what `client` and the database say, until this connection's `number` falls silent.
async fn relay(client: TcpStream, database: String, number: u64, shared: Arc<Shared>) {
    let mut silence = shared.silent_up_to.subscribe();
    let (mut from_client, mut to_client) = client.into_split();
    let passing = async {
        let server = TcpStream::connect(database).await?;
        let (mut from_server, mut to_server) = server.into_split();
        tokio::try_join!(
            pass(&mut from_client, &mut to_server, || shared.message_passed()),
            pass(&mut from_server, &mut to_client, || {}),
        )
    };
    let silent = async {
        // It fails when the relay is dropped, which ends this task as well.
        let _ = silence.wait_for(|up_to| number <= *up_to).await;
    };
    let fell_silent = tokio::select! {
        biased;
        () = silent => true,
        _ = passing => false,
    };
    if fell_silent {
        // Held open, and nothing it says is read, until the relay is dropped.
        std::future::pending::<()>().await;
    }
}

/// Passes on what comes `from` one side to the other, and tells `passed` of each message, until
/// that side has nothing more to say.
async fn pass(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
    passed: impl Fn(),
) -> io::Result<()> {
    let mut chunk = vec![0; CHUNK];
    loop {
        let read = from.read(&mut chunk).await?;
        if read == 0 {
            return to.shutdown().await;
        }
        to.write_all(&chunk[..read]).await?;
        passed();
    }
}

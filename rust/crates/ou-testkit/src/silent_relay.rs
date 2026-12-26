//! A relay in front of a test's PostgreSQL that falls silent, or loses an answer, when a test
//! asks it to.
//!
//! What a server sees when PostgreSQL's machine loses its power, a cloud fails over, or a
//! firewall forgets a connection (#17633): its end of the connection stays open, takes what is
//! written to it, and never hears anything again. A new connection works.
//!
//! A server gives such a statement up after a while, and does not know whether PostgreSQL did it.
//! What it makes of that is tested sooner by breaking the connections off before the answer.

use crate::{TestkitError, PG_URL_VAR};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    /// How many more messages PostgreSQL gets before an answer is lost; 0 for no end.
    messages_left: AtomicU64,
    /// Whether that answer is lost, and the connections are broken off.
    has_lost: watch::Sender<bool>,
    /// The connections up to this number pass nothing any more.
    silent_up_to: watch::Sender<u64>,
    /// The connections up to this number are broken off.
    broken_off_up_to: watch::Sender<u64>,
}

impl Shared {
    fn fall_silent(&self) {
        let taken = self.taken.load(Ordering::SeqCst);
        self.silent_up_to.send_replace(taken);
    }

    fn break_off(&self) {
        let taken = self.taken.load(Ordering::SeqCst);
        self.broken_off_up_to.send_replace(taken);
        self.has_lost.send_replace(true);
    }

    /// Counts a message to PostgreSQL: whether it is the one whose answer is lost.
    fn is_last_message(&self) -> bool {
        let count = |left: u64| left.checked_sub(1);
        self.messages_left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, count)
            == Ok(1)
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
            has_lost: watch::Sender::new(false),
            silent_up_to: watch::Sender::new(0),
            broken_off_up_to: watch::Sender::new(0),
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

    /// Once PostgreSQL got `messages` more, over whichever connections, and did what the last one
    /// asks for, every connection there is then is broken off, and nobody hears its answer. A
    /// statement is a message, and one more the first time its connection runs it. A new
    /// connection passes as before.
    pub fn lose_the_answer_after(&self, messages: u64) {
        self.shared.has_lost.send_replace(false);
        self.shared.messages_left.store(messages, Ordering::SeqCst);
    }

    /// Ends [`lose_the_answer_after`](Self::lose_the_answer_after): whether PostgreSQL got the
    /// last of its messages. The connections are broken off by then, also when that message was
    /// sent in the background and nobody waits for its answer.
    pub async fn stop_losing(&self) -> bool {
        let is_last_sent = self.shared.messages_left.swap(0, Ordering::SeqCst) == 0;
        if is_last_sent {
            let mut has_lost = self.shared.has_lost.subscribe();
            // It fails when the relay is dropped, which this borrows.
            let _ = has_lost.wait_for(|has_lost| *has_lost).await;
        }
        is_last_sent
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

/// Passes on what `client` and the database say, until this connection's `number` falls silent or
/// is broken off.
async fn relay(client: TcpStream, database: String, number: u64, shared: Arc<Shared>) {
    let silence = shared.silent_up_to.subscribe();
    let end = shared.broken_off_up_to.subscribe();
    let (mut from_client, mut to_client) = client.into_split();
    // Whether the answer to come is the one that is lost.
    let is_lost = AtomicBool::new(false);
    let passing = async {
        let server = TcpStream::connect(database).await?;
        let (mut from_server, mut to_server) = server.into_split();
        tokio::try_join!(
            pass(&mut from_client, &mut to_server, |_| {
                if shared.is_last_message() {
                    is_lost.store(true, Ordering::SeqCst);
                }
                true
            }),
            pass(&mut from_server, &mut to_client, |answer| {
                let is_lost = is_lost.load(Ordering::SeqCst);
                if is_lost && is_whole(answer) {
                    shared.break_off();
                }
                !is_lost
            }),
        )
    };
    let fell_silent = tokio::select! {
        biased;
        () = reaches(end, number) => false,
        () = reaches(silence, number) => true,
        _ = passing => {
            // It ended without that answer: some messages have none.
            if is_lost.load(Ordering::SeqCst) {
                shared.break_off();
            }
            false
        }
    };
    if fell_silent {
        // Held open, and nothing it says is read, until the relay is dropped.
        std::future::pending::<()>().await;
    }
}

/// Waits until `up_to` includes connection `number`.
async fn reaches(mut up_to: watch::Receiver<u64>, number: u64) {
    // It fails when the relay is dropped, which ends this task as well.
    let _ = up_to.wait_for(|up_to| number <= *up_to).await;
}

/// Whether PostgreSQL has said all it says to one message: what it asks while a connection begins
/// (whether to encrypt it is one byte, who logs in begins with `R`), or an answer. That ends with
/// `ReadyForQuery`, whose last byte is the state of the transaction.
fn is_whole(answer: &[u8]) -> bool {
    match answer {
        [_] | [b'R', ..] => true,
        [answer @ .., _state] => answer.ends_with(b"Z\0\0\0\x05"),
        [] => false,
    }
}

/// Passes on what comes `from` one side to the other, each piece that `goes_on`, until that side
/// has nothing more to say.
async fn pass(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
    goes_on: impl Fn(&[u8]) -> bool,
) -> io::Result<()> {
    let mut chunk = vec![0; CHUNK];
    loop {
        let read = from.read(&mut chunk).await?;
        if read == 0 {
            return to.shutdown().await;
        }
        if goes_on(&chunk[..read]) {
            to.write_all(&chunk[..read]).await?;
        }
    }
}

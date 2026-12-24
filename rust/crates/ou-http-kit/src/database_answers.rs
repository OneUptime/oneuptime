//! How much is read of what a project's database server answers.
//!
//! The drivers for MySQL and Microsoft SQL Server read a row as a whole, however long its values
//! are. So what a server answers is counted on its way to the driver, and the connection ends when
//! that is more than one row, or one answer, may have.

use std::io;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;
use tokio::io::{copy, split, AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

const MIB: usize = 1024 * 1024;

/// The longest row that is read, in MB.
const MAX_ROW_MB: usize = 64;

/// The longest answer to a statement whose reader does not tell when it has a row, in MB.
const MAX_ANSWER_MB: usize = 256;

/// How long a driver may take to connect to the port that was made for it.
const PATIENCE: Duration = Duration::from_secs(60);

/// How much a server has answered since it was last asked, or since its reader had a row.
#[derive(Debug, Clone)]
pub struct AnswerSize {
    most_mb: usize,
    answered: Arc<AtomicUsize>,
}

impl AnswerSize {
    /// What a row may have. Its reader tells of each that it has read ([`Self::row_is_read`]).
    pub fn of_a_row() -> Self {
        Self::up_to(MAX_ROW_MB)
    }

    /// What the answer to one statement may have.
    pub fn of_an_answer() -> Self {
        Self::up_to(MAX_ANSWER_MB)
    }

    fn up_to(most_mb: usize) -> Self {
        Self {
            most_mb,
            answered: Arc::default(),
        }
    }

    /// The next row counts by itself.
    pub fn row_is_read(&self) {
        self.answered.store(0, Ordering::Relaxed);
    }

    /// Why the connection ended, when it did because the server answered too much.
    pub fn refusal(&self) -> Option<String> {
        let is_over = self.answered.load(Ordering::Relaxed) > self.most_mb * MIB;
        is_over.then(|| {
            format!(
                "The database answered with more than {} MB at once. Select fewer columns, or \
                 shorter values.",
                self.most_mb
            )
        })
    }
}

/// A connection to a database server, over which it answers up to a size.
#[derive(Debug)]
pub struct CountedAnswers<S> {
    server: S,
    size: AnswerSize,
}

impl<S> CountedAnswers<S> {
    /// The connection `server`, whose answers count towards `size`.
    pub fn new(server: S, size: AnswerSize) -> Self {
        Self { server, size }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for CountedAnswers<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        read: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Some(refusal) = this.size.refusal() {
            return Poll::Ready(Err(io::Error::other(refusal)));
        }
        let before = read.filled().len();
        ready!(Pin::new(&mut this.server).poll_read(cx, read))?;
        let more = read.filled().len() - before;
        this.size.answered.fetch_add(more, Ordering::Relaxed);
        Poll::Ready(Ok(()))
    }
}

/// What is said to the server is the next statement, which has an answer of its own.
impl<S: AsyncWrite + Unpin> AsyncWrite for CountedAnswers<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        said: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        this.size.row_is_read();
        Pin::new(&mut this.server).poll_write(cx, said)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().server).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().server).poll_shutdown(cx)
    }
}

/// A port of this machine that leads to `server`, for a driver that only connects by itself. The
/// answers of the server count towards `size`.
///
/// # Errors
/// When this machine has no port left.
pub async fn behind_a_port(server: TcpStream, size: AnswerSize) -> io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let server = CountedAnswers::new(server, size);
    tokio::spawn(async move {
        let Ok(Ok((driver, _))) = timeout(PATIENCE, listener.accept()).await else {
            return;
        };
        drop(listener);
        let _ = driver.set_nodelay(true);
        let (mut from_driver, mut to_driver) = driver.into_split();
        let (mut from_server, mut to_server) = split(server);
        // Once either has hung up, so does this.
        tokio::select! {
            _ = copy(&mut from_driver, &mut to_server) => {}
            _ = copy(&mut from_server, &mut to_driver) => {}
        }
    });
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const TOO_MUCH: &str = "The database answered with more than 1 MB at once. Select fewer \
                            columns, or shorter values.";

    /// A connection to a server that answers each letter with `bytes`.
    async fn server(bytes: usize) -> io::Result<TcpStream> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let (mut asked, _) = listener.accept().await?;
            let answer = vec![b'x'; bytes];
            while asked.read_u8().await.is_ok() {
                asked.write_all(&answer).await?;
            }
            Ok::<_, io::Error>(())
        });
        TcpStream::connect(address).await
    }

    /// Asks, and reads `parts` rows of `bytes` each.
    async fn ask(
        connection: &mut (impl AsyncRead + AsyncWrite + Unpin),
        parts: usize,
        bytes: usize,
        size: &AnswerSize,
    ) -> io::Result<()> {
        connection.write_all(b"?").await?;
        for _ in 0..parts {
            connection.read_exact(&mut vec![0; bytes]).await?;
            size.row_is_read();
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_answer_is_read_up_to_a_size() -> io::Result<()> {
        let size = AnswerSize::up_to(1);
        let mut connection = CountedAnswers::new(server(3 * MIB).await?, size.clone());
        // Each row counts by itself, and so does each answer.
        for _ in 0..2 {
            ask(&mut connection, 6, MIB / 2, &size).await?;
        }
        let refused = ask(&mut connection, 1, 3 * MIB, &size).await.err();
        let refused = refused.map(|error| error.to_string());
        assert_eq!(refused.as_deref(), Some(TOO_MUCH));
        assert_eq!(size.refusal(), refused);
        Ok(())
    }

    #[tokio::test]
    async fn a_port_leads_to_a_server_until_it_answers_too_much() -> io::Result<()> {
        for (bytes, refusal) in [(MIB, None), (3 * MIB, Some(TOO_MUCH))] {
            let size = AnswerSize::up_to(1);
            let port = behind_a_port(server(bytes).await?, size.clone()).await?;
            let mut driver = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
            driver.write_all(b"?").await?;
            let read = driver.read_exact(&mut vec![0; bytes]).await;
            assert_eq!(read.is_err(), refusal.is_some());
            assert_eq!(size.refusal().as_deref(), refusal);
        }
        Ok(())
    }
}

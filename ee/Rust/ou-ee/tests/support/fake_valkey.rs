//! A Valkey of the test's own on a free port, for what a live Valkey will not
//! do on request: refuse `INFO` to a user without the permission, refuse a
//! connection once it is full, or never answer one. It serves the first
//! connections it is asked to (what `fred` sends as it connects: `PING`,
//! `CLIENT ID`, `INFO server`; and `PING` and `QUIT`) and does what
//! [`Later`] says to every later one. Included by the test files that need it
//! (`#[path]`), so not every file uses every helper.
#![allow(dead_code)]

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// What the Valkey answers `INFO` with on the connections it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Info {
    /// Its `server` section.
    Answered,
    /// Valkey's refusal to an ACL user without `+info`.
    Refused,
}

/// What the Valkey does with each connection past the ones it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Later {
    /// Refuses it as a Valkey at `maxclients` does: the error, then it hangs up.
    Full,
    /// Accepts it and never answers.
    Silent,
}

/// The refusal [`Info::Refused`] answers.
pub const INFO_REFUSAL: &str = "NOPERM User oneuptime has no permissions to run the 'info' command";

/// The refusal [`Later::Full`] answers.
pub const FULL_REFUSAL: &str = "ERR max number of clients reached";

/// Commands the Valkey answers besides those it always does, each with its reply.
pub type Replies = &'static [(&'static str, &'static str)];

/// Starts the Valkey: its `redis://` URL. It serves the first `served`
/// connections and treats the rest as `later` says, until the test ends.
pub async fn start(served: usize, info: Info, later: Later) -> std::io::Result<String> {
    start_with(served, info, later, &[]).await
}

/// The same, which answers the commands of `replies` too.
pub async fn start_with(
    served: usize,
    info: Info,
    later: Later,
    replies: Replies,
) -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("redis://127.0.0.1:{}", listener.local_addr()?.port());
    tokio::spawn(async move {
        let mut accepted = 0_usize;
        let mut unanswered: Vec<TcpStream> = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            accepted += 1;
            if accepted <= served {
                tokio::spawn(serve(stream, info, replies));
            } else if later == Later::Full {
                tokio::spawn(refuse_as_full(stream));
            } else {
                unanswered.push(stream);
            }
        }
    });
    Ok(url)
}

async fn serve(stream: TcpStream, info: Info, replies: Replies) {
    let (read, mut write) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);
    while let Some(command) = read_command(&mut reader).await {
        let verb = command
            .first()
            .map(|verb| verb.to_ascii_uppercase())
            .unwrap_or_default();
        let reply = match (verb.as_str(), info) {
            ("PING", _) => "+PONG\r\n".to_string(),
            ("CLIENT", _) => ":7\r\n".to_string(),
            ("QUIT", _) => "+OK\r\n".to_string(),
            ("INFO", Info::Answered) => {
                let body = "# Server\r\nredis_version:9.1.3\r\nuptime_in_seconds:60\r\n";
                format!("${}\r\n{body}\r\n", body.len())
            }
            ("INFO", Info::Refused) => format!("-{INFO_REFUSAL}\r\n"),
            (verb, _) => replies
                .iter()
                .find(|(command, _)| *command == verb)
                .map_or("-ERR unknown command\r\n", |(_, reply)| *reply)
                .to_string(),
        };
        if write.write_all(reply.as_bytes()).await.is_err() || verb == "QUIT" {
            break;
        }
    }
}

/// Answers the connection's first command with [`FULL_REFUSAL`] and hangs up,
/// reading what the client still sends so it sees the refusal, not a reset.
async fn refuse_as_full(stream: TcpStream) {
    let (read, mut write) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);
    if read_command(&mut reader).await.is_none() {
        return;
    }
    if write
        .write_all(format!("-{FULL_REFUSAL}\r\n").as_bytes())
        .await
        .is_err()
    {
        return;
    }
    let _ = write.shutdown().await;
    let mut rest = Vec::new();
    let _ = reader.read_to_end(&mut rest).await;
}

/// One RESP command: an array of bulk strings, as a client sends it.
async fn read_command<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Option<Vec<String>> {
    let mut header = String::new();
    if reader.read_line(&mut header).await.ok()? == 0 {
        return None;
    }
    let count: usize = header.trim_end().strip_prefix('*')?.parse().ok()?;
    let mut command = Vec::with_capacity(count);
    for _ in 0..count {
        let mut length = String::new();
        if reader.read_line(&mut length).await.ok()? == 0 {
            return None;
        }
        let length: usize = length.trim_end().strip_prefix('$')?.parse().ok()?;
        let mut bulk = vec![0_u8; length + 2];
        reader.read_exact(&mut bulk).await.ok()?;
        bulk.truncate(length);
        command.push(String::from_utf8_lossy(&bulk).into_owned());
    }
    Some(command)
}

//! One connection to Redis or a drop-in (Valkey, KeyDB, Dragonfly), as Node's agent opened it
//! with ioredis (`connectRedis` in `DatabaseDrivers.ts`): RESP2, which every one of them speaks;
//! connected once, never again - no retries, no offline queue, no resending; the login sent as
//! `AUTH`, the agent named with `CLIENT SETNAME`, and `PING` before anything runs, so a missing
//! or refused login is a failed connect (the command never ran). A user whose ACL leaves `PING`
//! out is still connected.
//!
//! Every command is its words, each a separate argument - never one string a server would split.

use super::net::{connect_stream, io_failure, DatabaseStream};
use super::types::DbError;
use super::value::Val;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The largest reply the agent reads (a server's whole `CLIENT LIST` fits many times over).
pub const MAX_REPLY_BYTES: usize = 64 * 1024 * 1024;

/// What a connection needs.
#[derive(Clone)]
pub struct RespConnectOptions {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub tls: super::net::DatabaseTlsOptions,
    pub client_name: String,
}

impl std::fmt::Debug for RespConnectOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RespConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field(
                "password",
                &if self.password.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("tls", &self.tls)
            .field("client_name", &self.client_name)
            .finish()
    }
}

/// One reply, or the server's error.
#[derive(Debug, Clone, PartialEq)]
pub enum RespReply {
    Value(Val),
    /// `-ERR ...`: the text after the dash, as ioredis' `ReplyError` holds it.
    Error(String),
}

/// One open connection.
pub struct RespConnection {
    stream: Box<dyn DatabaseStream>,
    buffer: Vec<u8>,
    endpoint: String,
}

impl std::fmt::Debug for RespConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RespConnection")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

/// `*N\r\n$len\r\narg\r\n...`.
pub fn encode_command(words: &[&str]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", words.len()).into_bytes();
    for word in words {
        out.extend_from_slice(format!("${}\r\n", word.len()).as_bytes());
        out.extend_from_slice(word.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// One whole reply at the start of `bytes`, and how many bytes it took; `None` while more are
/// needed. A malformed reply is an error.
pub fn parse_reply(bytes: &[u8]) -> Result<Option<(RespReply, usize)>, String> {
    parse_at(bytes, 0, 0)
}

fn line_at(bytes: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let rest = bytes.get(at..)?;
    let end = rest.windows(2).position(|pair| pair == b"\r\n")?;
    Some((&rest[..end], at + end + 2))
}

fn number_of(line: &[u8]) -> Result<i64, String> {
    std::str::from_utf8(line)
        .ok()
        .and_then(|text| text.parse::<i64>().ok())
        .ok_or_else(|| "the server answered with a malformed length".to_string())
}

fn parse_at(bytes: &[u8], at: usize, depth: usize) -> Result<Option<(RespReply, usize)>, String> {
    if depth > 32 {
        return Err("the server answered with a reply nested too deeply".to_string());
    }
    let Some(kind) = bytes.get(at).copied() else {
        return Ok(None);
    };
    let Some((line, next)) = line_at(bytes, at + 1) else {
        return Ok(None);
    };
    let text = || String::from_utf8_lossy(line).into_owned();
    Ok(Some(match kind {
        b'+' => (RespReply::Value(Val::Str(text())), next),
        b'-' => (RespReply::Error(text()), next),
        b':' => (RespReply::Value(Val::Num(number_of(line)? as f64)), next),
        b'$' => {
            let length = number_of(line)?;
            if length < 0 {
                return Ok(Some((RespReply::Value(Val::Null), next)));
            }
            let length = usize::try_from(length).map_err(|err| err.to_string())?;
            if length > MAX_REPLY_BYTES {
                return Err("the server's reply is larger than the agent reads".to_string());
            }
            let end = next + length;
            if bytes.len() < end + 2 {
                return Ok(None);
            }
            (
                RespReply::Value(Val::Str(
                    String::from_utf8_lossy(&bytes[next..end]).into_owned(),
                )),
                end + 2,
            )
        }
        b'*' => {
            let count = number_of(line)?;
            if count < 0 {
                return Ok(Some((RespReply::Value(Val::Null), next)));
            }
            let mut items = Vec::new();
            let mut cursor = next;
            for _ in 0..count {
                match parse_at(bytes, cursor, depth + 1)? {
                    None => return Ok(None),
                    // An error inside an array is a value of it (EXEC answers so).
                    Some((RespReply::Error(message), after)) => {
                        items.push(Val::Str(message));
                        cursor = after;
                    }
                    Some((RespReply::Value(value), after)) => {
                        items.push(value);
                        cursor = after;
                    }
                }
            }
            (RespReply::Value(Val::Arr(items)), cursor)
        }
        other => {
            return Err(format!(
                "the server answered with a reply this agent does not read (type byte {other})"
            ))
        }
    }))
}

impl RespConnection {
    /// Connects, sends the login and the agent's name, and pings.
    pub async fn connect(options: &RespConnectOptions) -> Result<Self, DbError> {
        let stream = connect_stream(&options.host, options.port, &options.tls).await?;
        let mut connection = Self {
            stream,
            buffer: Vec::new(),
            endpoint: super::settings::format_database_endpoint(&options.host, options.port),
        };
        if !options.password.is_empty() {
            let mut words = vec!["AUTH"];
            if !options.username.is_empty() {
                words.push(&options.username);
            }
            words.push(&options.password);
            if let RespReply::Error(message) = connection.send(&words).await? {
                // What ioredis lets through: a password the server does not need.
                let ignored = message.contains("no password is set")
                    || message.contains("without any password configured for the default user")
                    || message.contains("wrong number of arguments for 'auth' command");
                if !ignored {
                    return Err(DbError::message(message));
                }
            }
        }
        // A user that may not name its connection still runs its commands.
        let _ = connection
            .send(&["CLIENT", "SETNAME", &options.client_name])
            .await?;
        if let RespReply::Error(message) = connection.send(&["PING"]).await? {
            if !message.to_ascii_uppercase().starts_with("NOPERM") {
                return Err(DbError::message(message));
            }
        }
        Ok(connection)
    }

    /// One command; its reply, or the server's error.
    pub async fn send(&mut self, words: &[&str]) -> Result<RespReply, DbError> {
        self.stream
            .write_all(&encode_command(words))
            .await
            .map_err(|err| io_failure(&err, &self.endpoint))?;
        self.stream
            .flush()
            .await
            .map_err(|err| io_failure(&err, &self.endpoint))?;
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            if !self.buffer.is_empty() {
                match parse_reply(&self.buffer).map_err(DbError::message)? {
                    Some((reply, used)) => {
                        self.buffer.drain(..used);
                        return Ok(reply);
                    }
                    None if self.buffer.len() > MAX_REPLY_BYTES => {
                        return Err(DbError::message(
                            "the server's reply is larger than the agent reads",
                        ))
                    }
                    None => {}
                }
            }
            let read = self
                .stream
                .read(&mut chunk)
                .await
                .map_err(|err| io_failure(&err, &self.endpoint))?;
            if read == 0 {
                return Err(DbError::message("Connection is closed."));
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    /// One command; its reply, the server's error as a failure.
    pub async fn command(&mut self, name: &str, args: &[String]) -> Result<Val, DbError> {
        let mut words: Vec<&str> = vec![name];
        words.extend(args.iter().map(String::as_str));
        match self.send(&words).await? {
            RespReply::Value(value) => Ok(value),
            RespReply::Error(message) => Err(DbError::message(message)),
        }
    }

    /// `QUIT`, then the socket is closed.
    pub async fn quit(mut self) {
        let _ = self.send(&["QUIT"]).await;
        let _ = self.stream.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_read_as_ioredis_reads_them() -> Result<(), String> {
        let reply = |bytes: &[u8]| parse_reply(bytes).map(|parsed| parsed.map(|(r, _)| r));
        assert_eq!(
            reply(b"+PONG\r\n")?,
            Some(RespReply::Value(Val::Str("PONG".into())))
        );
        assert_eq!(
            reply(b"-NOAUTH Authentication required.\r\n")?,
            Some(RespReply::Error("NOAUTH Authentication required.".into()))
        );
        assert_eq!(reply(b":42\r\n")?, Some(RespReply::Value(Val::Num(42.0))));
        assert_eq!(reply(b"$-1\r\n")?, Some(RespReply::Value(Val::Null)));
        assert_eq!(reply(b"$5\r\nhel")?, None);
        assert_eq!(
            reply(b"*2\r\n$3\r\nfoo\r\n*1\r\n:1\r\n")?,
            Some(RespReply::Value(Val::Arr(vec![
                Val::Str("foo".into()),
                Val::Arr(vec![Val::Num(1.0)])
            ])))
        );
        assert_eq!(reply(b"*2\r\n$3\r\nfoo\r\n")?, None);
        assert!(reply(b"!3\r\nbad\r\n").is_err());
        assert_eq!(
            encode_command(&["CONFIG", "GET", "max memory"]),
            b"*3\r\n$6\r\nCONFIG\r\n$3\r\nGET\r\n$10\r\nmax memory\r\n".to_vec()
        );
        Ok(())
    }

    #[test]
    fn resp_connect_options_debug_redacts_password() {
        let opts = RespConnectOptions {
            host: "redis.internal".to_string(),
            port: 6379,
            username: "default".to_string(),
            password: "super-secret-redis-pw".to_string(),
            tls: super::super::net::DatabaseTlsOptions {
                mode: super::super::settings::DatabaseTlsMode::Off,
                ca: None,
            },
            client_name: "oneuptime".to_string(),
        };
        let dbg = format!("{opts:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("super-secret-redis-pw"));
    }
}

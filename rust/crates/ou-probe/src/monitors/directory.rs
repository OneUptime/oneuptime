//! What a check of a port asks where a directory (LDAP) is to answer behind it: the directory's
//! root entry, which is shown without a sign-in (RFC 4512, 5.1). The port of a directory that
//! hangs goes on taking connections, and nobody can sign in (#14359).

use crate::monitors::network::write_probe_seconds;
use crate::monitors::snmp::{ber_read_tlv, ber_tlv};
use crate::monitors::tls_failures::broken_handshake_words;
use ou_tls::{Check, Connector, Options, Roots, TlsError};
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

/// The ports on which a directory speaks TLS from the first byte: its own, and the one of Active
/// Directory's global catalog.
const TLS_PORTS: [u16; 2] = [636, 3269];

/// More of an answer is not read. Active Directory's has 3 KB.
const LONGEST_ANSWER: usize = 1024 * 1024;

// The tags of LDAP's messages and of what stands in them (RFC 4511, appendix B).
const BOOLEAN: u8 = 0x01;
const INTEGER: u8 = 0x02;
const TEXT: u8 = 0x04;
const ENUMERATED: u8 = 0x0a;
const SEQUENCE: u8 = 0x30;
const UNBIND: u8 = 0x42;
const SEARCH: u8 = 0x63;
const ENTRY: u8 = 0x64;
const RESULT: u8 = 0x65;
const NOTICE: u8 = 0x78;
const HAS_ATTRIBUTE: u8 = 0x87;

/// Why no directory answered, though the port took the connection.
#[derive(Debug, Error)]
pub(super) enum NoAnswer {
    #[error("The port took the connection, but no LDAP answer came within {}.", write_probe_seconds(*.0))]
    Late(Duration),
    #[error("The port took the connection, but the server closed it without an LDAP answer.")]
    Closed,
    #[error("The port took the connection, but what the server answered is not LDAP.")]
    NotLdap,
    /// By the code of its result.
    #[error("The port took the connection, but the directory answered that it cannot serve requests (LDAP result code {0}).")]
    CannotServe(u8),
    #[error("The port took the connection, but the directory could not be asked over TLS. {0}")]
    Tls(String),
}

impl From<std::io::Error> for NoAnswer {
    fn from(error: std::io::Error) -> Self {
        // A server can also refuse the client's side of TLS after the handshake.
        match TlsError::of(&error) {
            Some(_) => Self::Tls(broken_handshake_words(&error)),
            None => Self::Closed,
        }
    }
}

/// Asks the directory behind `connection`, which `port` of `host` took, for its root entry, in
/// what is left of `timeout` until `deadline`. Whose certificate the directory has makes no
/// difference: nothing secret is sent, and an SSL Certificate monitor watches certificates.
pub(super) async fn ask<S>(
    connection: S,
    host: &str,
    port: u16,
    timeout: Duration,
    deadline: tokio::time::Instant,
) -> Result<(), NoAnswer>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let answered = async {
        if !TLS_PORTS.contains(&port) {
            return read_root_entry(connection).await;
        }
        let options = Options {
            check: Check::Skipped,
            ..Options::default()
        };
        let connector = Connector::new(&Roots::of_der([]), options)
            .map_err(|error| NoAnswer::Tls(error.to_string()))?;
        let connection = (connector.connect(host, connection).await)
            .map_err(|error| NoAnswer::Tls(broken_handshake_words(&error)))?;
        read_root_entry(connection).await
    };
    let in_time = tokio::time::timeout_at(deadline, answered).await;
    in_time.unwrap_or(Err(NoAnswer::Late(timeout)))
}

async fn read_root_entry<S>(mut connection: S) -> Result<(), NoAnswer>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    connection.write_all(&search_for_root_entry()).await?;
    connection.flush().await?;
    let mut said = Vec::new();
    loop {
        let message = next_message(&mut connection, &mut said).await?;
        if ends_search(&message)? {
            break;
        }
    }
    // The directory has answered, whatever becomes of the goodbye. Without one its log would tell
    // of a lost connection at every check.
    let _ = connection.write_all(&message(2, UNBIND, &[])).await;
    let _ = connection.shutdown().await;
    Ok(())
}

fn message(number: u8, operation: u8, content: &[u8]) -> Vec<u8> {
    let parts = [ber_tlv(INTEGER, &[number]), ber_tlv(operation, content)];
    ber_tlv(SEQUENCE, &parts.concat())
}

/// The first message of a session: a search (RFC 4511, 4.5.1) for the root entry.
fn search_for_root_entry() -> Vec<u8> {
    let search = [
        // The entry without a name, and nothing under it.
        ber_tlv(TEXT, b""),
        ber_tlv(ENUMERATED, &[0]),
        // No alias is followed. The server's own limits to entries and seconds are enough.
        ber_tlv(ENUMERATED, &[0]),
        ber_tlv(INTEGER, &[0]),
        ber_tlv(INTEGER, &[0]),
        // All attributes, with their values.
        ber_tlv(BOOLEAN, &[0]),
        ber_tlv(HAS_ATTRIBUTE, b"objectClass"),
        ber_tlv(SEQUENCE, &[]),
    ];
    message(1, SEARCH, &search.concat())
}

/// The next message that `connection` brings. What came after it stays in `said`.
async fn next_message<S>(connection: &mut S, said: &mut Vec<u8>) -> Result<Vec<u8>, NoAnswer>
where
    S: AsyncRead + Unpin,
{
    loop {
        if said.first().is_some_and(|tag| *tag != SEQUENCE) || said.len() > LONGEST_ANSWER {
            return Err(NoAnswer::NotLdap);
        }
        // An error means that the rest of the message has to come.
        if let Ok((_, message, rest)) = ber_read_tlv(said) {
            let (message, rest) = (message.to_vec(), rest.to_vec());
            *said = rest;
            return Ok(message);
        }
        if connection.read_buf(said).await? == 0 {
            return Err(NoAnswer::Closed);
        }
    }
}

/// Whether the search ends with `message`: its result comes after the root entry. A directory
/// that shows the entry to nobody says so in the result, and has answered as well.
fn ends_search(message: &[u8]) -> Result<bool, NoAnswer> {
    let (number, operation, content) = operation_of(message).ok_or(NoAnswer::NotLdap)?;
    let result_code = || match ber_read_tlv(content) {
        Ok((ENUMERATED, [code], _)) => Ok(*code),
        _ => Err(NoAnswer::NotLdap),
    };
    match (number, operation) {
        ([1], ENTRY) => Ok(false),
        ([1], RESULT) => match result_code()? {
            // Busy, unavailable, an error of its own (RFC 4511, appendix A).
            code @ (51 | 52 | 80) => Err(NoAnswer::CannotServe(code)),
            _ => Ok(true),
        },
        // What a server says before it hangs up by itself (RFC 4511, 4.4.1).
        ([0], NOTICE) => Err(NoAnswer::CannotServe(result_code()?)),
        _ => Err(NoAnswer::NotLdap),
    }
}

/// The number of `message`, the tag of its operation and what that holds.
fn operation_of(message: &[u8]) -> Option<(&[u8], u8, &[u8])> {
    let (INTEGER, number, rest) = ber_read_tlv(message).ok()? else {
        return None;
    };
    let (operation, content, _) = ber_read_tlv(rest).ok()?;
    Some((number, operation, content))
}

#[cfg(test)]
mod tests;

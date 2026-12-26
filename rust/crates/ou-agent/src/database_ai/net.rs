//! The one connection a Redis or MongoDB command is sent on: TCP to the configured address, TLS
//! when the collector's switches say so (Node's `buildTlsOptions`): never "accept anything"
//! unless asked to, SNI for a host name and never for an address, the CA file's certificates
//! alone when it is given (else those the agent trusts anywhere). Failures carry the names Node's
//! sockets gave them (`ECONNREFUSED`, `ENOTFOUND`, a certificate's problem), so the executor
//! says what to change the way Node's did.

use super::settings::DatabaseTlsMode;
use super::types::DbError;
use crate::trust::agent_roots;
use ou_http_kit::{
    connect_to_one_of, node_tls_config_with, tls_error, CertificateCheck, ClientTls, TrustRoots,
};
use std::error::Error;
use std::net::{IpAddr, SocketAddr};
use tokio::io::{AsyncRead, AsyncWrite};

/// How a connection speaks TLS, with the CA bundle read for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseTlsOptions {
    pub mode: DatabaseTlsMode,
    /// The PEM CA bundle (`ONEUPTIME_AI_DATABASE_CA_FILE`'s contents), or `None`.
    pub ca: Option<String>,
}

/// A byte stream to the server, plain or TLS.
pub trait DatabaseStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> DatabaseStream for T {}

/// What Node calls a connection failure, from the error the system gave.
pub fn io_code(err: &std::io::Error) -> Option<&'static str> {
    use std::io::ErrorKind;
    Some(match err.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::HostUnreachable => "EHOSTUNREACH",
        ErrorKind::NetworkUnreachable => "ENETUNREACH",
        ErrorKind::TimedOut => "ETIMEDOUT",
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => "ECONNRESET",
        ErrorKind::BrokenPipe => "EPIPE",
        ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        _ => return None,
    })
}

/// Why the TLS connection failed, if `error` is about one.
pub fn tls_failure(error: &(dyn Error + 'static)) -> Option<DbError> {
    let reason = tls_error(error)?;
    Some(DbError {
        code: reason.code(),
        message: reason.to_string(),
        tls: Some(Box::new(reason)),
        ..DbError::default()
    })
}

/// An I/O failure on the connection to `endpoint`, as Node's socket would have named it.
pub fn io_failure(err: &std::io::Error, endpoint: &str) -> DbError {
    if let Some(failure) = tls_failure(err) {
        return failure;
    }
    match io_code(err) {
        Some(code @ ("ECONNREFUSED" | "EHOSTUNREACH" | "ENETUNREACH" | "ETIMEDOUT")) => {
            DbError::coded(code, format!("connect {code} {endpoint}"))
        }
        Some(code @ "ECONNRESET") => DbError::coded(code, format!("read {code}")),
        Some(code @ "EPIPE") => DbError::coded(code, format!("write {code}")),
        Some(code) => DbError::coded(code, format!("{code}: {err}")),
        None if err.kind() == std::io::ErrorKind::UnexpectedEof => {
            DbError::message("Connection is closed (the server closed it).")
        }
        None => DbError::message(err.to_string()),
    }
}

/// A name lookup failure, as Node's `getaddrinfo` names it.
pub fn lookup_failure(host: &str, err: &std::io::Error) -> DbError {
    let text = err.to_string().to_lowercase();
    if text.contains("temporary failure") || text.contains("try again") {
        DbError::coded("EAI_AGAIN", format!("getaddrinfo EAI_AGAIN {host}"))
    } else {
        DbError::coded("ENOTFOUND", format!("getaddrinfo ENOTFOUND {host}"))
    }
}

/// TCP to `host:port`: every address the name resolves to, in turn.
pub async fn connect_tcp(host: &str, port: u16) -> Result<tokio::net::TcpStream, DbError> {
    let endpoint = super::settings::format_database_endpoint(host, port);
    let addresses: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => match tokio::net::lookup_host((host, port)).await {
            Ok(addresses) => addresses.collect(),
            Err(err) => return Err(lookup_failure(host, &err)),
        },
    };
    if addresses.is_empty() {
        let words = format!("getaddrinfo ENOTFOUND {host}");
        return Err(DbError::coded("ENOTFOUND", words));
    }
    let stream = connect_to_one_of(&addresses)
        .await
        .map_err(|err| io_failure(&err, &endpoint))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// The TLS of a connection, `None` where it is off. A CA file is trusted alone.
fn client_tls(tls: &DatabaseTlsOptions) -> Result<Option<ClientTls>, String> {
    let check = match tls.mode {
        DatabaseTlsMode::Off => return Ok(None),
        DatabaseTlsMode::Verify => CertificateCheck::Required,
        DatabaseTlsMode::NoVerify => CertificateCheck::Skipped,
    };
    let roots = match &tls.ca {
        Some(pem) => TrustRoots::of_pem(pem.as_bytes()),
        None => agent_roots(),
    };
    node_tls_config_with(check, &roots)?.offering(&[]).map(Some)
}

/// The connection to `host:port`, TLS as `tls` says.
pub async fn connect_stream(
    host: &str,
    port: u16,
    tls: &DatabaseTlsOptions,
) -> Result<Box<dyn DatabaseStream>, DbError> {
    let tls = client_tls(tls).map_err(|words| DbError::coded("EPROTO", words))?;
    let tcp = connect_tcp(host, port).await?;
    let Some(tls) = tls else {
        return Ok(Box::new(tcp));
    };
    match tls.connect(host, tcp).await {
        Ok(stream) => Ok(Box::new(stream)),
        Err(err) => {
            let endpoint = super::settings::format_database_endpoint(host, port);
            Err(io_failure(&err, &endpoint))
        }
    }
}

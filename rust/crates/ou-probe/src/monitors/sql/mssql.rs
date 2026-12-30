//! Microsoft SQL Server for the SQL Query and Database monitors, as the TS probe ran it with
//! mssql and tedious (`SqlMonitor.runMicrosoftSqlServerQuery`,
//! `buildMicrosoftSqlServerPoolConfig`, `DatabaseMonitor.openSqlServerSession`). A request
//! that fails keeps every message SQL Server sent, as mssql did. Windows Integrated
//! Authentication, which msnodesqlv8 and Microsoft's ODBC driver did, is tiberius's, with
//! Kerberos's own library (GSSAPI), and only in the builds that link it: `--cfg
//! ou_mssql_integrated_auth`, which `rust/Dockerfile.probe` sets. The other images hold this code
//! too, and have no Kerberos.

use crate::monitors::custom_code::js_number_to_string;
use crate::monitors::sql::{
    connect_tcp, js_iso_string, js_number_value, server_addresses, validator::runnable_query,
    DbError, JsRow, RowsRead, SqlConnectionConfig,
};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use futures::TryStreamExt;
use ou_data_source_reader::sql_server::{instance_port, sent_on_to};
use ou_http_kit::{AnswerSize, CountedAnswers};
#[cfg(ou_mssql_integrated_auth)]
use ou_runtime::faults;
use parking_lot::Mutex;
use serde_json::Value;
#[cfg(ou_mssql_integrated_auth)]
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, FromSql, Row};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};
use tracing::field::{Field, Visit};
use tracing::instrument::WithSubscriber;
use tracing::level_filters::LevelFilter;
use tracing::{Dispatch, Event, Level, Metadata, Subscriber};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

/// The name every session gives itself (`appName`), the Database monitor's too.
const APPLICATION_NAME: &str = "OneUptimeProbe-SQLMonitor";

/// How long the TS probe waited for the rollback and for the pool to close.
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// What a monitor set to Windows Integrated Authentication is told by a build without Kerberos.
#[cfg(not(ou_mssql_integrated_auth))]
pub(crate) const WINDOWS_AUTHENTICATION_UNAVAILABLE: &str = "Windows Integrated Authentication \
    is not available in this probe build. Run the probe from its own image (oneuptime/probe), \
    which can sign in to SQL Server with Kerberos, or use a SQL Server login (username and \
    password) for this monitor.";

/// What GSSAPI says before the mechanism's own words, which name the problem.
#[cfg(any(test, ou_mssql_integrated_auth))]
const GSSAPI_PREFIX: &str = "Unspecified GSS failure.  Minor code may provide more information (";

/// The settings that name what the probe signs in with, and what each names.
#[cfg(any(test, ou_mssql_integrated_auth))]
const KERBEROS_FILES: [(&str, &str); 2] =
    [("KRB5_CLIENT_KTNAME", "keytab"), ("KRB5CCNAME", "ticket")];

/// Where Kerberos keeps root's ticket. The probe ran as root up to 18.7, and took it from there.
#[cfg(any(test, ou_mssql_integrated_auth))]
const ROOTS_TICKET: &str = "/tmp/krb5cc_0";

/// Exact tedious 20 `EENCRYPT` error when the step enables SSL (`encrypt: true`) but the server
/// declines encryption (`OFF` or `NOT_SUP`).
pub(crate) const EENCRYPT_SERVER_REFUSED: &str = "Server did not negotiate encryption, but the \
    'encrypt' config option is set to `true`. Set 'encrypt' to `false` to allow unencrypted \
    connections.";

/// Exact tedious 20 `EENCRYPT` error when the step disables SSL (`encrypt: false`) but the server
/// requires encryption (`ON` or `REQ`).
pub(crate) const EENCRYPT_SERVER_REQUIRED: &str =
    "Server requires encryption, set 'encrypt' config option to `true`.";

/// Exact tedious 20 `EENCRYPT` error when a PRELOGIN response repeats option `ENCRYPTION` (`0x01`).
pub(crate) const EENCRYPT_DUPLICATE_OPTION: &str =
    "Duplicate ENCRYPTION option in PRELOGIN response";

/// Exact tedious 20 `EENCRYPT` error when a PRELOGIN response carries a malformed `ENCRYPTION` option.
pub(crate) const EENCRYPT_MALFORMED_OPTION: &str =
    "Malformed ENCRYPTION option in PRELOGIN response";

const PRELOGIN_OPTION_ENCRYPTION: u8 = 0x01;
const PRELOGIN_OPTION_TERMINATOR: u8 = 0xff;
const PRELOGIN_ENCRYPT_ON: u8 = 0x01;
const PRELOGIN_ENCRYPT_REQ: u8 = 0x03;

/// Validates a server TDS PRELOGIN response payload against tedious 20's encryption rules.
fn validate_prelogin_encryption(payload: &[u8], use_ssl: bool) -> Result<(), DbError> {
    let mut off = 0usize;
    let mut enc_entry: Option<(usize, usize)> = None;
    let header_end = loop {
        if off >= payload.len() {
            return Ok(());
        }
        let token = payload[off];
        if token == PRELOGIN_OPTION_TERMINATOR {
            break off + 1;
        }
        if off + 5 > payload.len() {
            return Ok(());
        }
        let opt_offset = usize::from(u16::from_be_bytes([payload[off + 1], payload[off + 2]]));
        let opt_len = usize::from(u16::from_be_bytes([payload[off + 3], payload[off + 4]]));
        if token == PRELOGIN_OPTION_ENCRYPTION {
            if enc_entry.is_some() {
                return Err(DbError::coded(EENCRYPT_DUPLICATE_OPTION, "EENCRYPT"));
            }
            if opt_len == 0 || opt_offset.saturating_add(opt_len) > payload.len() {
                return Err(DbError::coded(EENCRYPT_MALFORMED_OPTION, "EENCRYPT"));
            }
            enc_entry = Some((opt_offset, opt_len));
        }
        off += 5;
    };

    let Some((enc_offset, _)) = enc_entry else {
        if use_ssl {
            return Err(DbError::coded(EENCRYPT_SERVER_REFUSED, "EENCRYPT"));
        }
        return Ok(());
    };
    if enc_offset < header_end || enc_offset >= payload.len() {
        return Err(DbError::coded(EENCRYPT_MALFORMED_OPTION, "EENCRYPT"));
    }
    let enc_byte = payload[enc_offset];
    let server_encrypts = enc_byte == PRELOGIN_ENCRYPT_ON || enc_byte == PRELOGIN_ENCRYPT_REQ;
    if use_ssl && !server_encrypts {
        return Err(DbError::coded(EENCRYPT_SERVER_REFUSED, "EENCRYPT"));
    }
    if !use_ssl && server_encrypts {
        return Err(DbError::coded(EENCRYPT_SERVER_REQUIRED, "EENCRYPT"));
    }
    Ok(())
}

/// Transparently inspects the server's first TDS PRELOGIN response packet (`0x04`) so TLS
/// negotiation matches tedious 20's `EENCRYPT` checks (including refusing `use_ssl=false` when
/// the server responds `ON`/`REQ`, which tiberius would otherwise silently upgrade to TLS).
struct PreloginInspectingStream {
    inner: TcpStream,
    use_ssl: bool,
    recorded_error: Arc<Mutex<Option<DbError>>>,
    state: PreloginInspectState,
}

enum PreloginInspectState {
    ReadingPacket {
        buf: Vec<u8>,
        target_len: Option<usize>,
    },
    DrainingPacket {
        buf: Vec<u8>,
        pos: usize,
    },
    Passthrough,
}

impl PreloginInspectingStream {
    fn new(inner: TcpStream, use_ssl: bool, recorded_error: Arc<Mutex<Option<DbError>>>) -> Self {
        Self {
            inner,
            use_ssl,
            recorded_error,
            state: PreloginInspectState::ReadingPacket {
                buf: Vec::with_capacity(64),
                target_len: None,
            },
        }
    }
}

impl AsyncRead for PreloginInspectingStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.as_mut().get_mut();
        loop {
            match &mut this.state {
                PreloginInspectState::Passthrough => {
                    return Pin::new(&mut this.inner).poll_read(cx, out);
                }
                PreloginInspectState::DrainingPacket { buf, pos } => {
                    let avail = &buf[*pos..];
                    let take = avail.len().min(out.remaining());
                    out.put_slice(&avail[..take]);
                    *pos += take;
                    if *pos >= buf.len() {
                        this.state = PreloginInspectState::Passthrough;
                    }
                    return Poll::Ready(Ok(()));
                }
                PreloginInspectState::ReadingPacket { buf, target_len } => {
                    let want = target_len.unwrap_or(8).saturating_sub(buf.len());
                    if want > 0 {
                        let mut scratch = vec![0u8; want.min(4096)];
                        let mut rb = ReadBuf::new(&mut scratch);
                        match Pin::new(&mut this.inner).poll_read(cx, &mut rb) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                            Poll::Ready(Ok(())) => {
                                let n = rb.filled().len();
                                if n == 0 {
                                    // Peer closed early: hand back whatever we read and let tiberius report EOF.
                                    let partial = std::mem::take(buf);
                                    if partial.is_empty() {
                                        this.state = PreloginInspectState::Passthrough;
                                        return Poll::Ready(Ok(()));
                                    }
                                    this.state = PreloginInspectState::DrainingPacket {
                                        buf: partial,
                                        pos: 0,
                                    };
                                    continue;
                                }
                                buf.extend_from_slice(rb.filled());
                            }
                        }
                    }
                    if target_len.is_none() && buf.len() >= 8 {
                        let pkt_type = buf[0];
                        let pkt_len = usize::from(u16::from_be_bytes([buf[2], buf[3]]));
                        if pkt_type != 0x04 || pkt_len < 8 {
                            let raw = std::mem::take(buf);
                            this.state = PreloginInspectState::DrainingPacket { buf: raw, pos: 0 };
                            continue;
                        }
                        *target_len = Some(pkt_len);
                    }
                    if let Some(pkt_len) = *target_len {
                        if buf.len() >= pkt_len {
                            if let Err(err) =
                                validate_prelogin_encryption(&buf[8..pkt_len], this.use_ssl)
                            {
                                let msg = err.message.clone();
                                *this.recorded_error.lock() = Some(err);
                                this.state = PreloginInspectState::Passthrough;
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    msg,
                                )));
                            }
                            let ready_pkt = std::mem::take(buf);
                            this.state = PreloginInspectState::DrainingPacket {
                                buf: ready_pkt,
                                pos: 0,
                            };
                        }
                    }
                }
            }
        }
    }
}

impl AsyncWrite for PreloginInspectingStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Where tiberius logs each error token it reads, at `ERROR`, with its `message` and `code`.
const ERROR_TOKEN_LOG_TARGET: &str = "tiberius::tds::stream::token";

tokio::task_local! {
    /// What SQL Server said to the request being read, in order.
    static SERVER_ERRORS: Arc<Mutex<Vec<DbError>>>;
}

/// What a request is read under: it hears tiberius's log of the error tokens alone, and keeps
/// them. tiberius keeps the first message SQL Server sends as its error, and drops the rest;
/// mssql kept every one, the last as the error and the others before it in
/// `precedingErrors`, and the permission a DMV read lacks is only ever named before the last.
static SERVER_ERROR_LOG: LazyLock<Dispatch> = LazyLock::new(|| {
    let error_tokens = filter_fn(is_error_token).with_max_level_hint(LevelFilter::ERROR);
    Dispatch::new(tracing_subscriber::registry().with(ErrorTokenLog.with_filter(error_tokens)))
});

/// Keeps each error token tiberius logs for the request being read.
struct ErrorTokenLog;

fn is_error_token(metadata: &Metadata<'_>) -> bool {
    metadata.target() == ERROR_TOKEN_LOG_TARGET && *metadata.level() == Level::ERROR
}

impl<S: Subscriber> Layer<S> for ErrorTokenLog {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut error = DbError {
            code: Some("EREQUEST".to_string()),
            ..DbError::default()
        };
        event.record(&mut ErrorToken(&mut error));
        let _ = SERVER_ERRORS.try_with(|errors| errors.lock().push(error));
    }
}

/// Reads an error token's `message` and `code` (its number) from tiberius's log of it.
struct ErrorToken<'a>(&'a mut DbError);

impl Visit for ErrorToken<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.message = format!("{value:?}");
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "code" {
            self.0.number = i64::try_from(value).ok();
        }
    }
}

type MsSqlClient = Client<Compat<CountedAnswers<PreloginInspectingStream>>>;

/// An open connection.
pub(crate) struct MsSqlSession {
    client: MsSqlClient,
    size: AnswerSize,
    /// mssql's `requestTimeout`: the statement timeout, for every request.
    request_timeout: Duration,
    /// The statement timeout as the step gave it, in milliseconds.
    request_timeout_ms: f64,
}

/// How the session signs in: with the step's SQL Server login, or as the domain account whose
/// Kerberos ticket or keytab the probe holds. Kerberos's library finds either itself
/// (`KRB5CCNAME`, `KRB5_CLIENT_KTNAME`).
fn authentication(config: &SqlConnectionConfig) -> Result<AuthMethod, DbError> {
    if !config.use_windows_integrated_authentication {
        return Ok(AuthMethod::sql_server(&config.username, &config.password));
    }
    #[cfg(ou_mssql_integrated_auth)]
    return Ok(AuthMethod::Integrated);
    #[cfg(not(ou_mssql_integrated_auth))]
    Err(DbError::new(WINDOWS_AUTHENTICATION_UNAVAILABLE))
}

/// Runs a sign-in with Kerberos on a blocking thread: its library blocks while it reads the
/// ticket and asks the domain controller for one, which would hold up the probe's other checks.
/// Any other sign-in runs where it is.
#[cfg(ou_mssql_integrated_auth)]
async fn on_a_blocking_thread<T: Send + 'static>(
    sign_in: impl Future<Output = tiberius::Result<T>> + Send + 'static,
    config: &SqlConnectionConfig,
) -> tiberius::Result<T> {
    if !config.use_windows_integrated_authentication {
        return sign_in.await;
    }
    let stopped = |why: String| tiberius::error::Error::Io {
        kind: io::ErrorKind::Other,
        message: why,
    };
    // The caller stops waiting at the same time; this one ends the thread's work too.
    let timeout = config.connection_timeout();
    let runtime = tokio::runtime::Handle::current();
    faults::blocking(move || {
        runtime.block_on(async { tokio::time::timeout(timeout, sign_in).await })
    })
    .await
    .map_err(|error| stopped(error.to_string()))?
    .map_err(|error| stopped(error.to_string()))?
}

/// What the driver is told: whom to sign in to, at which port, and how.
fn driver_settings(config: &SqlConnectionConfig, port: u16, authentication: AuthMethod) -> Config {
    let (server, _) = config.server_and_instance();
    let mut tds = Config::new();
    tds.host(server);
    tds.port(port);
    if !config.database_name.is_empty() {
        tds.database(&config.database_name);
    }
    tds.application_name(APPLICATION_NAME);
    tds.authentication(authentication);
    // `encrypt: useSsl`, and `trustServerCertificate` unless the step checks the certificate.
    if config.use_ssl {
        tds.encryption(EncryptionLevel::Required);
        if !config.reject_unauthorized_ssl {
            tds.trust_cert();
        }
    } else {
        tds.encryption(EncryptionLevel::NotSupported);
        tds.trust_cert();
    }
    tds
}

/// A sign-in that came to nothing: why, and where the server sends its client on to, if it does.
struct NotSignedIn {
    error: DbError,
    sent_on_to: Option<(String, u16)>,
}

impl From<DbError> for NotSignedIn {
    fn from(error: DbError) -> Self {
        Self {
            error,
            sent_on_to: None,
        }
    }
}

/// Opens a session as mssql's `ConnectionPool.connect` did. An instance that the host names
/// answers at the port that its server says, whatever port the step names. A server that sends
/// the probe on to another one is followed there, once, where the check may reach it.
pub(crate) async fn connect(config: &SqlConnectionConfig) -> Result<MsSqlSession, DbError> {
    let mut place = match config.server_and_instance() {
        (_, Some(_)) => config.host.clone(),
        (server, None) => format!("{server}:{}", config.port()?),
    };
    let size = AnswerSize::of_a_row();
    let opened = tokio::time::timeout(config.connection_timeout(), async {
        let refused = match sign_in(config, &place, &size).await {
            Ok(client) => return Ok(client),
            Err(refused) => refused,
        };
        let (Some((host, port)), Some(hosts)) = (refused.sent_on_to, &config.onward.0) else {
            return Err(refused.error);
        };
        place = format!("{host}:{port} (redirected from {place})");
        let addresses = hosts.addresses(&host, port).await.map_err(DbError::new)?;
        let onward = SqlConnectionConfig {
            host,
            port: Ok(port),
            pinned_ips: Some(addresses),
            ..config.clone()
        };
        let signed_in = sign_in(&onward, &place, &size).await;
        signed_in.map_err(|refused| refused.error)
    })
    .await;
    let client = opened.map_err(|_| {
        DbError::coded(
            format!(
                "Failed to connect to {place} in {}ms",
                js_number_to_string(config.connection_timeout_ms)
            ),
            "ETIMEOUT",
        )
    })??;
    Ok(MsSqlSession {
        client,
        size,
        request_timeout: config.statement_timeout(),
        request_timeout_ms: config.statement_timeout_ms,
    })
}

/// Signs in to the server that `config` names, which an error calls `place`.
async fn sign_in(
    config: &SqlConnectionConfig,
    place: &str,
    size: &AnswerSize,
) -> Result<MsSqlClient, NotSignedIn> {
    let authentication = authentication(config)?;
    let (server, instance) = config.server_and_instance();
    let port = match instance {
        Some(instance) => instance_port(server, instance, &server_addresses(config).await?)
            .await
            .map_err(|unknown| DbError::coded(unknown, "EINSTLOOKUP"))?,
        None => config.port()?,
    };
    let tcp = connect_tcp(config, port).await.map_err(|failure| {
        DbError::coded(
            format!("Failed to connect to {place} - {}", failure.message),
            failure.code.as_deref().unwrap_or("ESOCKET"),
        )
    })?;
    let prelogin_error = Arc::new(Mutex::new(None::<DbError>));
    let said = Arc::new(Mutex::new(Vec::new()));
    let inspected = PreloginInspectingStream::new(tcp, config.use_ssl, Arc::clone(&prelogin_error));
    let counted = CountedAnswers::new(inspected, size.clone());
    let tds = driver_settings(config, port, authentication);
    let sign_in = SERVER_ERRORS.scope(
        Arc::clone(&said),
        Client::connect(tds, counted.compat_write()).with_subscriber(SERVER_ERROR_LOG.clone()),
    );
    #[cfg(ou_mssql_integrated_auth)]
    let sign_in = on_a_blocking_thread(sign_in, config);
    let error = match sign_in.await {
        Ok(client) => return Ok(client),
        Err(error) => error,
    };
    if let Some(eencrypt) = prelogin_error.lock().take() {
        return Err(eencrypt.into());
    }
    #[cfg(ou_mssql_integrated_auth)]
    if let tiberius::error::Error::Gssapi(said) = &error {
        let closed = closed_to_the_probe(
            rustix::process::geteuid().as_raw(),
            |name| std::env::var(name).ok(),
            |file| std::fs::File::open(file).map(drop),
        );
        return Err(DbError::new(kerberos_error(said, &closed, server, port)).into());
    }
    let sent_on_to = sent_on_to(&error);
    let said = said.lock().split_off(0);
    let error = request_error(mssql_connect_error(error, config.use_ssl, place), said);
    Err(NotSignedIn { error, sent_on_to })
}

impl MsSqlSession {
    /// Runs a batch whose rows are not read.
    pub(crate) async fn execute(&mut self, sql: &str) -> Result<(), DbError> {
        self.fetch(sql).await.map(drop)
    }

    /// Runs a batch and reads its first result set (`result.recordset`).
    pub(crate) async fn fetch(&mut self, sql: &str) -> Result<Vec<JsRow>, DbError> {
        self.fetch_into(sql, RowsRead::kept()).await
    }

    async fn fetch_into(&mut self, sql: &str, mut rows: RowsRead) -> Result<Vec<JsRow>, DbError> {
        let (client, size) = (&mut self.client, &self.size);
        let run = async {
            let mut stream = client.simple_query(sql).await?.into_row_stream();
            while let Some(row) = stream.try_next().await? {
                size.row_is_read();
                // An error may come after the rows of a later result, so they are read too.
                if row.result_index() > 0 {
                    continue;
                }
                if let Err(refused) = rows.push(row.len(), || mssql_row(&row)) {
                    return Ok::<_, tiberius::error::Error>(Err(refused));
                }
            }
            Ok(Ok(()))
        };
        let said = Arc::new(Mutex::new(Vec::new()));
        let run = SERVER_ERRORS.scope(
            Arc::clone(&said),
            run.with_subscriber(SERVER_ERROR_LOG.clone()),
        );
        match tokio::time::timeout(self.request_timeout, run).await {
            Ok(Ok(read)) => read.map(|()| rows.into_rows()),
            Ok(Err(error)) => Err(match size.refusal() {
                Some(refusal) => DbError::new(refusal),
                None => request_error(mssql_error(error), said.lock().split_off(0)),
            }),
            Err(_) => Err(DbError::coded(
                format!(
                    "Timeout: Request failed to complete in {}ms",
                    js_number_to_string(self.request_timeout_ms)
                ),
                "ETIMEOUT",
            )),
        }
    }

    /// Ends the session, or drops a connection that does not end in time.
    pub(crate) async fn close(self) {
        let _ = tokio::time::timeout(TEARDOWN_TIMEOUT, self.client.close()).await;
    }
}

/// Runs a SQL Query check's query (`SqlMonitor.runMicrosoftSqlServerQuery`): in a
/// transaction that is always rolled back, at most `max_rows + 1` rows (`SET ROWCOUNT`).
pub(crate) async fn run_query(
    config: &SqlConnectionConfig,
    query: &str,
    max_rows: usize,
) -> Result<Vec<JsRow>, DbError> {
    let mut session = connect(config).await?;
    let rows = match session.execute("BEGIN TRANSACTION").await {
        Err(error) => Err(error),
        Ok(()) => {
            // The request timeout bounds the query itself, as tedious's did.
            let rows = match session
                .execute(&format!("SET ROWCOUNT {}", max_rows + 1))
                .await
            {
                Err(error) => Err(error),
                Ok(()) => {
                    let counted = RowsRead::counted();
                    session.fetch_into(runnable_query(query), counted).await
                }
            };
            let rollback = tokio::time::timeout(
                TEARDOWN_TIMEOUT,
                session.execute("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION"),
            )
            .await;
            if let Ok(Err(error)) = rollback {
                tracing::debug!("SQL Server monitor rollback failed: {}", error.message);
            }
            rows
        }
    };
    session.close().await;
    rows
}

/// A request's error as mssql gave it: the last message SQL Server `said`, the others before
/// it. Without any, as tiberius gave it.
fn request_error(error: DbError, mut said: Vec<DbError>) -> DbError {
    match said.pop() {
        Some(last) if error.code.as_deref() == Some("EREQUEST") => DbError {
            preceding: said,
            ..last
        },
        _ => error,
    }
}

/// Maps a connection-phase driver error into tedious 20 wording (preserving `EENCRYPT`). `place` is
/// where the connection went.
fn mssql_connect_error(error: tiberius::error::Error, use_ssl: bool, place: &str) -> DbError {
    match error {
        tiberius::error::Error::Protocol(said)
            if said.contains("Server does not allow the requested encryption level") =>
        {
            let why = match use_ssl {
                true => EENCRYPT_SERVER_REFUSED,
                false => EENCRYPT_SERVER_REQUIRED,
            };
            DbError::coded(why, "EENCRYPT")
        }
        tiberius::error::Error::Tls(why) => {
            DbError::coded(format!("Failed to connect to {place} - {why}"), "ESOCKET")
        }
        other => mssql_error(other),
    }
}

/// The keytab or the ticket that `user`, whom the probe runs as, may not read, as a sentence, or
/// nothing. Of such a file Kerberos says only that it has no credentials. `setting` reads the
/// probe's environment, and `open` tries to open a file.
#[cfg(any(test, ou_mssql_integrated_auth))]
fn closed_to_the_probe(
    user: u32,
    setting: impl Fn(&str) -> Option<String>,
    open: impl Fn(&str) -> io::Result<()>,
) -> String {
    let fails_as =
        |file: &str, kind: io::ErrorKind| open(file).is_err_and(|error| error.kind() == kind);
    let mut is_named = false;
    for (name, what) in KERBEROS_FILES {
        let Some(value) = setting(name).filter(|value| !value.is_empty()) else {
            continue;
        };
        is_named = true;
        // `FILE:/path` and `/path` name a file. The other kinds have no path to open.
        let file = value.strip_prefix("FILE:").unwrap_or(&value);
        if file.starts_with('/') && fails_as(file, io::ErrorKind::PermissionDenied) {
            return format!(
                " The probe may not read the {what} {file}: it runs as user {user}. Make the \
                 file readable by that user."
            );
        }
    }
    if !is_named && user != 0 && !fails_as(ROOTS_TICKET, io::ErrorKind::NotFound) {
        return format!(
            " The probe runs as user {user} and does not take root's ticket, {ROOTS_TICKET}. \
             Give it one that this user may read, or a keytab."
        );
    }
    String::new()
}

/// Why Kerberos would not sign the probe in to `host`, in its own words, with the file that is
/// `closed` to the probe and the service principal it was asked for, which those words leave
/// out, and what to look at.
#[cfg(any(test, ou_mssql_integrated_auth))]
fn kerberos_error(said: &str, closed: &str, host: &str, port: u16) -> String {
    let said = said
        .strip_prefix(GSSAPI_PREFIX)
        .and_then(|said| said.strip_suffix(')'))
        .unwrap_or(said);
    format!(
        "Windows Integrated Authentication failed on the probe: {said}.{closed} The probe asked \
         Kerberos for MSSQLSvc/{host}:{port}. Check that the SQL Server has this service \
         principal name, and that the probe holds a ticket (KRB5CCNAME) or a keytab \
         (KRB5_CLIENT_KTNAME) of a domain account. Or use a SQL Server login (username and \
         password)."
    )
}

/// A driver error as mssql worded it: the server's message and number, or the socket's.
fn mssql_error(error: tiberius::error::Error) -> DbError {
    match error {
        tiberius::error::Error::Server(token) => DbError {
            message: token.message().to_string(),
            code: Some("EREQUEST".to_string()),
            number: Some(i64::from(token.code())),
            ..DbError::default()
        },
        tiberius::error::Error::Io { message, .. } => {
            DbError::coded(format!("Connection lost - {message}"), "ESOCKET")
        }
        other => DbError::new(other.to_string()),
    }
}

/// A row as mssql built it.
fn mssql_row(row: &Row) -> JsRow {
    let mut out = JsRow::default();
    for (column, data) in row.cells() {
        out.insert(column.name(), mssql_cell(data));
    }
    out
}

/// A cell as tedious read it and `coerceCell` reported it: BIGINT as text, DECIMAL and
/// MONEY as numbers, dates as UTC ISO strings (mssql's `useUTC`), GUIDs in upper case,
/// binary as a placeholder.
fn mssql_cell(data: &ColumnData<'static>) -> Value {
    let iso = |date: Option<NaiveDateTime>| {
        date.map_or(Value::Null, |date| {
            Value::String(js_iso_string(date.and_utc()))
        })
    };
    match data {
        ColumnData::U8(value) => value.map_or(Value::Null, Value::from),
        ColumnData::I16(value) => value.map_or(Value::Null, Value::from),
        ColumnData::I32(value) => value.map_or(Value::Null, Value::from),
        ColumnData::I64(value) => value.map_or(Value::Null, |n| Value::String(n.to_string())),
        ColumnData::F32(value) => value.map_or(Value::Null, |n| js_number_value(f64::from(n))),
        ColumnData::F64(value) => value.map_or(Value::Null, js_number_value),
        ColumnData::Bit(value) => value.map_or(Value::Null, Value::Bool),
        ColumnData::String(value) => value
            .as_ref()
            .map_or(Value::Null, |text| Value::String(text.to_string())),
        ColumnData::Guid(value) => value.map_or(Value::Null, |guid| {
            Value::String(guid.to_string().to_uppercase())
        }),
        ColumnData::Binary(value) => value
            .as_ref()
            .map_or(Value::Null, |_| Value::String("[binary]".to_string())),
        ColumnData::Numeric(value) => value.map_or(Value::Null, |n| js_number_value(n.into())),
        ColumnData::Xml(value) => value
            .as_ref()
            .map_or(Value::Null, |xml| Value::String(xml.to_string())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            iso(NaiveDateTime::from_sql(data).ok().flatten())
        }
        ColumnData::Date(_) => iso(NaiveDate::from_sql(data)
            .ok()
            .flatten()
            .and_then(|date| date.and_hms_opt(0, 0, 0))),
        // A time of day was a Date on 1970-01-01.
        ColumnData::Time(_) => iso(NaiveTime::from_sql(data)
            .ok()
            .flatten()
            .map(|time| NaiveDateTime::new(NaiveDate::default(), time))),
        // The date and time are stored in UTC; tedious left the offset out.
        ColumnData::DateTimeOffset(_) => DateTime::<FixedOffset>::from_sql(data)
            .ok()
            .flatten()
            .map_or(Value::Null, |date| {
                Value::String(js_iso_string(date.with_timezone(&Utc)))
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::sql::fakes::{
        self, script, Answer, FakeColumn, KnownHosts, TdsPreloginConfig,
    };
    use crate::monitors::sql::Onward;
    use ou_tls::testing::{Certificate, Wanted, ECDHE_CBC};
    use serde_json::json;
    use std::borrow::Cow;
    use std::net::IpAddr;
    use tiberius::numeric::Numeric;
    use tiberius::time::{Date, DateTime2, DateTimeOffset, SmallDateTime, Time};
    use tiberius::xml::XmlData;
    use tiberius::Uuid;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tracing::{error, info};

    const INT: [u8; 2] = [0x26, 4];
    const NVARCHAR: [u8; 8] = [0xe7, 200, 0, 0x09, 0x04, 0xd0, 0x00, 0x34];

    fn int_cell(value: i32) -> Option<Vec<u8>> {
        let mut cell = vec![4];
        cell.extend_from_slice(&value.to_le_bytes());
        Some(cell)
    }

    fn text_cell(text: &str) -> Option<Vec<u8>> {
        let units = text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let mut cell = (units.len() as u16).to_le_bytes().to_vec();
        cell.extend(units);
        Some(cell)
    }

    fn config_for(addr: std::net::SocketAddr) -> SqlConnectionConfig {
        SqlConnectionConfig::from_json(
            &json!({
                "databaseType": "Microsoft SQL Server",
                "host": addr.ip().to_string(),
                "port": addr.port(),
                "databaseName": "app",
                "username": "monitor",
                "password": concat!("hun", "ter2"),
                "statementTimeoutInMs": 1000,
                "connectionTimeoutInMs": 1000,
            }),
            15_000.0,
        )
    }

    #[test]
    fn cells_read_as_tedious_read_them() {
        let guid = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        for (data, value) in [
            (ColumnData::U8(Some(7)), json!(7)),
            (ColumnData::I16(Some(-7)), json!(-7)),
            (ColumnData::I32(None), Value::Null),
            (
                ColumnData::I64(Some(9_007_199_254_740_993)),
                json!("9007199254740993"),
            ),
            (ColumnData::F32(Some(0.5)), json!(0.5)),
            (ColumnData::F64(Some(2.0)), json!(2)),
            (ColumnData::Bit(Some(true)), json!(true)),
            (ColumnData::String(Some(Cow::from("db"))), json!("db")),
            (
                ColumnData::Guid(Some(guid)),
                json!("01234567-89AB-CDEF-0123-456789ABCDEF"),
            ),
            (
                ColumnData::Binary(Some(Cow::from(vec![1u8]))),
                json!("[binary]"),
            ),
            (ColumnData::Binary(None), Value::Null),
            (
                ColumnData::Numeric(Some(Numeric::new_with_scale(12_345, 2))),
                json!(123.45),
            ),
            (
                ColumnData::Xml(Some(Cow::Owned(XmlData::new("<a/>")))),
                json!("<a/>"),
            ),
            (
                // 2024-01-15 and half a day, in 1/300 s.
                ColumnData::DateTime(Some(tiberius::time::DateTime::new(45_304, 12_960_000))),
                json!("2024-01-15T12:00:00.000Z"),
            ),
            (
                ColumnData::SmallDateTime(Some(SmallDateTime::new(45_304, 90))),
                json!("2024-01-15T01:30:00.000Z"),
            ),
            (
                ColumnData::Date(Some(Date::new(738_899))),
                json!("2024-01-15T00:00:00.000Z"),
            ),
            (
                ColumnData::Time(Some(Time::new(36_000_000, 3))),
                json!("1970-01-01T10:00:00.000Z"),
            ),
            (
                ColumnData::DateTime2(Some(DateTime2::new(Date::new(738_899), Time::new(0, 7)))),
                json!("2024-01-15T00:00:00.000Z"),
            ),
            (
                ColumnData::DateTimeOffset(Some(DateTimeOffset::new(
                    DateTime2::new(Date::new(738_899), Time::new(0, 7)),
                    60,
                ))),
                json!("2024-01-15T00:00:00.000Z"),
            ),
            (ColumnData::DateTime2(None), Value::Null),
            (ColumnData::Date(None), Value::Null),
            (ColumnData::Time(None), Value::Null),
            (ColumnData::DateTimeOffset(None), Value::Null),
        ] {
            assert_eq!(mssql_cell(&data), value, "{data:?}");
        }
    }

    #[tokio::test]
    async fn a_query_runs_capped_in_a_transaction_that_is_rolled_back(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let columns = vec![
            FakeColumn::tds("n", &INT),
            FakeColumn::tds("name", &NVARCHAR),
        ];
        let server = fakes::sql_server(script(vec![(
            "SELECT n",
            Answer::Rows(
                columns,
                vec![
                    vec![int_cell(1), text_cell("db-1")],
                    vec![int_cell(2), text_cell("db-2")],
                ],
            ),
        )]))
        .await?;
        let rows = run_query(&config_for(server.addr), "SELECT n, name FROM t;", 1).await;
        assert_eq!(rows.as_ref().err(), None);
        let rows = rows.unwrap_or_default();
        assert_eq!(rows.len(), 2);
        let mut first = JsRow::default();
        first.insert("n", json!(1));
        first.insert("name", json!("db-1"));
        assert_eq!(rows[0], first);
        assert_eq!(
            server.statements()[1..],
            [
                "BEGIN TRANSACTION",
                "SET ROWCOUNT 2",
                "SELECT n, name FROM t",
                "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION",
            ]
        );
        Ok(())
    }

    /// The error token tiberius logs as it reads one, with fields it does not log today, and
    /// what it might log at another level or elsewhere.
    fn log_as_tiberius_might() {
        const TOKEN: &str = ERROR_TOKEN_LOG_TARGET;
        const MISSING: &str = "Invalid object name 'missing'.";
        error!(target: TOKEN, message = %MISSING, code = 208_u32, state = 1_u64, class = ?16);
        info!(target: TOKEN, message = %"Changed database context to 'master'.", code = 5701_u32);
        error!(target: "tiberius::tds::stream", message = %"Not a token.");
    }

    #[test]
    fn only_tiberius_s_log_of_an_error_token_is_kept() {
        let said = Arc::new(Mutex::new(Vec::new()));
        SERVER_ERRORS.sync_scope(Arc::clone(&said), || {
            tracing::dispatcher::with_default(&SERVER_ERROR_LOG, log_as_tiberius_might);
        });
        assert_eq!(
            *said.lock(),
            [DbError {
                message: "Invalid object name 'missing'.".to_string(),
                code: Some("EREQUEST".to_string()),
                number: Some(208),
                ..DbError::default()
            }]
        );
    }

    #[tokio::test]
    async fn failures_say_what_mssql_said() -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::sql_server(script(vec![
            (
                "SELECT",
                Answer::Error(
                    "208".to_string(),
                    "Invalid object name 'missing'.".to_string(),
                ),
            ),
            (
                "ROLLBACK",
                Answer::Error("3903".to_string(), "No transaction.".to_string()),
            ),
        ]))
        .await?;
        let error = run_query(&config_for(server.addr), "SELECT * FROM missing", 10)
            .await
            .err();
        assert_eq!(
            error,
            Some(DbError {
                message: "Invalid object name 'missing'.".to_string(),
                code: Some("EREQUEST".to_string()),
                number: Some(208),
                ..DbError::default()
            })
        );
        // SQL Server's every message is kept: the last as the error, the others before it.
        let server = fakes::sql_server(script(vec![(
            "sys.dm_os_sys_info",
            Answer::Error(
                "300,297".to_string(),
                "VIEW SERVER STATE permission was denied on object 'server', database 'master'.\n\
                 The user does not have permission to perform this action."
                    .to_string(),
            ),
        )]))
        .await?;
        let error = run_query(
            &config_for(server.addr),
            "SELECT 1 FROM sys.dm_os_sys_info",
            10,
        )
        .await
        .err();
        let denied = DbError {
            message: "VIEW SERVER STATE permission was denied on object 'server', database \
                      'master'."
                .to_string(),
            code: Some("EREQUEST".to_string()),
            number: Some(300),
            ..DbError::default()
        };
        assert_eq!(
            error,
            Some(DbError {
                message: "The user does not have permission to perform this action.".to_string(),
                code: Some("EREQUEST".to_string()),
                number: Some(297),
                preceding: vec![denied],
            })
        );
        // Without what SQL Server said, an error is as tiberius gave it.
        let lost = DbError::coded("Connection lost - reset", "ESOCKET");
        let said = vec![DbError::new("said")];
        assert_eq!(request_error(lost.clone(), said), lost);
        let refused = DbError::coded("Invalid object name 'missing'.", "EREQUEST");
        assert_eq!(request_error(refused.clone(), Vec::new()), refused);
        // A transaction that cannot begin is not rolled back; one with no row cap is.
        let server = fakes::sql_server(script(vec![(
            "BEGIN",
            Answer::Error("3902".to_string(), "No.".to_string()),
        )]))
        .await?;
        assert!(run_query(&config_for(server.addr), "SELECT 1", 10)
            .await
            .is_err());
        assert_eq!(server.statements().len(), 2);
        let server = fakes::sql_server(script(vec![(
            "ROWCOUNT",
            Answer::Error("102".to_string(), "Incorrect syntax.".to_string()),
        )]))
        .await?;
        assert!(run_query(&config_for(server.addr), "SELECT 1", 10)
            .await
            .is_err());
        assert_eq!(
            server.statements().last().map(String::as_str),
            Some("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_named_instance_is_checked_at_the_port_its_server_says(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::sql_server(script(Vec::new())).await?;
        let browser = fakes::sql_server_browser(4, "REPORTS", server.addr.port()).await?;
        // Which port the step names does not count.
        let mut config = SqlConnectionConfig {
            host: "sql01.example.com\\reports".to_string(),
            port: Ok(1433),
            pinned_ips: Some(vec![browser, server.addr.ip()]),
            ..config_for(server.addr)
        };
        connect(&config).await.map_err(|e| e.message)?.close().await;
        assert_eq!(
            server.statements(),
            ["<connect> user=monitor application=OneUptimeProbe-SQLMonitor server=sql01.example.com database=app"]
        );

        config.host = "sql01.example.com\\other".to_string();
        assert_eq!(
            connect(&config).await.err(),
            Some(DbError::coded(
                "Port for other not found in sql01.example.com",
                "EINSTLOOKUP"
            ))
        );

        // Where an instance does not answer, the text says which one it was.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let browser = fakes::sql_server_browser(5, "CLOSED", closed.port()).await?;
        config.host = "sql01.example.com\\CLOSED".to_string();
        config.pinned_ips = Some(vec![browser, closed.ip()]);
        let refused = connect(&config).await.err().unwrap_or_default();
        assert!(
            refused.message.starts_with(
                "Failed to connect to sql01.example.com\\CLOSED - connect ECONNREFUSED"
            ),
            "{}",
            refused.message
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_server_that_sends_the_check_on_is_followed_once_to_a_host_it_may_reach(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let node = fakes::sql_server(script(Vec::new())).await?;
        let (here, port) = (node.addr.ip(), node.addr.port());
        let listener = fakes::sql_server_sending_on("node1.example.com\\SHOP", port).await?;
        let known =
            |hosts: Vec<(&'static str, Vec<IpAddr>)>| Onward(Some(Arc::new(KnownHosts(hosts))));
        let mut config = SqlConnectionConfig {
            onward: known(vec![("node1.example.com", vec![here])]),
            ..config_for(listener.addr)
        };
        connect(&config).await.map_err(|e| e.message)?.close().await;
        assert_eq!(
            node.statements(),
            ["<connect> user=monitor application=OneUptimeProbe-SQLMonitor server=node1.example.com database=app"]
        );

        // Neither a host that is refused, nor one that has no address, nor one that nobody can be
        // asked about is connected to.
        node.received.lock().clear();
        for (onward, why) in [
            (known(vec![]), "node1.example.com may not be connected to"),
            (
                known(vec![("node1.example.com", vec![])]),
                "getaddrinfo ENOTFOUND node1.example.com",
            ),
            (Onward::default(), "node1.example.com"),
        ] {
            config.onward = onward;
            let refused = connect(&config).await.err().unwrap_or_default().message;
            assert!(refused.contains(why), "{refused}");
        }

        // The second server that sends it on is the last one asked.
        let hosts = vec![
            ("node1.example.com", vec![here]),
            ("other.example.com", vec![here]),
        ];
        let twice = fakes::sql_server_sending_on("other.example.com", listener.addr.port()).await?;
        config = SqlConnectionConfig {
            onward: known(hosts),
            ..config_for(twice.addr)
        };
        listener.received.lock().clear();
        assert!(connect(&config).await.is_err());
        assert_eq!(listener.statements().len(), 1);
        assert_eq!(node.statements(), Vec::<String>::new());
        Ok(())
    }

    #[tokio::test]
    async fn requests_and_connections_that_do_not_answer_time_out(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::sql_server(script(vec![("SELECT", Answer::Hang)])).await?;
        let error = run_query(&config_for(server.addr), "SELECT 1", 10)
            .await
            .err();
        assert_eq!(
            error,
            Some(DbError::coded(
                "Timeout: Request failed to complete in 1000ms",
                "ETIMEOUT"
            ))
        );
        let silent = fakes::sql_server(script(vec![("<connect>", Answer::Hang)])).await?;
        assert_eq!(
            connect(&config_for(silent.addr)).await.err(),
            Some(DbError::coded(
                format!(
                    "Failed to connect to 127.0.0.1:{} in 1000ms",
                    silent.addr.port()
                ),
                "ETIMEOUT"
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn connections_that_fail_say_why() -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::sql_server(script(vec![(
            "<connect>",
            Answer::Error(
                "18456".to_string(),
                "Login failed for user 'monitor'.".to_string(),
            ),
        )]))
        .await?;
        assert_eq!(
            connect(&config_for(server.addr))
                .await
                .err()
                .map(|error| error.number),
            Some(Some(18456))
        );
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            listener.local_addr()?
        };
        let port = closed_port.port();
        assert_eq!(
            connect(&config_for(closed_port)).await.err(),
            Some(DbError::coded(
                format!(
                    "Failed to connect to 127.0.0.1:{port} - connect ECONNREFUSED 127.0.0.1:{port}"
                ),
                "ESOCKET"
            ))
        );
        let mut config = config_for(server.addr);
        #[cfg(not(ou_mssql_integrated_auth))]
        {
            config.use_windows_integrated_authentication = true;
            assert_eq!(
                connect(&config).await.err(),
                Some(DbError::new(WINDOWS_AUTHENTICATION_UNAVAILABLE))
            );
            config.use_windows_integrated_authentication = false;
        }
        config.port = Err(-1.0);
        assert!(connect(&config).await.is_err());
        // A step naming no database signs in to the login's default one.
        let plain = fakes::sql_server(script(Vec::new())).await?;
        config = config_for(plain.addr);
        config.database_name = String::new();
        assert!(connect(&config).await.is_ok());
        // The fake offers no encryption: one the step requires fails with tedious's EENCRYPT wording.
        config = config_for(server.addr);
        config.use_ssl = true;
        assert_eq!(
            connect(&config).await.err(),
            Some(DbError::coded(EENCRYPT_SERVER_REFUSED, "EENCRYPT"))
        );
        config.reject_unauthorized_ssl = false;
        assert_eq!(
            connect(&config).await.err(),
            Some(DbError::coded(EENCRYPT_SERVER_REFUSED, "EENCRYPT"))
        );
        assert_eq!(
            mssql_error(tiberius::error::Error::Io {
                kind: std::io::ErrorKind::ConnectionReset,
                message: "reset".to_string()
            }),
            DbError::coded("Connection lost - reset", "ESOCKET")
        );
        assert_eq!(
            mssql_error(tiberius::error::Error::Utf8).message,
            "UTF-8 error"
        );
        Ok(())
    }

    #[tokio::test]
    async fn login_retains_every_sql_server_error_token() -> Result<(), Box<dyn std::error::Error>>
    {
        let server = fakes::sql_server(script(vec![(
            "<connect>",
            Answer::Error(
                "4060,18456".to_string(),
                "Cannot open database 'app' requested by the login.\n\
                 Login failed for user 'monitor'."
                    .to_string(),
            ),
        )]))
        .await?;
        let err = connect(&config_for(server.addr))
            .await
            .err()
            .ok_or("expected login failure")?;
        assert_eq!(err.code.as_deref(), Some("EREQUEST"));
        assert_eq!(err.number, Some(18456));
        assert_eq!(err.message, "Login failed for user 'monitor'.");
        assert_eq!(err.preceding.len(), 1);
        assert_eq!(err.preceding[0].number, Some(4060));
        assert_eq!(
            err.preceding[0].message,
            "Cannot open database 'app' requested by the login."
        );
        Ok(())
    }

    #[tokio::test]
    async fn tls_prelogin_negotiation_and_certificate_validation_match_tedious(
    ) -> Result<(), ou_tls::testing::TestError> {
        // 1. Server requires encryption (REQ or ON), step has use_ssl=false -> EENCRYPT Server requires encryption.
        for enc_byte in [0x01u8, 0x03u8] {
            let server =
                fakes::sql_server_with_prelogin(TdsPreloginConfig::Plain(enc_byte), script(vec![]))
                    .await?;
            let mut cfg = config_for(server.addr);
            cfg.use_ssl = false;
            assert_eq!(
                connect(&cfg).await.err(),
                Some(DbError::coded(EENCRYPT_SERVER_REQUIRED, "EENCRYPT")),
                "enc_byte={enc_byte:#x}"
            );
        }

        // 2. Server refuses encryption (OFF or NOT_SUP), step has use_ssl=true -> EENCRYPT Server did not negotiate.
        for enc_byte in [0x00u8, 0x02u8] {
            let server =
                fakes::sql_server_with_prelogin(TdsPreloginConfig::Plain(enc_byte), script(vec![]))
                    .await?;
            let mut cfg = config_for(server.addr);
            cfg.use_ssl = true;
            assert_eq!(
                connect(&cfg).await.err(),
                Some(DbError::coded(EENCRYPT_SERVER_REFUSED, "EENCRYPT")),
                "enc_byte={enc_byte:#x}"
            );
        }

        // 3. Duplicate and malformed ENCRYPTION option -> exact tedious EENCRYPT wording.
        let dup_srv =
            fakes::sql_server_with_prelogin(TdsPreloginConfig::DuplicateEncryption, script(vec![]))
                .await?;
        assert_eq!(
            connect(&config_for(dup_srv.addr)).await.err(),
            Some(DbError::coded(EENCRYPT_DUPLICATE_OPTION, "EENCRYPT"))
        );

        let mal_srv =
            fakes::sql_server_with_prelogin(TdsPreloginConfig::MalformedEncryption, script(vec![]))
                .await?;
        assert_eq!(
            connect(&config_for(mal_srv.addr)).await.err(),
            Some(DbError::coded(EENCRYPT_MALFORMED_OPTION, "EENCRYPT"))
        );

        // 4. Real TDS-framed TLS handshake with a certificate nobody signed.
        let own = Certificate::self_signed(Wanted::default())?;
        let tls_srv = fakes::sql_server_with_prelogin(
            TdsPreloginConfig::Tls(ECDHE_CBC.server(&own, None)?),
            script(vec![(
                "SELECT 1",
                Answer::Rows(vec![FakeColumn::tds("n", &INT)], vec![vec![int_cell(42)]]),
            )]),
        )
        .await?;

        // 4a. use_ssl=false against TLS-requiring server -> EENCRYPT Server requires encryption.
        let mut cfg_no_ssl = config_for(tls_srv.addr);
        cfg_no_ssl.use_ssl = false;
        assert_eq!(
            connect(&cfg_no_ssl).await.err(),
            Some(DbError::coded(EENCRYPT_SERVER_REQUIRED, "EENCRYPT"))
        );

        // 4b. use_ssl=true, reject_unauthorized_ssl=false -> skips the check and succeeds! The
        // tests of all three engines over TLS are in `tls_tests.rs`.
        let mut cfg_lenient = config_for(tls_srv.addr);
        cfg_lenient.use_ssl = true;
        cfg_lenient.reject_unauthorized_ssl = false;
        let mut session = connect(&cfg_lenient).await.map_err(|e| e.message)?;
        let rows = session.fetch("SELECT 1").await.map_err(|e| e.message)?;
        assert_eq!(rows[0].get("n"), Some(&json!(42)));
        session.close().await;
        Ok(())
    }

    #[test]
    fn a_refused_kerberos_sign_in_says_why_and_for_which_service() {
        let no_ticket = "No Kerberos credentials available (default cache: FILE:/tmp/krb5cc_65532)";
        let said = kerberos_error(
            &format!("{GSSAPI_PREFIX}{no_ticket})"),
            "",
            "sql.corp.example",
            1433,
        );
        assert!(
            said.starts_with(&format!(
                "Windows Integrated Authentication failed on the probe: {no_ticket}. The probe \
                 asked Kerberos for MSSQLSvc/sql.corp.example:1433. "
            )),
            "{said}"
        );
        assert!(said.contains("KRB5_CLIENT_KTNAME"), "{said}");
        // Words without the prefix are kept as they are.
        assert!(
            kerberos_error("The context has expired", "", "sql.corp.example", 1433)
                .contains("on the probe: The context has expired. ")
        );
    }

    #[test]
    fn a_keytab_or_a_ticket_the_probe_may_not_read_is_named() {
        // What is said to a probe that runs as `user`, with the files it may read and those it
        // may not. No other file is there.
        let said = |user: u32, settings: &[(&str, &str)], readable: &[&str], closed: &[&str]| {
            closed_to_the_probe(
                user,
                |name| {
                    let set = settings.iter().find(|(setting, _)| *setting == name)?;
                    Some(set.1.to_string())
                },
                |file| {
                    if readable.contains(&file) {
                        return Ok(());
                    }
                    let is_closed = closed.contains(&file);
                    Err(io::Error::from(if is_closed {
                        io::ErrorKind::PermissionDenied
                    } else {
                        io::ErrorKind::NotFound
                    }))
                },
            )
        };
        let keytab = ("KRB5_CLIENT_KTNAME", "/krb/probe.keytab");
        let ticket = ("KRB5CCNAME", "FILE:/krb/ticket");
        for (setting, what) in [
            (keytab, "keytab /krb/probe.keytab"),
            (ticket, "ticket /krb/ticket"),
        ] {
            assert_eq!(
                said(
                    65532,
                    &[setting],
                    &[],
                    &["/krb/probe.keytab", "/krb/ticket"]
                ),
                format!(
                    " The probe may not read the {what}: it runs as user 65532. Make the file \
                     readable by that user."
                )
            );
        }
        // One it may read, one that is not there and one that is no file: Kerberos's own words
        // say what is wrong.
        assert_eq!(
            said(65532, &[keytab, ticket], &["/krb/probe.keytab"], &[]),
            ""
        );
        assert_eq!(
            said(65532, &[("KRB5CCNAME", "KEYRING:session:probe")], &[], &[]),
            ""
        );

        // Root's ticket in its usual place, which the probe took while it ran as root. A file
        // that a setting names goes before it, and a probe that runs as root takes it.
        let roots = " The probe runs as user 65532 and does not take root's ticket, \
                     /tmp/krb5cc_0. Give it one that this user may read, or a keytab.";
        assert_eq!(said(65532, &[], &[], &[ROOTS_TICKET]), roots);
        assert_eq!(
            said(65532, &[("KRB5CCNAME", "")], &[ROOTS_TICKET], &[]),
            roots
        );
        assert_eq!(
            said(65532, &[ticket], &["/krb/ticket"], &[ROOTS_TICKET]),
            ""
        );
        assert_eq!(said(0, &[], &[ROOTS_TICKET], &[]), "");
        assert_eq!(said(65532, &[], &[], &[]), "");

        let whole = kerberos_error("No Kerberos credentials available", roots, "sql.corp", 1433);
        assert!(
            whole.starts_with(&format!(
                "Windows Integrated Authentication failed on the probe: No Kerberos credentials \
                 available.{roots} The probe asked Kerberos for MSSQLSvc/sql.corp:1433. Check "
            )),
            "{whole}"
        );
    }

    /// A real SQL Server, one that trusts a domain, and the keytab of an account of it:
    /// `Scripts/GHA/test_sql_server_kerberos.sh` starts them and runs this test. Without them it
    /// has nothing to sign in to.
    #[cfg(ou_mssql_integrated_auth)]
    #[tokio::test]
    async fn windows_authentication_signs_in_as_the_probe_s_domain_account(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (Ok(server), Ok(login)) = (
            std::env::var("OU_TEST_KERBEROS_SQL_SERVER"),
            std::env::var("OU_TEST_KERBEROS_LOGIN"),
        ) else {
            return Ok(());
        };
        let (host, port) = server.rsplit_once(':').ok_or("host:port")?;
        let config = |host: &str, use_ssl: bool| {
            SqlConnectionConfig::from_json(
                &json!({
                    "databaseType": "Microsoft SQL Server",
                    "host": host,
                    "port": port.parse::<u16>().ok(),
                    "databaseName": "master",
                    "useWindowsIntegratedAuthentication": true,
                    "useSsl": use_ssl,
                    "rejectUnauthorizedSsl": false,
                    "connectionTimeoutInMs": 30_000,
                }),
                30_000.0,
            )
        };
        let who = "SELECT SUSER_SNAME() AS login, \
                   CAST(CONNECTIONPROPERTY('auth_scheme') AS nvarchar(40)) AS scheme";
        for use_ssl in [true, false] {
            let rows = run_query(&config(host, use_ssl), who, 10)
                .await
                .map_err(|error| error.message)?;
            assert_eq!(rows[0].get("login"), Some(&json!(login)), "SSL: {use_ssl}");
            assert_eq!(rows[0].get("scheme"), Some(&json!("KERBEROS")));
        }
        // The same server by a name no service principal has: the error names the one asked for.
        let refused = run_query(&config("127.0.0.1", true), who, 10)
            .await
            .err()
            .ok_or("signed in without a service principal")?
            .message;
        assert!(
            refused.contains(&format!(
                "Server not found in Kerberos database. The probe asked Kerberos for \
                 MSSQLSvc/127.0.0.1:{port}. "
            )),
            "{refused}"
        );
        Ok(())
    }

    #[test]
    fn mssql_connect_request_and_kerberos_error_helpers_cover_all_branches() {
        let place = "sql.example.com:1433";
        let refused_ssl = mssql_connect_error(
            tiberius::error::Error::Protocol(
                "Server does not allow the requested encryption level".into(),
            ),
            true,
            place,
        );
        assert_eq!(refused_ssl.code.as_deref(), Some("EENCRYPT"));
        assert_eq!(refused_ssl.message, EENCRYPT_SERVER_REFUSED);

        let required_ssl = mssql_connect_error(
            tiberius::error::Error::Protocol(
                "Server does not allow the requested encryption level".into(),
            ),
            false,
            place,
        );
        assert_eq!(required_ssl.code.as_deref(), Some("EENCRYPT"));
        assert_eq!(required_ssl.message, EENCRYPT_SERVER_REQUIRED);

        let other = mssql_connect_error(
            tiberius::error::Error::Protocol("other err".into()),
            true,
            place,
        );
        assert_ne!(other.code.as_deref(), Some("EENCRYPT"));

        let req_wrapped = request_error(
            DbError::coded("top", "EREQUEST"),
            vec![DbError::new("first"), DbError::new("second")],
        );
        assert_eq!(req_wrapped.message, "second");
        assert_eq!(req_wrapped.preceding.len(), 1);

        let req_plain = request_error(DbError::coded("top", "OTHER"), vec![DbError::new("x")]);
        assert_eq!(req_plain.message, "top");

        let krb = kerberos_error("GSSAPI Error: KDC unreachable)", "", "sql.corp", 1433);
        assert!(krb.contains("MSSQLSvc/sql.corp:1433"));
    }

    #[tokio::test]
    async fn prelogin_inspecting_stream_handles_empty_and_partial_early_eof(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Peer closes immediately without sending any bytes.
        let empty_listener = TcpListener::bind("127.0.0.1:0").await?;
        let empty_addr = empty_listener.local_addr()?;
        tokio::spawn(async move {
            if let Ok((stream, _)) = empty_listener.accept().await {
                drop(stream);
            }
        });
        let tcp_empty = TcpStream::connect(empty_addr).await?;
        let mut inspecting_empty =
            PreloginInspectingStream::new(tcp_empty, true, Arc::new(Mutex::new(None)));
        let mut buf = Vec::new();
        inspecting_empty.read_to_end(&mut buf).await?;
        assert!(buf.is_empty());

        // 2. Peer sends 4 bytes (< 8-byte TDS header) and closes early.
        let partial_listener = TcpListener::bind("127.0.0.1:0").await?;
        let partial_addr = partial_listener.local_addr()?;
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = partial_listener.accept().await {
                let _ = stream.write_all(&[0x04, 0x01, 0x00, 0x20]).await;
                let _ = stream.shutdown().await;
            }
        });
        let tcp_partial = TcpStream::connect(partial_addr).await?;
        let mut inspecting_partial =
            PreloginInspectingStream::new(tcp_partial, true, Arc::new(Mutex::new(None)));
        let mut partial_buf = Vec::new();
        inspecting_partial.read_to_end(&mut partial_buf).await?;
        assert_eq!(partial_buf, vec![0x04, 0x01, 0x00, 0x20]);
        Ok(())
    }
}

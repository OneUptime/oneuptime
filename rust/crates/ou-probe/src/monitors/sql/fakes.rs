//! Local fake PostgreSQL, MySQL and SQL Server servers for the SQL Query and Database
//! monitors' tests: each speaks just enough of its wire protocol for the probe's driver to
//! connect and run statements, answering every statement as a test's script says.

use async_trait::async_trait;
use ou_http_kit::Hosts;
use ou_tls::testing::{accept, SslContext};
use parking_lot::Mutex;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::task::JoinHandle;

/// What a fake answers a statement with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Answer {
    /// A result set: its columns, then its rows of cells in the engine's wire format
    /// (`None` is SQL NULL).
    Rows(Vec<FakeColumn>, Vec<Vec<Option<Vec<u8>>>>),
    /// The statement ran and returned nothing.
    Done,
    /// A result set of this one column that the engine's driver cannot read.
    Unreadable(FakeColumn),
    /// An error with the engine's code (SQLSTATE, or the error number) and message.
    Error(String, String),
    /// No answer at all: the client has to give up.
    Hang,
}

/// A result set's column: its name and the engine's type for it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FakeColumn {
    pub(crate) name: String,
    /// PostgreSQL's type OID, MySQL's column type byte, or SQL Server's TYPE_INFO bytes.
    pub(crate) wire_type: Vec<u8>,
}

impl FakeColumn {
    /// A PostgreSQL column of type `oid`.
    pub(crate) fn pg(name: &str, oid: u32) -> Self {
        Self {
            name: name.to_string(),
            wire_type: oid.to_be_bytes().to_vec(),
        }
    }

    /// A MySQL column: its type byte, flags and character set.
    pub(crate) fn mysql(name: &str, column_type: u8, flags: u16, charset: u16) -> Self {
        let mut wire_type = vec![column_type];
        wire_type.extend_from_slice(&flags.to_le_bytes());
        wire_type.extend_from_slice(&charset.to_le_bytes());
        Self {
            name: name.to_string(),
            wire_type,
        }
    }

    /// A SQL Server column with TYPE_INFO `type_info`.
    pub(crate) fn tds(name: &str, type_info: &[u8]) -> Self {
        Self {
            name: name.to_string(),
            wire_type: type_info.to_vec(),
        }
    }
}

/// Answers statements: given the statement's text (or `"<connect>"` for the login), what to
/// reply.
pub(crate) type Script = Arc<dyn Fn(&str) -> Answer + Send + Sync>;

/// A running fake: where it listens, what it was sent, and its accepting task.
pub(crate) struct FakeServer {
    pub(crate) addr: SocketAddr,
    /// The statements received, in order, with `"<connect> …"` entries for logins.
    pub(crate) received: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl FakeServer {
    /// The statements received so far.
    pub(crate) fn statements(&self) -> Vec<String> {
        self.received.lock().clone()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// How the fake SQL Server answers TDS PRELOGIN encryption negotiation.
#[derive(Clone)]
pub(crate) enum TdsPreloginConfig {
    /// Advertise a single PRELOGIN `ENCRYPTION` byte (`0x00`=Off, `0x01`=On, `0x02`=NotSupported, `0x03`=Required) with no TLS handshake.
    Plain(u8),
    /// Advertise two `ENCRYPTION` options in the PRELOGIN response.
    DuplicateEncryption,
    /// Advertise an `ENCRYPTION` option with zero length / out-of-bounds offset.
    MalformedEncryption,
    /// Advertise `ENCRYPTION=ON (0x01)` and perform a real TDS-framed TLS handshake, of TLS 1.2 as
    /// SQL Server's: the tickets of TLS 1.3 come after the client has left the framing.
    Tls(SslContext),
}

/// The wire protocols the fakes speak.
#[derive(Clone)]
enum Protocol {
    Postgres,
    MySql,
    Tds(TdsPreloginConfig),
    /// SQL Server's, by one that sends its clients on to this host and port.
    TdsSendingOn(String, u16),
}

/// Starts a fake PostgreSQL server answering with `script`.
pub(crate) async fn postgres(script: Script) -> std::io::Result<FakeServer> {
    start(Protocol::Postgres, script).await
}

/// Starts a fake MySQL server answering with `script`.
pub(crate) async fn mysql(script: Script) -> std::io::Result<FakeServer> {
    start(Protocol::MySql, script).await
}

/// Starts a fake SQL Server answering with `script` (no encryption advertised).
pub(crate) async fn sql_server(script: Script) -> std::io::Result<FakeServer> {
    sql_server_with_prelogin(TdsPreloginConfig::Plain(0x02), script).await
}

/// Starts a fake SQL Server that sends whoever signs in on to `port` at `host`.
pub(crate) async fn sql_server_sending_on(host: &str, port: u16) -> std::io::Result<FakeServer> {
    let sending_on = Protocol::TdsSendingOn(host.to_string(), port);
    start(sending_on, script(Vec::new())).await
}

/// The hosts of a test, and where each is. No other may be connected to.
pub(crate) struct KnownHosts(pub(crate) Vec<(&'static str, Vec<IpAddr>)>);

#[async_trait]
impl Hosts for KnownHosts {
    async fn addresses(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
        let known = self.0.iter().find(|(name, _)| *name == host);
        known
            .map(|(_, addresses)| addresses.clone())
            .ok_or_else(|| format!("{host} may not be connected to"))
    }
}

/// Starts the Browser of a server with one named `instance`, at an address of its own that ends
/// with `last`: it says that the instance answers at `port`.
pub(crate) async fn sql_server_browser(
    last: u8,
    instance: &str,
    port: u16,
) -> std::io::Result<IpAddr> {
    // No two tests that run at once share an address, as there is one port for a Browser.
    let process = std::process::id();
    let address = IpAddr::from([127, (process >> 8) as u8 | 1, process as u8, last]);
    let browser = UdpSocket::bind((address, 1434)).await?;
    let instances = format!(
        "ServerName;SQL01;InstanceName;{instance};IsClustered;No;Version;16.0.1000.6;tcp;{port};;"
    );
    let mut answer = vec![5];
    answer.extend((instances.len() as u16).to_le_bytes());
    answer.extend(instances.into_bytes());
    tokio::spawn(async move {
        let mut asked = [0; 16];
        while let Ok((_, from)) = browser.recv_from(&mut asked).await {
            let _ = browser.send_to(&answer, from).await;
        }
    });
    Ok(address)
}

/// Starts a fake SQL Server with custom PRELOGIN encryption / TLS behavior.
pub(crate) async fn sql_server_with_prelogin(
    prelogin: TdsPreloginConfig,
    script: Script,
) -> std::io::Result<FakeServer> {
    start(Protocol::Tds(prelogin), script).await
}

async fn start(protocol: Protocol, script: Script) -> std::io::Result<FakeServer> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let received = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&received);
    // Each conversation ends when the client goes away; nothing to report.
    let task = tokio::spawn(async move {
        loop {
            let accepted = listener.accept().await;
            let (script, log, protocol) = (Arc::clone(&script), Arc::clone(&log), protocol.clone());
            tokio::spawn(async move {
                let (socket, _) = accepted?;
                match protocol {
                    Protocol::Postgres => serve_postgres(socket, script, log).await,
                    Protocol::MySql => serve_mysql(socket, script, log).await,
                    Protocol::Tds(prelogin) => serve_tds(socket, prelogin, script, log).await,
                    Protocol::TdsSendingOn(host, port) => {
                        serve_tds_sending_on(socket, &host, port, log).await
                    }
                }
            });
        }
    });
    Ok(FakeServer {
        addr,
        received,
        task,
    })
}

/// A script answering `"<connect>"` and every statement with [`Answer::Done`] except those
/// `rules` match first (by a part of their text).
pub(crate) fn script(rules: Vec<(&'static str, Answer)>) -> Script {
    Arc::new(move |statement: &str| {
        rules
            .iter()
            .find(|(part, _)| statement.contains(part))
            .map_or(Answer::Done, |(_, answer)| answer.clone())
    })
}

/// Keeps the connection open without a word until the client leaves.
async fn hang<S: AsyncRead + Unpin>(socket: &mut S) -> std::io::Result<()> {
    let mut sink = [0u8; 1024];
    while socket.read(&mut sink).await? > 0 {}
    Ok(())
}

// --- PostgreSQL ---------------------------------------------------------------------------

fn pg_message(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&(body.len() as i32 + 4).to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn pg_error(code: &str, message: &str) -> Vec<u8> {
    let mut body = Vec::new();
    for (field, value) in [
        (b'S', "ERROR"),
        (b'V', "ERROR"),
        (b'C', code),
        (b'M', message),
    ] {
        body.push(field);
        body.extend_from_slice(value.as_bytes());
        body.push(0);
    }
    body.push(0);
    pg_message(b'E', &body)
}

fn pg_row_description(columns: &[FakeColumn], format: i16) -> Vec<u8> {
    let mut body = (columns.len() as i16).to_be_bytes().to_vec();
    for column in columns {
        body.extend_from_slice(column.name.as_bytes());
        body.push(0);
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0i16.to_be_bytes());
        body.extend_from_slice(&column.wire_type);
        body.extend_from_slice(&(-1i16).to_be_bytes());
        body.extend_from_slice(&(-1i32).to_be_bytes());
        body.extend_from_slice(&format.to_be_bytes());
    }
    pg_message(b'T', &body)
}

fn pg_rows(rows: &[Vec<Option<Vec<u8>>>]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in rows {
        let mut body = (row.len() as i16).to_be_bytes().to_vec();
        for cell in row {
            match cell {
                Some(bytes) => {
                    body.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                    body.extend_from_slice(bytes);
                }
                None => body.extend_from_slice(&(-1i32).to_be_bytes()),
            }
        }
        out.extend(pg_message(b'D', &body));
    }
    out.extend(pg_message(
        b'C',
        format!("SELECT {}\0", rows.len()).as_bytes(),
    ));
    out
}

const PG_READY: &[u8] = b"Z\0\0\0\x05I";

/// The transaction of a connection. After a statement that failed, PostgreSQL refuses all others
/// until the rollback.
#[derive(Default)]
struct PgTransaction {
    is_open: bool,
    has_failed: bool,
}

impl PgTransaction {
    /// What the server answers `statement` with, of which `script` gives the rest.
    fn answer(&mut self, statement: &str, script: &Script) -> Answer {
        let is_rollback = statement == "ROLLBACK";
        if self.has_failed && !is_rollback {
            return Answer::Error(
                "25P02".to_string(),
                "current transaction is aborted, commands ignored until end of transaction block"
                    .to_string(),
            );
        }
        let answer = script(statement);
        let has_failed = matches!(answer, Answer::Error(..));
        if is_rollback {
            *self = Self::default();
        } else if statement.starts_with("BEGIN") || statement.starts_with("START TRANSACTION") {
            self.is_open = !has_failed;
        } else {
            self.has_failed = self.is_open && has_failed;
        }
        answer
    }
}

async fn serve_postgres(
    mut socket: TcpStream,
    script: Script,
    log: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let mut length = socket.read_u32().await? as usize;
    // An SSLRequest (no startup message is that short): refused, as by a server without
    // TLS, or answered with nonsense when the script fails `"<ssl>"`.
    if length == 8 {
        socket.read_u32().await?;
        log.lock().push("<ssl>".to_string());
        let refusal = match script("<ssl>") {
            Answer::Error(..) => b"X",
            _ => b"N",
        };
        socket.write_all(refusal).await?;
        length = socket.read_u32().await? as usize;
    }
    let mut startup = vec![0u8; length.saturating_sub(4)];
    socket.read_exact(&mut startup).await?;
    // The startup parameters, as `key=value` pairs after the protocol version.
    let parameters = startup
        .get(4..)
        .unwrap_or_default()
        .split(|b| *b == 0)
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect::<Vec<_>>()
        .chunks(2)
        .filter(|pair| pair.len() == 2 && !pair[0].is_empty())
        .map(|pair| format!("{}={}", pair[0], pair[1]))
        .collect::<Vec<_>>()
        .join(" ");
    log.lock().push(format!("<connect> {parameters}"));
    match script("<connect>") {
        Answer::Error(code, message) => {
            socket.write_all(&pg_error(&code, &message)).await?;
            return Ok(());
        }
        Answer::Hang => return hang(&mut socket).await,
        // A message no startup is answered with.
        Answer::Rows(..) | Answer::Unreadable(_) => {
            return socket.write_all(&pg_message(b'C', b"OK\0")).await;
        }
        Answer::Done => {}
    }
    let mut hello = pg_message(b'R', &0i32.to_be_bytes());
    hello.extend(pg_message(b'K', &[0, 0, 0, 7, 0, 0, 0, 9]));
    hello.extend_from_slice(PG_READY);
    socket.write_all(&hello).await?;
    // The answer to the statement parsed last, and whether the rest of the extended-query
    // exchange is skipped (after an error, up to Sync) or never answered.
    let mut current = Answer::Done;
    let mut failed = false;
    let mut transaction = PgTransaction::default();
    loop {
        let tag = socket.read_u8().await?;
        let length = socket.read_u32().await? as usize;
        let mut body = vec![0u8; length.saturating_sub(4)];
        socket.read_exact(&mut body).await?;
        let text_at = |at: usize| {
            let rest = body.get(at..).unwrap_or_default();
            let end = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
            String::from_utf8_lossy(&rest[..end]).into_owned()
        };
        let reply = match tag {
            b'X' => return Ok(()),
            b'Q' => {
                let statement = text_at(0);
                log.lock().push(statement.clone());
                // Rows are read through the extended protocol only.
                let mut reply = match transaction.answer(&statement, &script) {
                    Answer::Rows(..) | Answer::Unreadable(_) | Answer::Done => {
                        pg_message(b'C', b"OK\0")
                    }
                    Answer::Error(code, message) => pg_error(&code, &message),
                    Answer::Hang => return hang(&mut socket).await,
                };
                reply.extend_from_slice(PG_READY);
                reply
            }
            b'P' => {
                let name_end = body.iter().position(|b| *b == 0).unwrap_or(0);
                let statement = text_at(name_end + 1);
                log.lock().push(statement.clone());
                current = transaction.answer(&statement, &script);
                match &current {
                    Answer::Error(code, message) => {
                        failed = true;
                        pg_error(code, message)
                    }
                    Answer::Hang => return hang(&mut socket).await,
                    _ => pg_message(b'1', &[]),
                }
            }
            b'D' if !failed => {
                let mut reply = pg_message(b't', &0i16.to_be_bytes());
                match &current {
                    Answer::Rows(columns, _) => reply.extend(pg_row_description(columns, 0)),
                    Answer::Unreadable(column) => {
                        reply.extend(pg_row_description(std::slice::from_ref(column), 0));
                    }
                    _ => reply.extend(pg_message(b'n', &[])),
                }
                reply
            }
            b'B' if !failed => pg_message(b'2', &[]),
            b'E' if !failed => match &current {
                Answer::Rows(_, rows) => pg_rows(rows),
                Answer::Unreadable(_) => pg_message(b'D', &[0, 1, 0, 0, 0, 64, b'4', b'2']),
                _ => pg_message(b'C', b"OK\0"),
            },
            b'C' if !failed => pg_message(b'3', &[]),
            b'S' => {
                failed = false;
                PG_READY.to_vec()
            }
            _ => Vec::new(),
        };
        socket.write_all(&reply).await?;
    }
}

// --- MySQL --------------------------------------------------------------------------------

/// Writes MySQL packets, numbering them from `sequence`.
async fn mysql_write(
    socket: &mut TcpStream,
    mut sequence: u8,
    packets: &[Vec<u8>],
) -> std::io::Result<()> {
    let mut out = Vec::new();
    for payload in packets {
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes()[..3]);
        out.push(sequence);
        out.extend_from_slice(payload);
        sequence = sequence.wrapping_add(1);
    }
    socket.write_all(&out).await
}

async fn mysql_read(socket: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut header = [0u8; 4];
    socket.read_exact(&mut header).await?;
    let length = u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize;
    let mut payload = vec![0u8; length];
    socket.read_exact(&mut payload).await?;
    Ok(payload)
}

/// A length-encoded string; the fakes' strings are all shorter than 251 bytes.
fn lenenc(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![bytes.len() as u8];
    out.extend_from_slice(bytes);
    out
}

const MYSQL_OK: &[u8] = &[0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00];
const MYSQL_EOF: &[u8] = &[0xfe, 0x00, 0x00, 0x02, 0x00];

fn mysql_error(code: &str, message: &str) -> Vec<u8> {
    let mut out = vec![0xff];
    out.extend_from_slice(&code.parse::<u16>().unwrap_or(1105).to_le_bytes());
    out.extend_from_slice(b"#HY000");
    out.extend_from_slice(message.as_bytes());
    out
}

fn mysql_col_def(column: &FakeColumn) -> Vec<u8> {
    let mut definition = Vec::new();
    for part in ["def", "", "", ""] {
        definition.extend(lenenc(part.as_bytes()));
    }
    definition.extend(lenenc(column.name.as_bytes()));
    definition.extend(lenenc(column.name.as_bytes()));
    definition.push(0x0c);
    // Character set, column length, type, flags, decimals, filler.
    definition.extend_from_slice(column.wire_type.get(3..5).unwrap_or(&[0x21, 0]));
    definition.extend_from_slice(&255u32.to_le_bytes());
    definition.push(column.wire_type.first().copied().unwrap_or(0xfd));
    definition.extend_from_slice(column.wire_type.get(1..3).unwrap_or(&[0, 0]));
    definition.extend_from_slice(&[0, 0, 0]);
    definition
}

fn mysql_unreadable(column: &FakeColumn) -> Vec<Vec<u8>> {
    let mut definition = mysql_col_def(column);
    definition.truncate(definition.len() - 12);
    vec![vec![1], definition]
}

fn mysql_result_set(columns: &[FakeColumn], rows: &[Vec<Option<Vec<u8>>>]) -> Vec<Vec<u8>> {
    let mut packets = vec![vec![columns.len() as u8]];
    for column in columns {
        packets.push(mysql_col_def(column));
    }
    packets.push(MYSQL_EOF.to_vec());
    for row in rows {
        let mut packet = Vec::new();
        for cell in row {
            match cell {
                Some(bytes) => packet.extend(lenenc(bytes)),
                None => packet.push(0xfb),
            }
        }
        packets.push(packet);
    }
    packets.push(MYSQL_EOF.to_vec());
    packets
}

fn mysql_binary_result_set(columns: &[FakeColumn], rows: &[Vec<Option<Vec<u8>>>]) -> Vec<Vec<u8>> {
    let mut packets = vec![vec![columns.len() as u8]];
    for column in columns {
        packets.push(mysql_col_def(column));
    }
    packets.push(MYSQL_EOF.to_vec());
    let null_bytes = (columns.len() + 9) / 8;
    for row in rows {
        let mut packet = vec![0x00];
        let mut bitmap = vec![0u8; null_bytes];
        for (idx, cell) in row.iter().enumerate() {
            if cell.is_none() {
                let bit = idx + 2;
                bitmap[bit / 8] |= 1u8 << (bit % 8);
            }
        }
        packet.extend_from_slice(&bitmap);
        for (idx, cell) in row.iter().enumerate() {
            let Some(bytes) = cell else {
                continue;
            };
            let col_type = columns
                .get(idx)
                .and_then(|c| c.wire_type.first().copied())
                .unwrap_or(0xfd);
            if col_type == 0x08 {
                let n = std::str::from_utf8(bytes)
                    .ok()
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                packet.extend_from_slice(&n.to_le_bytes());
            } else {
                packet.extend(lenenc(bytes));
            }
        }
        packets.push(packet);
    }
    packets.push(MYSQL_EOF.to_vec());
    packets
}

async fn serve_mysql(
    mut socket: TcpStream,
    script: Script,
    log: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let mut handshake = vec![0x0a];
    handshake.extend_from_slice(b"8.0.36-fake\0");
    handshake.extend_from_slice(&7u32.to_le_bytes());
    handshake.extend_from_slice(b"abcdefgh\0");
    // Capabilities (no TLS, classic EOF packets), utf8mb4, autocommit.
    handshake.extend_from_slice(&0xf7ffu16.to_le_bytes());
    handshake.push(0xff);
    handshake.extend_from_slice(&0x0002u16.to_le_bytes());
    handshake.extend_from_slice(&0x002au16.to_le_bytes());
    handshake.push(21);
    handshake.extend_from_slice(&[0; 10]);
    handshake.extend_from_slice(b"ijklmnopqrst\0");
    handshake.extend_from_slice(b"mysql_native_password\0");
    mysql_write(&mut socket, 0, &[handshake]).await?;
    let response = mysql_read(&mut socket).await?;
    // The username follows the 32 fixed bytes of the handshake response.
    let user = response
        .get(32..)
        .and_then(|rest| rest.split(|b| *b == 0).next())
        .map(|user| String::from_utf8_lossy(user).into_owned())
        .unwrap_or_default();
    log.lock().push(format!("<connect> user={user}"));
    match script("<connect>") {
        Answer::Error(code, message) => {
            return mysql_write(&mut socket, 2, &[mysql_error(&code, &message)]).await;
        }
        Answer::Hang => return hang(&mut socket).await,
        // A packet no login is answered with.
        Answer::Rows(..) | Answer::Unreadable(_) => {
            return mysql_write(&mut socket, 2, &[vec![0x99]]).await;
        }
        Answer::Done => {}
    }
    mysql_write(&mut socket, 2, &[MYSQL_OK.to_vec()]).await?;
    let mut prepared: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let mut next_stmt_id = 1u32;
    loop {
        let command = mysql_read(&mut socket).await?;
        match command.first() {
            Some(0x03) => {
                let statement = String::from_utf8_lossy(&command[1..]).into_owned();
                log.lock().push(statement.clone());
                let packets = match script(&statement) {
                    Answer::Rows(columns, rows) => mysql_result_set(&columns, &rows),
                    Answer::Unreadable(column) => mysql_unreadable(&column),
                    Answer::Done => vec![MYSQL_OK.to_vec()],
                    Answer::Error(code, message) => vec![mysql_error(&code, &message)],
                    Answer::Hang => return hang(&mut socket).await,
                };
                mysql_write(&mut socket, 1, &packets).await?;
            }
            Some(0x16) => {
                // COM_STMT_PREPARE: the columns of the statement's answer, or its error.
                let statement = String::from_utf8_lossy(&command[1..]).into_owned();
                log.lock().push(format!("<prepare> {statement}"));
                let columns = match script(&statement) {
                    Answer::Rows(columns, _) => columns,
                    Answer::Error(code, message) => {
                        let error = mysql_error(&code, &message);
                        mysql_write(&mut socket, 1, &[error]).await?;
                        continue;
                    }
                    Answer::Done | Answer::Unreadable(_) | Answer::Hang => Vec::new(),
                };
                let stmt_id = next_stmt_id;
                next_stmt_id += 1;
                let num_params = statement.bytes().filter(|&b| b == b'?').count() as u16;
                prepared.insert(stmt_id, statement);
                let mut ok = vec![0x00];
                ok.extend_from_slice(&stmt_id.to_le_bytes());
                ok.extend_from_slice(&(columns.len() as u16).to_le_bytes());
                ok.extend_from_slice(&num_params.to_le_bytes());
                ok.push(0x00);
                ok.extend_from_slice(&0u16.to_le_bytes());
                let mut packets = vec![ok];
                if num_params > 0 {
                    let param_col = FakeColumn::mysql("?", 0xfd, 0, 0x21);
                    for _ in 0..num_params {
                        packets.push(mysql_col_def(&param_col));
                    }
                    packets.push(MYSQL_EOF.to_vec());
                }
                if !columns.is_empty() {
                    packets.extend(columns.iter().map(mysql_col_def));
                    packets.push(MYSQL_EOF.to_vec());
                }
                mysql_write(&mut socket, 1, &packets).await?;
            }
            Some(0x17) => {
                // COM_STMT_EXECUTE
                let stmt_id = command
                    .get(1..5)
                    .and_then(|b| b.try_into().ok())
                    .map(u32::from_le_bytes)
                    .unwrap_or(0);
                let statement = prepared.get(&stmt_id).cloned().unwrap_or_default();
                log.lock().push(statement.clone());
                let packets = match script(&statement) {
                    Answer::Rows(columns, rows) => mysql_binary_result_set(&columns, &rows),
                    Answer::Unreadable(column) => mysql_unreadable(&column),
                    Answer::Done => vec![MYSQL_OK.to_vec()],
                    Answer::Error(code, message) => vec![mysql_error(&code, &message)],
                    Answer::Hang => return hang(&mut socket).await,
                };
                mysql_write(&mut socket, 1, &packets).await?;
            }
            Some(0x19) => {
                // COM_STMT_CLOSE (no response)
                if let Some(stmt_id) = command
                    .get(1..5)
                    .and_then(|b| b.try_into().ok())
                    .map(u32::from_le_bytes)
                {
                    prepared.remove(&stmt_id);
                }
            }
            // COM_QUIT, or anything else.
            _ => return Ok(()),
        }
    }
}

// --- SQL Server (TDS) ---------------------------------------------------------------------

/// Reads a TDS message (concatenating multi-packet messages if needed).
async fn tds_read<S: AsyncRead + Unpin>(socket: &mut S) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut header = [0u8; 8];
        socket.read_exact(&mut header).await?;
        let status = header[1];
        let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
        let mut payload = vec![0u8; length.saturating_sub(8)];
        socket.read_exact(&mut payload).await?;
        out.extend_from_slice(&payload);
        if (status & 0x01) != 0 {
            return Ok(out);
        }
    }
}

async fn tds_write<S: AsyncWrite + Unpin>(socket: &mut S, payload: &[u8]) -> std::io::Result<()> {
    let mut packet = vec![0x04, 0x01];
    packet.extend_from_slice(&((payload.len() + 8) as u16).to_be_bytes());
    packet.extend_from_slice(&[0, 0, 1, 0]);
    packet.extend_from_slice(payload);
    socket.write_all(&packet).await?;
    socket.flush().await
}

/// The type of the TDS packets a TLS handshake is sent in. No TLS record starts with it.
const PRELOGIN_PACKET: u8 = 0x12;

/// Server-side TDS PRELOGIN TLS wrapper: unwraps/wraps TLS handshake records inside TDS `0x12`
/// packets during the handshake, then passes raw TLS stream bytes straight through.
struct ServerTlsPreloginStream {
    inner: TcpStream,
    handshake: bool,
    read_hdr: [u8; 8],
    read_hdr_pos: usize,
    read_rem: usize,
    write_buf: Vec<u8>,
    write_pos: usize,
}

impl ServerTlsPreloginStream {
    fn new(inner: TcpStream) -> Self {
        Self {
            inner,
            handshake: true,
            read_hdr: [0u8; 8],
            read_hdr_pos: 0,
            read_rem: 0,
            write_buf: Vec::new(),
            write_pos: 0,
        }
    }

    fn handshake_complete(&mut self) {
        self.handshake = false;
    }
}

impl AsyncRead for ServerTlsPreloginStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.handshake {
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        }
        while this.read_rem == 0 {
            let pos = this.read_hdr_pos;
            let mut hdr_buf = ReadBuf::new(&mut this.read_hdr[pos..]);
            match Pin::new(&mut this.inner).poll_read(cx, &mut hdr_buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {
                    let n = hdr_buf.filled().len();
                    if n == 0 {
                        return Poll::Ready(Ok(()));
                    }
                    this.read_hdr_pos += n;
                    // The client can send its login right behind the last handshake packet,
                    // before the handshake is over here: that is TLS, no packet.
                    if this.read_hdr[0] != PRELOGIN_PACKET {
                        this.handshake = false;
                        buf.put_slice(&this.read_hdr[..this.read_hdr_pos]);
                        this.read_hdr_pos = 0;
                        return Poll::Ready(Ok(()));
                    }
                    if this.read_hdr_pos == 8 {
                        let total =
                            usize::from(u16::from_be_bytes([this.read_hdr[2], this.read_hdr[3]]));
                        this.read_rem = total.saturating_sub(8);
                        this.read_hdr_pos = 0;
                    }
                }
            }
        }
        let max_len = buf.remaining().min(this.read_rem);
        let mut sub = buf.take(max_len);
        match Pin::new(&mut this.inner).poll_read(cx, &mut sub) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {
                let n = sub.filled().len();
                this.read_rem = this.read_rem.saturating_sub(n);
                buf.advance(n);
                Poll::Ready(Ok(()))
            }
        }
    }
}

impl AsyncWrite for ServerTlsPreloginStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if !this.handshake {
            return Pin::new(&mut this.inner).poll_write(cx, data);
        }
        if this.write_buf.is_empty() {
            let chunk = data.len().min(4088);
            let mut pkt = Vec::with_capacity(8 + chunk);
            pkt.extend_from_slice(&[PRELOGIN_PACKET, 0x01]);
            pkt.extend_from_slice(&((chunk + 8) as u16).to_be_bytes());
            pkt.extend_from_slice(&[0, 0, 0, 0]);
            pkt.extend_from_slice(&data[..chunk]);
            this.write_buf = pkt;
            this.write_pos = 0;
        }
        while this.write_pos < this.write_buf.len() {
            let pos = this.write_pos;
            match Pin::new(&mut this.inner).poll_write(cx, &this.write_buf[pos..]) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "write zero during TDS TLS handshake",
                    )));
                }
                Poll::Ready(Ok(n)) => {
                    this.write_pos += n;
                }
            }
        }
        let payload_written = this.write_buf.len().saturating_sub(8);
        this.write_buf.clear();
        this.write_pos = 0;
        Poll::Ready(Ok(payload_written))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn utf16_text(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Whom a LOGIN7 names and where to, with the token of one that signs in with a token. Its head
/// holds the place and the length of each text.
fn tds_login(login: &[u8]) -> String {
    let number = |at: usize| {
        let bytes = login.get(at..at + 2).unwrap_or(&[0, 0]);
        usize::from(u16::from_le_bytes([bytes[0], bytes[1]]))
    };
    let text = |at: usize, bytes: usize| utf16_text(login.get(at..at + bytes).unwrap_or_default());
    let named = |at: usize| text(number(at), 2 * number(at + 2));
    let said = format!(
        "user={} application={} server={} database={}",
        named(40),
        named(48),
        named(52),
        named(68)
    );
    if number(58) == 0 {
        return said;
    }
    // The one extension of a login: its kind, its length, its options, the token's length, the
    // token.
    let extension = number(number(56));
    format!(
        "{said} token={}",
        text(extension + 10, number(extension + 6))
    )
}

fn b_varchar(text: &str) -> Vec<u8> {
    let mut out = vec![text.encode_utf16().count() as u8];
    out.extend(utf16(text));
    out
}

/// A DONE token: `status` (0x10 counts rows, 0x02 is an error) and the row count.
fn tds_done(status: u16, rows: u64) -> Vec<u8> {
    let mut out = vec![0xfd];
    out.extend_from_slice(&status.to_le_bytes());
    out.extend_from_slice(&0xc1u16.to_le_bytes());
    out.extend_from_slice(&rows.to_le_bytes());
    out
}

/// ERROR tokens, then a DONE saying so: one for each of the comma-separated `numbers` and
/// the line of `messages` it pairs with, as SQL Server sends several for one statement.
fn tds_error(numbers: &str, messages: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (number, message) in numbers.split(',').zip(messages.split('\n')) {
        let mut body = number
            .parse::<u32>()
            .unwrap_or(50_000)
            .to_le_bytes()
            .to_vec();
        body.extend_from_slice(&[1, 16]);
        body.extend_from_slice(&(message.encode_utf16().count() as u16).to_le_bytes());
        body.extend(utf16(message));
        body.extend(b_varchar("fake"));
        body.extend(b_varchar(""));
        body.extend_from_slice(&1u32.to_le_bytes());
        out.push(0xaa);
        out.extend_from_slice(&(body.len() as u16).to_le_bytes());
        out.extend(body);
    }
    out.extend(tds_done(0x02, 0));
    out
}

fn tds_result_set(columns: &[FakeColumn], rows: &[Vec<Option<Vec<u8>>>]) -> Vec<u8> {
    let mut out = vec![0x81];
    out.extend_from_slice(&(columns.len() as u16).to_le_bytes());
    for column in columns {
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0x0001u16.to_le_bytes());
        out.extend_from_slice(&column.wire_type);
        out.extend(b_varchar(&column.name));
    }
    for row in rows {
        out.push(0xd1);
        for cell in row.iter().flatten() {
            out.extend_from_slice(cell);
        }
    }
    out.extend(tds_done(0x10, rows.len() as u64));
    out
}

async fn serve_tds(
    mut socket: TcpStream,
    prelogin_cfg: TdsPreloginConfig,
    script: Script,
    log: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    tds_read(&mut socket).await?;
    match prelogin_cfg {
        TdsPreloginConfig::Plain(enc_byte) => {
            let prelogin = build_prelogin_response(enc_byte);
            tds_write(&mut socket, &prelogin).await?;
            serve_tds_session(socket, script, log).await
        }
        TdsPreloginConfig::DuplicateEncryption => {
            let mut prelogin = Vec::new();
            for (token, offset, length) in [(0u8, 21u16, 6u16), (1, 27, 1), (1, 28, 1), (2, 29, 1)]
            {
                prelogin.push(token);
                prelogin.extend_from_slice(&offset.to_be_bytes());
                prelogin.extend_from_slice(&length.to_be_bytes());
            }
            prelogin.push(0xff);
            prelogin.extend_from_slice(&[15, 0, 0x07, 0xd0, 0, 0, 0x01, 0x01, 0x00]);
            tds_write(&mut socket, &prelogin).await?;
            hang(&mut socket).await
        }
        TdsPreloginConfig::MalformedEncryption => {
            let mut prelogin = Vec::new();
            for (token, offset, length) in [(0u8, 16u16, 6u16), (1, 22, 0), (2, 22, 1)] {
                prelogin.push(token);
                prelogin.extend_from_slice(&offset.to_be_bytes());
                prelogin.extend_from_slice(&length.to_be_bytes());
            }
            prelogin.push(0xff);
            prelogin.extend_from_slice(&[15, 0, 0x07, 0xd0, 0, 0, 0x00]);
            tds_write(&mut socket, &prelogin).await?;
            hang(&mut socket).await
        }
        TdsPreloginConfig::Tls(context) => {
            // Advertise ENCRYPTION=ON (0x01), perform TDS-wrapped TLS handshake, then serve TDS over TLS.
            let prelogin = build_prelogin_response(0x01);
            tds_write(&mut socket, &prelogin).await?;
            let wrapped = ServerTlsPreloginStream::new(socket);
            let mut tls_stream = accept(&context, wrapped).await.map_err(io::Error::other)?;
            tls_stream.get_mut().handshake_complete();
            serve_tds_session(tls_stream, script, log).await
        }
    }
}

/// Takes a login, and answers it with where else to sign in.
async fn serve_tds_sending_on(
    mut socket: TcpStream,
    host: &str,
    port: u16,
    log: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    tds_read(&mut socket).await?;
    tds_write(&mut socket, &build_prelogin_response(0x02)).await?;
    let login = tds_read(&mut socket).await?;
    log.lock().push(format!("<connect> {}", tds_login(&login)));
    // Over TCP, the port, and the host with its length before it.
    let mut onward = vec![0];
    onward.extend(port.to_le_bytes());
    onward.extend((host.encode_utf16().count() as u16).to_le_bytes());
    onward.extend(utf16(host));
    let mut change = vec![20];
    change.extend((onward.len() as u16).to_le_bytes());
    change.extend(onward);
    change.extend([0, 0]);
    let mut answer = vec![0xe3];
    answer.extend((change.len() as u16).to_le_bytes());
    answer.extend(change);
    answer.extend(tds_done(0, 0));
    tds_write(&mut socket, &answer).await?;
    hang(&mut socket).await
}

fn build_prelogin_response(enc_byte: u8) -> Vec<u8> {
    let mut prelogin = Vec::new();
    for (token, offset, length) in [(0u8, 16u16, 6u16), (1, 22, 1), (2, 23, 1)] {
        prelogin.push(token);
        prelogin.extend_from_slice(&offset.to_be_bytes());
        prelogin.extend_from_slice(&length.to_be_bytes());
    }
    prelogin.push(0xff);
    prelogin.extend_from_slice(&[15, 0, 0x07, 0xd0, 0, 0, enc_byte, 0x00]);
    prelogin
}

async fn serve_tds_session<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: S,
    script: Script,
    log: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let login = tds_read(&mut socket).await?;
    log.lock().push(format!("<connect> {}", tds_login(&login)));
    match script("<connect>") {
        Answer::Error(number, message) => {
            return tds_write(&mut socket, &tds_error(&number, &message)).await;
        }
        Answer::Hang => return hang(&mut socket).await,
        Answer::Done | Answer::Rows(..) | Answer::Unreadable(_) => {}
    }
    let mut ack_body = vec![1];
    ack_body.extend_from_slice(&0x7400_0004u32.to_be_bytes());
    ack_body.extend(b_varchar("Microsoft SQL Server"));
    ack_body.extend_from_slice(&0x0f00_07d0u32.to_le_bytes());
    let mut accepted = vec![0xad];
    accepted.extend_from_slice(&(ack_body.len() as u16).to_le_bytes());
    accepted.extend(ack_body);
    accepted.extend(tds_done(0, 0));
    tds_write(&mut socket, &accepted).await?;
    loop {
        // A SQL batch (the only request the client sends): ALL_HEADERS (its length first),
        // then the UTF-16 text.
        let payload = tds_read(&mut socket).await?;
        let headers = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let statement = utf16_text(payload.get(headers as usize..).unwrap_or_default());
        log.lock().push(statement.clone());
        let reply = match script(&statement) {
            Answer::Rows(columns, rows) => tds_result_set(&columns, &rows),
            Answer::Unreadable(column) => tds_result_set(&[column], &[]),
            Answer::Done => tds_done(0, 0),
            Answer::Error(number, message) => tds_error(&number, &message),
            Answer::Hang => return hang(&mut socket).await,
        };
        tds_write(&mut socket, &reply).await?;
    }
}

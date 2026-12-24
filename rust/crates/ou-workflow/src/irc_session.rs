//! A conversation with an IRC server that delivers one message to a channel, as a person's client
//! has it: register, sign in, join, send, check that the server took the message, quit
//! (`Common/Server/Utils/IRC/IRCClient.ts`).
//!
//! IRC never says "delivered": a refused line is answered with an error, one that went through
//! with nothing. So a PING follows the last line. A server answers in order, and once its PONG is
//! back any refusal has arrived too. A bouncer answers the PING itself, ahead of the network, so
//! the session listens a moment longer. It reads on after QUIT until the server hangs up: a socket
//! that is closed with unread input is reset, and the server then throws away the lines it has not
//! read yet.
//!
//! What went wrong is shown to the author of the workflow. Only what a server says in IRC is
//! quoted: an answer that is not IRC is told as that, without its bytes, so that the step cannot
//! be used to read the banners of other services.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine as _;
use ou_http_kit::{certificate_name_mismatch, certificate_problem};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout_at, Instant};
use uuid::Uuid;

use crate::irc::{nickname_problem, IrcAsyncStream, IrcSettings, IrcTlsConnector};
use crate::irc_text::{prepare, room_for_text, IRC_MAX_LINES};
use crate::step_log::StepLog;

/// The longest line a server may send: IRCv3 allows 8,191 bytes of tags in front of 512.
const MAX_LINE_BYTES: usize = 8_191 + 512;
/// The names of a big channel and a long message of the day are tens of kilobytes. A server that
/// sends far more is not one to keep reading.
const MAX_INCOMING_BYTES: usize = 1024 * 1024;
/// How long the server may take to hang up after QUIT.
const QUIT_GRACE: Duration = Duration::from_secs(2);
/// The longest text of a server that is quoted.
const MAX_QUOTED_LENGTH: usize = 200;
/// SASL PLAIN goes in pieces of at most 400 bytes (IRCv3 SASL 3.1).
const SASL_CHUNK_LENGTH: usize = 400;
/// What to do about a server that has no SASL.
const WITHOUT_SASL: &str =
    "Remove SASL Username and SASL Password, or use Server Password if the server takes one.";

/// How fast lines are sent, and how long a late refusal is waited for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pace {
    /// The lines sent at once, before the session waits between them.
    burst: usize,
    /// The wait between two lines.
    interval: Duration,
    /// How long the session listens after the PONG.
    refusal_grace: Duration,
}

impl Default for Pace {
    /// About what irssi and WeeChat do. A server throttles or disconnects a client that sends
    /// faster than that for long.
    fn default() -> Self {
        Self {
            burst: 4,
            interval: Duration::from_secs(1),
            refusal_grace: Duration::from_secs(1),
        }
    }
}

/// Sends the text of `settings` to its channel, over one of `addresses`: the only places it dials.
/// Everything together takes `timeout` at most. Returns the number of lines the text was sent as;
/// an error says why it was not delivered.
pub(crate) async fn deliver(
    settings: &IrcSettings,
    addresses: &[SocketAddr],
    tls: Option<&dyn IrcTlsConnector>,
    timeout: Duration,
    pace: Pace,
    logs: &mut StepLog,
) -> Result<usize, String> {
    let server = Server::of(settings, timeout);
    let over = if settings.use_tls { "over" } else { "without" };
    logs.push(format!(
        "Connecting to the IRC server {} {over} TLS.",
        server.name
    ));
    let stream = server.connect(settings, addresses, tls).await?;
    let nicknames = nickname_candidates(&settings.nickname);
    let mut session = Session {
        settings,
        server,
        stream,
        phase: Phase::Registering,
        nickname: settings.nickname.clone(),
        nicknames,
        nickname_index: 0,
        unread: Vec::new(),
        bytes_read: 0,
        has_heard_irc: false,
        logs,
    };
    session.register().await?;
    if settings.join_channel {
        session.join().await?;
    }
    let lines_sent = session.send_text(pace).await?;
    session.quit().await;
    Ok(lines_sent)
}

/// The server as the errors name it, and the time the conversation has.
#[derive(Debug)]
struct Server {
    name: String,
    timeout: Duration,
    deadline: Instant,
}

impl Server {
    fn of(settings: &IrcSettings, timeout: Duration) -> Self {
        let host = &settings.host;
        let name = if host.contains(':') {
            format!("[{host}]:{}", settings.port)
        } else {
            format!("{host}:{}", settings.port)
        };
        Self {
            name,
            timeout,
            deadline: Instant::now() + timeout,
        }
    }

    /// The time the conversation had, as the errors say it.
    fn duration(&self) -> String {
        match (self.timeout.as_millis() + 500) / 1_000 {
            0 | 1 => "1 second".to_string(),
            seconds => format!("{seconds} seconds"),
        }
    }

    fn timed_out(&self, doing: &str) -> String {
        format!("Timed out after {} while {doing}.", self.duration())
    }

    async fn connect(
        &self,
        settings: &IrcSettings,
        addresses: &[SocketAddr],
        tls: Option<&dyn IrcTlsConnector>,
    ) -> Result<Box<dyn IrcAsyncStream>, String> {
        let timed_out = |_| self.timed_out(&format!("connecting to the IRC server {}", self.name));
        let mut failures = Vec::new();
        let mut connected = None;
        for address in addresses {
            let connect = timeout_at(self.deadline, TcpStream::connect(address)).await;
            match connect.map_err(timed_out)? {
                Ok(stream) => {
                    connected = Some(stream);
                    break;
                }
                Err(error) => failures.push(connect_failure(&error, address)),
            }
        }
        let stream = connected.ok_or_else(|| {
            let why = failures.join("; ");
            format!("Could not connect to the IRC server {}: {why}.", self.name)
        })?;
        if !settings.use_tls {
            return Ok(Box::new(stream));
        }
        let tls = tls.ok_or_else(|| {
            format!("TLS connection to IRC server {} requires a TLS connector, or enable Disable TLS for plaintext IRC servers.", self.name)
        })?;
        timeout_at(self.deadline, tls.connect(&settings.host, stream))
            .await
            .map_err(timed_out)?
            .map_err(|error| self.tls_failure(&error))
    }

    fn tls_failure(&self, error: &io::Error) -> String {
        let not_trusted = certificate_problem(error)
            .map(|problem| problem.to_string())
            .or_else(|| certificate_name_mismatch(error).map(|mismatch| mismatch.to_string()));
        match not_trusted {
            Some(why) => format!("The TLS certificate of the IRC server {} is not trusted: {why}. A self-hosted OneUptime can trust a private certificate authority: TRUSTED_CA_CERTIFICATES_FILE on Docker Compose, ssl.trustedCaBundle on Kubernetes.", self.name),
            None => format!("Could not start TLS with the IRC server {}: {error}. Check Port: 6697 is the usual port for TLS, and 6667 for connections without it.", self.name),
        }
    }
}

/// Why `address` could not be reached, as Node words it.
fn connect_failure(error: &io::Error, address: &SocketAddr) -> String {
    let code = match error.kind() {
        io::ErrorKind::ConnectionRefused => "ECONNREFUSED",
        io::ErrorKind::ConnectionReset => "ECONNRESET",
        io::ErrorKind::HostUnreachable => "EHOSTUNREACH",
        io::ErrorKind::NetworkUnreachable => "ENETUNREACH",
        io::ErrorKind::TimedOut => "ETIMEDOUT",
        _ => return error.to_string(),
    };
    format!("connect {code} {}:{}", address.ip(), address.port())
}

/// The nicknames tried for `nickname`, in this order: itself, then with `_` and `__`, then with a
/// number, so that two runs at the same moment rarely end up as the same one. Then the same
/// endings in place of its last characters, for a server whose limit the nickname already fills.
fn nickname_candidates(nickname: &str) -> Vec<String> {
    let number = (100 + Uuid::new_v4().as_u128() % 900).to_string();
    let without_last = |count: usize| {
        let kept = nickname.len().saturating_sub(count);
        nickname.get(..kept).unwrap_or_default()
    };
    let mut candidates = vec![nickname.to_string()];
    for candidate in [
        format!("{nickname}_"),
        format!("{nickname}__"),
        format!("{nickname}{number}"),
        format!("{}_", without_last(1)),
        format!("{}{number}", without_last(number.len())),
    ] {
        if !candidates.contains(&candidate) && nickname_problem(&candidate).is_none() {
            candidates.push(candidate);
        }
    }
    candidates
}

/// The credentials of SASL PLAIN (RFC 4616) as the lines that carry them. A last piece of exactly
/// 400 bytes is followed by `+`: nothing more comes.
fn sasl_authenticate_lines(username: &str, password: &str) -> Vec<String> {
    let encoded = base64::engine::general_purpose::STANDARD
        .encode(format!("{username}\0{username}\0{password}"));
    let mut lines: Vec<String> = encoded
        .as_bytes()
        .chunks(SASL_CHUNK_LENGTH)
        .map(|chunk| format!("AUTHENTICATE {}", String::from_utf8_lossy(chunk)))
        .collect();
    if encoded.len() % SASL_CHUNK_LENGTH == 0 {
        lines.push("AUTHENTICATE +".to_string());
    }
    lines
}

/// Where a session is, once it is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Registering,
    Joining,
    Sending,
    /// The lines are sent, and the PONG that confirms them is not back.
    Confirming,
}

struct Session<'a> {
    settings: &'a IrcSettings,
    server: Server,
    stream: Box<dyn IrcAsyncStream>,
    phase: Phase,
    /// The nickname the server knows the session by.
    nickname: String,
    nicknames: Vec<String>,
    nickname_index: usize,
    /// What the server sent and the session has not read as a line yet.
    unread: Vec<u8>,
    bytes_read: usize,
    has_heard_irc: bool,
    logs: &'a mut StepLog,
}

impl Session<'_> {
    async fn register(&mut self) -> Result<(), String> {
        let settings = self.settings;
        let sasl = settings.sasl.as_ref();
        // Asking for the capabilities holds the registration open until CAP END, so that the
        // sign-in can finish before the server lets the session in.
        if sasl.is_some() {
            self.send("CAP LS 302").await?;
        }
        if let Some(password) = &settings.server_password {
            // As a plain parameter where it can be one, which every server reads.
            let is_word = !password.starts_with(':') && !password.contains(' ');
            let colon = if is_word { "" } else { ":" };
            self.send(&format!("PASS {colon}{password}")).await?;
        }
        self.send(&format!("NICK {}", self.nickname)).await?;
        self.send("USER oneuptime 0 * :OneUptime").await?;

        let mut capabilities = String::new();
        let mut is_signed_in = false;
        loop {
            let message = self.next_message().await?;
            let name = &self.server.name;
            match (message.command.as_str(), sasl) {
                // Let in without the sign-in, or by a server that has never heard of CAP.
                ("001", Some(_)) if !is_signed_in => {
                    return Err(format!(
                        "The IRC server {name} does not support SASL. {WITHOUT_SASL}"
                    ));
                }
                ("421", Some(_)) if message.param(1).eq_ignore_ascii_case("CAP") => {
                    return Err(format!(
                        "The IRC server {name} does not support SASL. {WITHOUT_SASL}"
                    ));
                }
                ("001", _) => {
                    // It is addressed to the nickname the server gave the session.
                    if !message.param(0).is_empty() {
                        self.nickname = message.param(0).to_string();
                    }
                    break;
                }
                ("CAP", Some(_)) => match message.param(1).to_ascii_uppercase().as_str() {
                    "LS" => {
                        capabilities.push_str(message.last());
                        capabilities.push(' ');
                        // `CAP * LS * :...` says that more of the list is coming.
                        if message.param(2) != "*" {
                            self.request_sasl(&capabilities).await?;
                        }
                    }
                    "ACK" => self.send("AUTHENTICATE PLAIN").await?,
                    "NAK" => return Err(format!("The IRC server {name} refused to start SASL.")),
                    _ => {}
                },
                ("AUTHENTICATE", Some((username, password))) if message.param(0) == "+" => {
                    for line in sasl_authenticate_lines(username, password) {
                        self.send(&line).await?;
                    }
                }
                // Signed in, now or before.
                ("903" | "907", Some((username, _))) => {
                    is_signed_in = true;
                    let signed_in = format!("Signed in with SASL as {}.", json!(username));
                    self.logs.push(signed_in);
                    self.send("CAP END").await?;
                }
                ("902" | "904" | "905" | "906", _) => {
                    return Err(format!(
                        "SASL sign-in failed: {}. Check SASL Username and SASL Password.",
                        message.reply()
                    ));
                }
                ("432", _) => {
                    let refused = format!(
                        "The IRC server refused the nickname {}: {}.",
                        json!(self.nickname),
                        message.reply()
                    );
                    // The nickname as set is refused outright. One made from it can be refused for
                    // being too long, which the next may not be.
                    if self.nickname_index == 0 {
                        return Err(format!("{refused} Set another Nickname."));
                    }
                    self.try_next_nickname(&refused).await?;
                }
                ("433" | "436" | "437", _) => {
                    let taken = format!("The nickname {} is taken.", json!(self.nickname));
                    self.try_next_nickname(&taken).await?;
                }
                ("464", _) => {
                    let hint = match settings.server_password {
                        Some(_) => "Check Server Password.",
                        None => "It needs a password: fill in Server Password.",
                    };
                    return Err(format!(
                        "The IRC server refused the connection: {}. {hint}",
                        message.reply()
                    ));
                }
                ("463" | "465", _) => {
                    return Err(format!(
                        "The IRC server refused the connection: {}.",
                        message.reply()
                    ));
                }
                _ => {}
            }
        }
        self.logs.push(format!(
            "Registered with the IRC server as {}.",
            json!(self.nickname)
        ));
        Ok(())
    }

    async fn request_sasl(&mut self, capabilities: &str) -> Result<(), String> {
        let name = &self.server.name;
        let mechanisms = capabilities.split(' ').find_map(|capability| {
            // `sasl=PLAIN,EXTERNAL` lists the mechanisms, a bare `sasl` does not.
            match capability.strip_prefix("sasl")? {
                "" => Some("PLAIN"),
                listed => listed.strip_prefix('='),
            }
        });
        let mechanisms = mechanisms
            .ok_or_else(|| format!("The IRC server {name} does not offer SASL. {WITHOUT_SASL}"))?
            .to_ascii_uppercase();
        if !mechanisms.split(',').any(|mechanism| mechanism == "PLAIN") {
            return Err(format!(
                "The IRC server {name} does not offer SASL PLAIN, which is the sign-in this step uses. It offers {}.",
                mechanisms.replace(',', ", ")
            ));
        }
        self.send("CAP REQ :sasl").await
    }

    /// `why` says what became of the nickname before: taken, or refused.
    async fn try_next_nickname(&mut self, why: &str) -> Result<(), String> {
        self.nickname_index += 1;
        let Some(next) = self.nicknames.get(self.nickname_index).cloned() else {
            return Err(format!(
                "Every nickname tried is taken or refused on this IRC server: {}. Set another Nickname.",
                self.nicknames.join(", ")
            ));
        };
        self.logs.push(format!("{why} Trying {}.", json!(next)));
        self.nickname = next;
        self.send(&format!("NICK {}", self.nickname)).await
    }

    async fn join(&mut self) -> Result<(), String> {
        self.phase = Phase::Joining;
        let channel = &self.settings.target;
        let join = match &self.settings.channel_key {
            Some(key) => format!("JOIN {channel} {key}"),
            None => format!("JOIN {channel}"),
        };
        self.send(&join).await?;
        loop {
            let message = self.next_message().await?;
            // The server says the JOIN back once the session is in: this channel's, since a server
            // can put everybody in a channel of its own choosing as well.
            if message.command == "JOIN"
                && is_same_name(message.nickname(), &self.nickname)
                && is_same_name(message.param(0), channel)
            {
                break;
            }
            let is_refused = matches!(
                message.command.as_str(),
                "403"
                    | "405"
                    | "437"
                    | "470"
                    | "471"
                    | "473"
                    | "474"
                    | "475"
                    | "476"
                    | "477"
                    | "479"
                    | "489"
                    | "520"
            );
            if is_refused || message.is_failure_of("JOIN") || message.is_error_about(channel) {
                let hint = match message.command.as_str() {
                    "475" => " Check Channel Key.",
                    _ => "",
                };
                return Err(format!(
                    "Could not join {channel}: {}.{hint}",
                    message.reply()
                ));
            }
        }
        self.logs.push(format!("Joined {channel}."));
        Ok(())
    }

    /// Sends the text in lines that fit behind the nickname the server knows the session by. A
    /// bouncer, or a network that ties nicknames to accounts, can make it another than the one
    /// asked for.
    async fn send_text(&mut self, pace: Pace) -> Result<usize, String> {
        self.phase = Phase::Sending;
        let target = &self.settings.target;
        let text = prepare(&self.settings.text, room_for_text(&self.nickname, target));
        if text.is_cut_short {
            self.logs.push(format!(
                "Message Text is longer than {IRC_MAX_LINES} IRC lines. The first {} are sent, and a last line says the message was cut short.",
                IRC_MAX_LINES - 1
            ));
        }
        for (index, line) in text.lines.iter().enumerate() {
            if index >= pace.burst {
                let until = Instant::now() + pace.interval;
                while let Some(message) = self.message_before(until).await? {
                    self.check_refusal(&message)?;
                }
            }
            self.send(&format!("PRIVMSG {target} :{line}")).await?;
        }

        self.phase = Phase::Confirming;
        let token = format!("oneuptime-{:016x}", Uuid::new_v4().as_u64_pair().1);
        self.send(&format!("PING :{token}")).await?;
        loop {
            let message = self.next_message().await?;
            if message.command == "PONG" && message.last() == token {
                break;
            }
            self.check_refusal(&message)?;
        }
        // The message is delivered, unless a bouncer answered the PING itself. The end of the
        // connection or of the time changes nothing about that, a refusal does.
        let until = Instant::now() + pace.refusal_grace;
        while let Ok(Some(message)) = self.message_before(until).await {
            self.check_refusal(&message)?;
        }

        let sent = match text.lines.len() {
            1 => "1 line".to_string(),
            count => format!("{count} lines"),
        };
        self.logs.push(format!("Sent {sent} to {target}."));
        Ok(text.lines.len())
    }

    /// The step's error, when `message` says that the channel did not take a line.
    fn check_refusal(&self, message: &Message) -> Result<(), String> {
        let target = &self.settings.target;
        let is_refused = matches!(
            message.command.as_str(),
            "401"
                | "402"
                | "403"
                | "404"
                | "407"
                | "411"
                | "412"
                | "413"
                | "414"
                | "477"
                | "486"
                | "531"
                | "716"
        );
        if !is_refused && !message.is_failure_of("PRIVMSG") && !message.is_error_about(target) {
            return Ok(());
        }
        let hint = match message.command.as_str() {
            "404" if !self.settings.join_channel => {
                " The channel may take messages from its members only: turn off Send Without Joining."
            }
            _ => "",
        };
        Err(format!(
            "Could not send to {target}: {}.{hint}",
            message.reply()
        ))
    }

    /// Says goodbye and reads until the server hangs up. The message is delivered by now, so
    /// nothing here can fail the step.
    async fn quit(mut self) {
        let until = self.server.deadline.min(Instant::now() + QUIT_GRACE);
        if self.send("QUIT :Sent from OneUptime").await.is_err() {
            return;
        }
        let hung_up = async {
            let mut rest = [0; 1_024];
            while self.stream.read(&mut rest).await.is_ok_and(|read| read > 0) {}
        };
        let _ = timeout_at(until, hung_up).await;
    }

    /// Sends one line. What a lost connection means is told by what is read next, which may still
    /// hold the server's reason.
    async fn send(&mut self, line: &str) -> Result<(), String> {
        let line = format!("{line}\r\n");
        let deadline = self.server.deadline;
        let written = async {
            self.stream.write_all(line.as_bytes()).await?;
            self.stream.flush().await
        };
        match timeout_at(deadline, written).await {
            Ok(_) => Ok(()),
            Err(_) => Err(self.timed_out()),
        }
    }

    async fn next_message(&mut self) -> Result<Message, String> {
        match self.message_before(self.server.deadline).await? {
            Some(message) => Ok(message),
            None => Err(self.timed_out()),
        }
    }

    /// The next message, or `None` once `until` has come without one. A PING is answered, and the
    /// session follows a rename, wherever it is.
    async fn message_before(&mut self, until: Instant) -> Result<Option<Message>, String> {
        loop {
            while let Some(line) = self.next_line()? {
                // An empty line is allowed, and means nothing.
                if line.is_empty() {
                    continue;
                }
                let message = Message::parse(&line).ok_or_else(|| self.not_irc())?;
                self.has_heard_irc = true;
                match message.command.as_str() {
                    "PING" => {
                        // A token that would end the line early is not from an IRC server.
                        if message.last().contains(['\r', '\0']) {
                            return Err(self.not_irc());
                        }
                        self.send(&format!("PONG :{}", message.last())).await?;
                        continue;
                    }
                    "ERROR" => {
                        return Err(format!(
                            "The IRC server closed the connection: {}.",
                            message.reply()
                        ));
                    }
                    "NICK"
                        if is_same_name(message.nickname(), &self.nickname)
                            && !message.param(0).is_empty() =>
                    {
                        self.nickname = message.param(0).to_string();
                    }
                    _ => {}
                }
                return Ok(Some(message));
            }
            if !self.read_before(until).await? {
                return Ok(None);
            }
        }
    }

    /// The next line the server has sent whole, without its end.
    fn next_line(&mut self) -> Result<Option<String>, String> {
        let end = self.unread.iter().position(|byte| *byte == b'\n');
        let length = end.unwrap_or(self.unread.len());
        if length > MAX_LINE_BYTES + 1 {
            return Err(self.not_irc());
        }
        let Some(end) = end else {
            return Ok(None);
        };
        let line: Vec<u8> = self.unread.drain(..=end).collect();
        let line = line.strip_suffix(b"\n").unwrap_or(&line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        Ok(Some(String::from_utf8_lossy(line).into_owned()))
    }

    /// Reads what the server sends next. `false` once `until` has come first.
    async fn read_before(&mut self, until: Instant) -> Result<bool, String> {
        self.unread.reserve(4_096);
        let deadline = self.server.deadline;
        let read = self.stream.read_buf(&mut self.unread);
        let read = match timeout_at(until.min(deadline), read).await {
            Ok(Ok(read)) => read,
            // Hung up without the goodbye of TLS.
            Ok(Err(error)) if error.kind() == io::ErrorKind::UnexpectedEof => 0,
            Ok(Err(error)) => return Err(self.connection_lost(&error)),
            Err(_) if until < deadline => return Ok(false),
            Err(_) => return Err(self.timed_out()),
        };
        if read == 0 {
            return Err(self.hung_up());
        }
        self.bytes_read += read;
        if self.bytes_read > MAX_INCOMING_BYTES {
            return Err(format!(
                "The IRC server {} sent more than OneUptime reads from one connection.",
                self.server.name
            ));
        }
        Ok(true)
    }

    fn doing(&self) -> String {
        let (server, target) = (&self.server.name, &self.settings.target);
        match self.phase {
            Phase::Registering => format!("registering with the IRC server {server}"),
            Phase::Joining => format!("joining {target}"),
            Phase::Sending => format!("sending to {target}"),
            Phase::Confirming => "waiting for the IRC server to confirm the message".to_string(),
        }
    }

    fn timed_out(&self) -> String {
        if self.phase == Phase::Confirming {
            return format!(
                "The IRC server {} did not confirm the message within {}. It may have been delivered.",
                self.server.name,
                self.server.duration()
            );
        }
        self.server.timed_out(&self.doing())
    }

    fn connection_lost(&self, error: &io::Error) -> String {
        let why = match error.kind() {
            io::ErrorKind::ConnectionReset => "read ECONNRESET".to_string(),
            _ => error.to_string(),
        };
        format!(
            "Lost the connection to the IRC server {}: {why}.{}",
            self.server.name,
            self.tls_hint()
        )
    }

    fn hung_up(&self) -> String {
        let name = &self.server.name;
        if self.has_heard_irc {
            return format!(
                "The IRC server {name} closed the connection while {}.",
                self.doing()
            );
        }
        format!(
            "The IRC server {name} closed the connection without a word.{}",
            self.tls_hint()
        )
    }

    /// A TLS port hangs up on a client that does not start TLS.
    fn tls_hint(&self) -> &'static str {
        if self.has_heard_irc || self.settings.use_tls {
            return "";
        }
        " If the port takes TLS connections (6697 usually does), turn off Disable TLS."
    }

    fn not_irc(&self) -> String {
        format!(
            "The server at {} did not answer like an IRC server. Check IRC Server, Port and Disable TLS.",
            self.server.name
        )
    }
}

/// One line a server sent: `[@tags ][:source ]COMMAND[ param ...][ :last param]`.
#[derive(Debug, PartialEq, Eq)]
struct Message {
    /// The server, or the `nick!user@host` of a person.
    source: String,
    /// In upper case: `PRIVMSG`, or the number of a reply such as `001`.
    command: String,
    params: Vec<String>,
}

impl Message {
    /// `None` for a line that is not IRC: no command, or one that is neither a word nor a number
    /// of three digits, as in what a web server or an SSH server says.
    fn parse(line: &str) -> Option<Self> {
        let mut rest = line;
        if rest.starts_with('@') {
            rest = rest.split_once(' ')?.1.trim_start_matches(' ');
        }
        let mut source = "";
        if let Some(sourced) = rest.strip_prefix(':') {
            let (before, after) = sourced.split_once(' ')?;
            source = before;
            rest = after.trim_start_matches(' ');
        }
        let (command, mut rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let is_word = !command.is_empty() && command.bytes().all(|b| b.is_ascii_alphabetic());
        let is_number = command.len() == 3 && command.bytes().all(|b| b.is_ascii_digit());
        if !is_word && !is_number {
            return None;
        }
        let mut params = Vec::new();
        loop {
            rest = rest.trim_start_matches(' ');
            if let Some(last) = rest.strip_prefix(':') {
                params.push(last.to_string());
                break;
            }
            if rest.is_empty() {
                break;
            }
            let (param, after) = rest.split_once(' ').unwrap_or((rest, ""));
            params.push(param.to_string());
            rest = after;
        }
        Some(Self {
            source: source.to_string(),
            command: command.to_ascii_uppercase(),
            params,
        })
    }

    fn param(&self, index: usize) -> &str {
        self.params.get(index).map_or("", String::as_str)
    }

    fn last(&self) -> &str {
        self.params.last().map_or("", String::as_str)
    }

    /// The nickname in the source: `alice` of `alice!~a@example.com`.
    fn nickname(&self) -> &str {
        let end = self.source.find('!').or_else(|| self.source.find('@'));
        end.and_then(|end| self.source.get(..end))
            .unwrap_or(&self.source)
    }

    /// What a reply says in words: its last parameter, or its number.
    fn reply(&self) -> String {
        match quotable(self.last()) {
            words if words.is_empty() => format!("reply {}", self.command),
            words => words,
        }
    }

    /// An error reply about `name`, the way they all name it: `<our nickname> <name> :<why>`.
    /// Servers have their own numbers for what they refuse, so one about the channel is a refusal
    /// even when it is on no list.
    fn is_error_about(&self, name: &str) -> bool {
        self.command.starts_with(['4', '5']) && is_same_name(self.param(1), name)
    }

    /// An IRCv3 standard reply: `FAIL PRIVMSG <code> :<why>`.
    fn is_failure_of(&self, command: &str) -> bool {
        self.command == "FAIL" && self.param(0).eq_ignore_ascii_case(command)
    }
}

/// Whether two nicknames or channels are the same to a server, to which `[]\~` are the upper case
/// of `{}|^` as well.
fn is_same_name(left: &str, right: &str) -> bool {
    let folded = |name: &str| -> String {
        let lower = name.to_lowercase();
        let characters = lower.chars().map(|character| match character {
            '[' => '{',
            ']' => '}',
            '\\' => '|',
            '~' => '^',
            other => other,
        });
        characters.collect()
    };
    folded(left) == folded(right)
}

/// A server's words, fit to quote: without formatting codes and other control characters, a colour
/// code without its numbers, and no longer than a sentence.
fn quotable(text: &str) -> String {
    let mut quoted = String::new();
    let mut length = 0;
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        rest = rest.get(character.len_utf8()..).unwrap_or_default();
        match character {
            '\u{3}' => rest = after_color(rest, 2, |digit| digit.is_ascii_digit()),
            '\u{4}' => rest = after_color(rest, 6, |digit| digit.is_ascii_hexdigit()),
            _ => {}
        }
        if character.is_ascii_control() {
            continue;
        }
        quoted.push(character);
        length += character.len_utf16();
        if length >= MAX_QUOTED_LENGTH {
            return format!("{}…", quoted.trim());
        }
    }
    quoted.trim().to_string()
}

/// `text` past a colour: up to `length` digits, then a comma and as many for the background.
fn after_color(text: &str, length: usize, is_digit: fn(char) -> bool) -> &str {
    let skip = |text: &str| {
        text.chars()
            .take(length)
            .take_while(|digit| is_digit(*digit))
            .count()
    };
    let color = skip(text);
    let after = text.get(color..).unwrap_or_default();
    match after.strip_prefix(',') {
        Some(background) if color > 0 && skip(background) > 0 => {
            background.get(skip(background)..).unwrap_or_default()
        }
        _ => after,
    }
}

#[cfg(test)]
mod tests;

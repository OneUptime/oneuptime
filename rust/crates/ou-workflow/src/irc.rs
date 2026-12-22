//! `irc-send-message-to-channel` workflow step.
//!
//! Validates IRC server, channel, nickname, keys, and passwords before connecting; applies the
//! SMTP/egress SSRF policy with DNS pinning; connects over plain TCP (or an injected
//! [`IrcTlsConnector`] when TLS is enabled), performs IRC registration/SASL/JOIN/PRIVMSG/QUIT,
//! and routes connection or server errors to the `"error"` port.

use std::fmt::Debug;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use ou_http_kit::{node_tls_config_with, CertificateCheck, SsrfPolicy, TrustRoots};
use rustls::pki_types::ServerName;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::types::WorkflowError;

/// Default IRC nickname matching Node's `IRC_DEFAULT_NICKNAME`.
pub const IRC_DEFAULT_NICKNAME: &str = "OneUptime";
/// Default TLS port matching Node's `IRC_DEFAULT_TLS_PORT`.
pub const IRC_DEFAULT_TLS_PORT: u16 = 6697;
/// Default plaintext port matching Node's `IRC_DEFAULT_PLAIN_TEXT_PORT`.
pub const IRC_DEFAULT_PLAIN_TEXT_PORT: u16 = 6667;
/// Maximum IRC PRIVMSG lines sent by one step invocation (`IRC_MAX_LINES`).
pub const IRC_MAX_LINES: usize = 15;
/// Maximum bytes per single IRC message body line (leaving room for hostmask + command overhead).
const IRC_MAX_LINE_BYTES: usize = 400;
/// Maximum bytes accepted for a single incoming IRC protocol line (IRCv3 tags + message).
const MAX_IRC_INCOMING_LINE_BYTES: usize = 8_192;
/// Base64 payload chunk size for IRCv3 SASL 3.1 `AUTHENTICATE` messages (RFC 4616).
const SASL_CHUNK_LENGTH: usize = 400;
/// Maximum step wall clock time (60s, matching `IRC_MAX_STEP_TIME_IN_MS`).
const IRC_MAX_STEP_TIME_MS: u64 = 60_000;
/// Minimum remaining workflow time required to start (5s).
const IRC_MIN_STEP_TIME_MS: u64 = 5_000;
/// Reserved workflow margin (2s).
const WORKFLOW_TIME_MARGIN_MS: u64 = 2_000;
const MAX_HOST_LENGTH: usize = 253;
const IRC_NICKNAME_MAX_LENGTH: usize = 30;
const IRC_CHANNEL_MAX_BYTES: usize = 64;
const IRC_CHANNEL_KEY_MAX_LENGTH: usize = 64;
const IRC_PASSWORD_MAX_BYTES: usize = 300;
const IRC_NICK_SPECIALS: &str = "[]\\`_^{|}";
const IRC_CHANNEL_PREFIXES: &[char] = &['#', '&', '+', '!'];

/// Trait-object async stream returned by an [`IrcTlsConnector`].
pub trait IrcAsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> IrcAsyncStream for T {}

/// Optional TLS wrapper injected into [`crate::live_integration::LiveIntegrationBackend`]
/// so `irc-send-message-to-channel` can upgrade a pinned `TcpStream` to TLS when `disable-tls`
/// is `false`.
#[async_trait]
pub trait IrcTlsConnector: Send + Sync + Debug {
    /// Wraps `tcp` in a TLS stream verified for `server_name`.
    async fn connect(
        &self,
        server_name: &str,
        tcp: TcpStream,
    ) -> Result<Box<dyn IrcAsyncStream>, String>;
}

/// Production [`IrcTlsConnector`] backed by `tokio-rustls` and `ou-http-kit`'s [`TrustRoots`].
///
/// Verifies server certificates against WebPKI roots plus any configured extra CA bundle
/// (`NODE_EXTRA_CA_CERTS` by default, or explicit [`TrustRoots`] via [`Self::with_roots`]),
/// sends SNI for DNS hostnames and checks IP SANs without SNI for IP literals (RFC 6066),
/// and clears HTTP ALPN protocols before the TLS handshake.
#[derive(Clone)]
pub struct RustlsIrcTlsConnector {
    connector: TlsConnector,
}

impl Debug for RustlsIrcTlsConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RustlsIrcTlsConnector")
            .finish_non_exhaustive()
    }
}

impl RustlsIrcTlsConnector {
    /// Builds a TLS connector trusting this process's configured roots (WebPKI roots plus
    /// any extra CAs named by `NODE_EXTRA_CA_CERTS`).
    pub fn new() -> Result<Self, String> {
        Self::with_roots(&TrustRoots::of_process())
    }

    /// Builds a TLS connector trusting the certificates in `roots`.
    pub fn with_roots(roots: &TrustRoots) -> Result<Self, String> {
        let mut config = node_tls_config_with(CertificateCheck::Required, roots)?;
        config.alpn_protocols.clear();
        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
        })
    }
}

#[async_trait]
impl IrcTlsConnector for RustlsIrcTlsConnector {
    async fn connect(
        &self,
        server_name: &str,
        tcp: TcpStream,
    ) -> Result<Box<dyn IrcAsyncStream>, String> {
        let tls_name = ServerName::try_from(server_name.to_owned())
            .map_err(|err| format!("Invalid IRC TLS server name '{server_name}': {err}"))?;
        let tls_stream = self
            .connector
            .connect(tls_name, tcp)
            .await
            .map_err(|err| err.to_string())?;
        Ok(Box::new(tls_stream))
    }
}

/// Validated settings for `irc-send-message-to-channel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrcSettings {
    /// Hostname or IP address (IPv6 brackets stripped).
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Whether TLS is requested (`!disable-tls`).
    pub use_tls: bool,
    /// Initial nickname.
    pub nickname: String,
    /// Target channel (must start with `#`, `&`, `+`, or `!`).
    pub target: String,
    /// Whether to `JOIN` the channel before `PRIVMSG`.
    pub join_channel: bool,
    /// Optional channel key (`+k`).
    pub channel_key: Option<String>,
    /// Optional server `PASS`.
    pub server_password: Option<String>,
    /// Optional SASL PLAIN credentials `(username, password)`.
    pub sasl: Option<(String, String)>,
    /// Message text before line splitting.
    pub text: String,
}

/// Runs `irc-send-message-to-channel`.
pub async fn run_irc_send_message(
    args: &Map<String, Value>,
    ssrf_policy: &SsrfPolicy,
    tls_connector: Option<&dyn IrcTlsConnector>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let settings = parse_irc_settings(args)?;

    let timeout_ms = ctx
        .remaining_workflow_ms
        .saturating_sub(WORKFLOW_TIME_MARGIN_MS)
        .min(IRC_MAX_STEP_TIME_MS);
    if ctx.remaining_workflow_ms < IRC_MIN_STEP_TIME_MS || timeout_ms < 2_000 {
        let reason =
            "Not enough workflow execution time left to connect to the IRC server.".to_string();
        ctx.logs.push(reason.clone());
        return Ok(irc_error(reason));
    }

    let addrs = match resolve_and_validate_host(&settings.host, settings.port, ssrf_policy).await {
        Ok(addrs) => addrs,
        Err(reason) => {
            ctx.logs.push(reason.clone());
            return Ok(irc_error(reason));
        }
    };

    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let tcp = match connect_first_allowed(&addrs, deadline).await {
        Ok(stream) => stream,
        Err(reason) => {
            ctx.logs.push(reason.clone());
            return Ok(irc_error(reason));
        }
    };

    let stream: Box<dyn IrcAsyncStream> = if settings.use_tls {
        let Some(connector) = tls_connector else {
            let reason = format!(
                "TLS connection to IRC server {}:{} requires a TLS connector, or enable Disable TLS for plaintext IRC servers.",
                settings.host, settings.port
            );
            ctx.logs.push(reason.clone());
            return Ok(irc_error(reason));
        };
        match tokio::time::timeout_at(deadline, connector.connect(&settings.host, tcp)).await {
            Ok(Ok(tls_stream)) => tls_stream,
            Ok(Err(err)) => {
                let reason = format!(
                    "TLS handshake with IRC server {}:{} failed: {err}",
                    settings.host, settings.port
                );
                ctx.logs.push(reason.clone());
                return Ok(irc_error(reason));
            }
            Err(_) => {
                let reason = format!(
                    "Timed out during TLS handshake with IRC server {}:{}.",
                    settings.host, settings.port
                );
                ctx.logs.push(reason.clone());
                return Ok(irc_error(reason));
            }
        }
    } else {
        Box::new(tcp)
    };

    let lines = split_irc_message_lines(&settings.text);
    let session_result =
        tokio::time::timeout_at(deadline, run_irc_session(stream, &settings, &lines)).await;

    match session_result {
        Ok(Ok(sent_lines)) => {
            ctx.logs.push(format!(
                "Sent {sent_lines} line(s) to IRC channel {} on {}:{}.",
                settings.target, settings.host, settings.port
            ));
            Ok(ComponentRunOutcome::ok(
                "success",
                json!({ "delivered": true, "linesSent": sent_lines }),
            ))
        }
        Ok(Err(reason)) => {
            ctx.logs.push(reason.clone());
            Ok(irc_error(reason))
        }
        Err(_) => {
            let reason = format!(
                "Timed out communicating with IRC server {}:{}.",
                settings.host, settings.port
            );
            ctx.logs.push(reason.clone());
            Ok(irc_error(reason))
        }
    }
}

fn irc_error(reason: String) -> ComponentRunOutcome {
    ComponentRunOutcome {
        return_values: json!({ "error": reason }),
        execute_port: "error".to_string(),
        execute_port_reason: Some(reason),
        suspend_for_ms: None,
        reenter_current_component_on_resume: false,
    }
}

/// Validates and parses all IRC step arguments matching Node's `SendMessageToChannel.getSettings`.
pub fn parse_irc_settings(args: &Map<String, Value>) -> Result<IrcSettings, WorkflowError> {
    let raw_server = read_string_arg(args, "server");
    let host = normalize_and_validate_host(&raw_server)?;

    let channel = read_string_arg(args, "channel");
    if let Some(problem) = channel_problem(&channel) {
        return Err(WorkflowError::BadData(problem));
    }

    let text = args
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if text.trim().is_empty() {
        return Err(WorkflowError::BadData(
            "Message Text is required for Send Message to IRC.".to_string(),
        ));
    }

    let disable_tls = read_bool_arg(args, "disable-tls").unwrap_or(false);
    let use_tls = !disable_tls;

    let default_port = if use_tls {
        IRC_DEFAULT_TLS_PORT
    } else {
        IRC_DEFAULT_PLAIN_TEXT_PORT
    };
    let port = match args.get("port") {
        None | Some(Value::Null) => default_port,
        Some(Value::String(s)) if s.trim().is_empty() => default_port,
        Some(Value::Number(n)) => {
            let p = n.as_u64().ok_or_else(|| {
                WorkflowError::BadData("Port must be a number between 1 and 65535.".to_string())
            })?;
            u16::try_from(p).ok().filter(|&v| v > 0).ok_or_else(|| {
                WorkflowError::BadData("Port must be between 1 and 65535.".to_string())
            })?
        }
        Some(Value::String(s)) => {
            s.trim()
                .parse::<u16>()
                .ok()
                .filter(|&v| v > 0)
                .ok_or_else(|| {
                    WorkflowError::BadData("Port must be between 1 and 65535.".to_string())
                })?
        }
        _ => {
            return Err(WorkflowError::BadData(
                "Port must be a number between 1 and 65535.".to_string(),
            ));
        }
    };

    let raw_nick = read_string_arg(args, "nickname");
    let nickname = if raw_nick.is_empty() {
        IRC_DEFAULT_NICKNAME.to_string()
    } else {
        raw_nick
    };
    if let Some(problem) = nickname_problem(&nickname) {
        return Err(WorkflowError::BadData(problem));
    }

    let send_without_joining = read_bool_arg(args, "send-without-joining").unwrap_or(false);
    let channel_key = read_optional_secret(args, "channel-key");
    if let Some(ref key) = channel_key {
        if key.len() > IRC_CHANNEL_KEY_MAX_LENGTH || has_space_comma_or_control(key) {
            return Err(WorkflowError::BadData(
                "Channel Key must be at most 64 characters without spaces, commas, or control characters.".to_string(),
            ));
        }
    }

    let server_password = read_optional_secret(args, "server-password");
    if let Some(ref pass) = server_password {
        if pass.len() > IRC_PASSWORD_MAX_BYTES || has_cr_lf_nul(pass) {
            return Err(WorkflowError::BadData(
                "Server Password is invalid or too long.".to_string(),
            ));
        }
    }

    let sasl_user = read_optional_secret(args, "sasl-username");
    let sasl_pass = read_optional_secret(args, "sasl-password");
    let sasl = match (sasl_user, sasl_pass) {
        (None, None) => None,
        (Some(u), Some(p)) => {
            if u.len() > IRC_PASSWORD_MAX_BYTES
                || p.len() > IRC_PASSWORD_MAX_BYTES
                || has_cr_lf_nul(&u)
                || has_cr_lf_nul(&p)
            {
                return Err(WorkflowError::BadData(
                    "SASL credentials cannot contain line breaks or NUL bytes.".to_string(),
                ));
            }
            Some((u, p))
        }
        _ => {
            return Err(WorkflowError::BadData(
                "SASL Username and SASL Password must both be provided together.".to_string(),
            ));
        }
    };

    Ok(IrcSettings {
        host,
        port,
        use_tls,
        nickname,
        target: channel,
        join_channel: !send_without_joining,
        channel_key,
        server_password,
        sasl,
        text,
    })
}

fn normalize_and_validate_host(raw: &str) -> Result<String, WorkflowError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WorkflowError::BadData(
            "IRC Server is required.".to_string(),
        ));
    }
    if trimmed.contains("://") {
        return Err(WorkflowError::BadData(
            "IRC Server must be a host name, not a URL. Put the port in Port.".to_string(),
        ));
    }
    let unbracketed = if trimmed.starts_with('[') && trimmed.ends_with(']') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let host = unbracketed.trim_end_matches('.');
    if host.is_empty() || host.len() > MAX_HOST_LENGTH {
        return Err(WorkflowError::BadData(
            "IRC Server host name is invalid.".to_string(),
        ));
    }
    if host.bytes().any(|b| b <= 0x20 || b == 0x7f || b == b'/') {
        return Err(WorkflowError::BadData(
            "IRC Server host name cannot contain spaces, slashes, or control characters."
                .to_string(),
        ));
    }
    if host.parse::<IpAddr>().is_err() && host.contains(':') {
        return Err(WorkflowError::BadData(
            "Put the port in Port under More fields rather than inside IRC Server.".to_string(),
        ));
    }
    Ok(host.to_string())
}

fn nickname_problem(nick: &str) -> Option<String> {
    if nick.is_empty() {
        return Some("Nickname is empty.".to_string());
    }
    if nick.len() > IRC_NICKNAME_MAX_LENGTH {
        return Some(format!(
            "Nickname \"{nick}\" is longer than {IRC_NICKNAME_MAX_LENGTH} characters."
        ));
    }
    for (idx, ch) in nick.chars().enumerate() {
        let is_letter = ch.is_ascii_alphabetic();
        let is_special = IRC_NICK_SPECIALS.contains(ch);
        let is_later = ch.is_ascii_digit() || ch == '-';
        if !is_letter && !is_special && (idx == 0 || !is_later) {
            return Some(format!(
                "\"{nick}\" is not a valid IRC nickname. A nickname starts with a letter and holds only letters, digits, - and {IRC_NICK_SPECIALS}."
            ));
        }
    }
    None
}

fn channel_problem(channel: &str) -> Option<String> {
    if channel.is_empty() {
        return Some("Channel is empty.".to_string());
    }
    if !channel.starts_with(IRC_CHANNEL_PREFIXES) {
        return Some(format!(
            "\"{channel}\" is not a channel. A channel starts with #, such as #ops."
        ));
    }
    if channel.len() > IRC_CHANNEL_MAX_BYTES {
        return Some(format!(
            "Channel \"{channel}\" is longer than {IRC_CHANNEL_MAX_BYTES} bytes."
        ));
    }
    if channel.chars().count() < 2 {
        return Some(format!(
            "Channel \"{channel}\" has no name after its prefix."
        ));
    }
    if has_space_comma_or_control(channel) {
        return Some(format!(
            "Channel \"{channel}\" cannot hold spaces, commas, or control characters."
        ));
    }
    None
}

fn has_space_comma_or_control(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x20 || b == b',' || b == 0x7f)
}

fn has_cr_lf_nul(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn read_string_arg(args: &Map<String, Value>, key: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn read_optional_secret(args: &Map<String, Value>, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn read_bool_arg(args: &Map<String, Value>, key: &str) -> Option<bool> {
    match args.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Splits message text into IRC-safe lines capped at [`IRC_MAX_LINES`].
pub fn split_irc_message_lines(text: &str) -> Vec<String> {
    let cleaned = text.replace(['\r', '\0'], "");
    let mut lines: Vec<String> = Vec::new();
    let mut truncated = false;

    for raw_line in cleaned.split('\n') {
        let trimmed_end = raw_line.trim_end();
        if trimmed_end.is_empty() {
            continue;
        }
        let mut remaining = trimmed_end;
        while !remaining.is_empty() {
            if lines.len() >= IRC_MAX_LINES {
                truncated = true;
                break;
            }
            if remaining.len() <= IRC_MAX_LINE_BYTES {
                lines.push(remaining.to_string());
                break;
            }
            let mut cut = IRC_MAX_LINE_BYTES;
            while cut > 0 && !remaining.is_char_boundary(cut) {
                cut -= 1;
            }
            let split_at = remaining[..cut]
                .rfind(' ')
                .filter(|&pos| pos > cut / 2)
                .unwrap_or(cut);
            lines.push(remaining[..split_at].trim_end().to_string());
            remaining = remaining[split_at..].trim_start();
        }
        if truncated {
            break;
        }
    }

    if truncated {
        if let Some(last) = lines.last_mut() {
            let suffix = " ... (truncated)";
            if last.len() + suffix.len() > IRC_MAX_LINE_BYTES {
                let mut keep = IRC_MAX_LINE_BYTES.saturating_sub(suffix.len());
                while keep > 0 && !last.is_char_boundary(keep) {
                    keep -= 1;
                }
                last.truncate(keep);
            }
            last.push_str(suffix);
        }
    }

    lines
}

async fn resolve_and_validate_host(
    host: &str,
    port: u16,
    policy: &SsrfPolicy,
) -> Result<Vec<SocketAddr>, String> {
    let probe_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let probe_url = format!("https://{probe_host}:{port}/");

    if let Ok(ip) = host.parse::<IpAddr>() {
        policy
            .validate_url_and_ips(&probe_url, &[ip])
            .map_err(|e| format!("IRC server address blocked: {e}"))?;
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let lookup = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("Could not resolve IRC server {host}: {e}"))?;
    let addrs: Vec<SocketAddr> = lookup.collect();
    if addrs.is_empty() {
        return Err(format!("Could not resolve IRC server {host}."));
    }
    let ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).collect();
    policy
        .validate_url_and_ips(&probe_url, &ips)
        .map_err(|e| format!("IRC server {host} resolved to a blocked address: {e}"))?;
    Ok(addrs)
}

async fn connect_first_allowed(
    addrs: &[SocketAddr],
    deadline: tokio::time::Instant,
) -> Result<TcpStream, String> {
    let mut last_err = String::from("no addresses available");
    for addr in addrs {
        match tokio::time::timeout_at(deadline, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(err)) => last_err = err.to_string(),
            Err(_) => {
                return Err(format!("Timed out connecting to IRC server at {addr}."));
            }
        }
    }
    Err(format!("Failed to connect to IRC server: {last_err}"))
}

async fn send_irc_line<W: AsyncWrite + Unpin>(writer: &mut W, line: &str) -> Result<(), String> {
    writer
        .write_all(format!("{line}\r\n").as_bytes())
        .await
        .map_err(|e| format!("Failed sending IRC command: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("Failed flushing IRC socket: {e}"))
}

/// Reads a single IRC line bounded to [`MAX_IRC_INCOMING_LINE_BYTES`] bytes so a hostile or
/// non-IRC server streaming bytes without `\n` cannot exhaust memory.
async fn read_bounded_irc_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    buf: &mut String,
) -> Result<usize, String> {
    buf.clear();
    let limit = (MAX_IRC_INCOMING_LINE_BYTES as u64) + 1;
    let n = (&mut *reader)
        .take(limit)
        .read_line(buf)
        .await
        .map_err(|e| format!("{e}"))?;
    if n > MAX_IRC_INCOMING_LINE_BYTES {
        return Err(format!(
            "IRC server sent a line longer than {MAX_IRC_INCOMING_LINE_BYTES} bytes."
        ));
    }
    Ok(n)
}

/// Formats RFC 4616 SASL PLAIN credentials into 400-byte IRCv3 SASL 3.1 `AUTHENTICATE` lines,
/// appending `AUTHENTICATE +` whenever the base64 payload length is an exact multiple of 400.
fn sasl_authenticate_lines(username: &str, password: &str) -> Vec<String> {
    let raw = format!("{username}\0{username}\0{password}");
    let encoded = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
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

async fn run_irc_session(
    stream: Box<dyn IrcAsyncStream>,
    settings: &IrcSettings,
    lines: &[String],
) -> Result<usize, String> {
    let (read_half, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let mut buf = String::new();
    let mut current_nick = settings.nickname.clone();
    let mut nick_attempts: u8 = 0;

    if settings.sasl.is_some() {
        send_irc_line(&mut writer, "CAP REQ :sasl").await?;
    }
    if let Some(ref pass) = settings.server_password {
        send_irc_line(&mut writer, &format!("PASS :{pass}")).await?;
    }
    send_irc_line(&mut writer, &format!("NICK {current_nick}")).await?;
    send_irc_line(&mut writer, "USER oneuptime 0 * :OneUptime Workflow").await?;

    let mut sasl_done = settings.sasl.is_none();
    let mut registered = false;

    while !registered {
        let n = read_bounded_irc_line(&mut reader, &mut buf)
            .await
            .map_err(|e| format!("IRC server closed connection during registration: {e}"))?;
        if n == 0 {
            return Err("IRC server closed connection before registration completed.".to_string());
        }
        let line = buf.trim_end_matches(['\r', '\n']);
        let parsed = parse_irc_line(line);

        match parsed.command.as_str() {
            "PING" => {
                let token = parsed.params.last().map(String::as_str).unwrap_or("");
                send_irc_line(&mut writer, &format!("PONG :{token}")).await?;
            }
            "CAP" if !sasl_done => {
                let sub = parsed.params.get(1).map(String::as_str).unwrap_or("");
                if sub.eq_ignore_ascii_case("ACK") {
                    send_irc_line(&mut writer, "AUTHENTICATE PLAIN").await?;
                } else if sub.eq_ignore_ascii_case("NAK") {
                    return Err("IRC server does not support SASL authentication.".to_string());
                }
            }
            "AUTHENTICATE" if !sasl_done => {
                if parsed.params.first().map(String::as_str) == Some("+") {
                    if let Some((ref u, ref p)) = settings.sasl {
                        for auth_line in sasl_authenticate_lines(u, p) {
                            send_irc_line(&mut writer, &auth_line).await?;
                        }
                    }
                }
            }
            "903" => {
                sasl_done = true;
                send_irc_line(&mut writer, "CAP END").await?;
            }
            "904" | "905" | "906" | "907" => {
                return Err(format!(
                    "IRC SASL authentication failed ({}): {}",
                    parsed.command,
                    parsed
                        .params
                        .last()
                        .map(String::as_str)
                        .unwrap_or("rejected")
                ));
            }
            "433" | "436" => {
                nick_attempts = nick_attempts.saturating_add(1);
                if nick_attempts > 4 {
                    return Err(format!(
                        "IRC nickname {} is already in use.",
                        settings.nickname
                    ));
                }
                current_nick = format!(
                    "{}_{}",
                    &settings.nickname[..settings.nickname.len().min(IRC_NICKNAME_MAX_LENGTH - 3)],
                    nick_attempts
                );
                send_irc_line(&mut writer, &format!("NICK {current_nick}")).await?;
            }
            "001" => {
                registered = true;
            }
            "ERROR" => {
                return Err(format!(
                    "IRC server rejected connection: {}",
                    parsed.params.last().map(String::as_str).unwrap_or("error")
                ));
            }
            cmd if is_error_numeric(cmd) => {
                return Err(format!(
                    "IRC registration failed ({cmd}): {}",
                    parsed
                        .params
                        .last()
                        .map(String::as_str)
                        .unwrap_or("rejected")
                ));
            }
            _ => {}
        }
    }

    if settings.join_channel {
        let join_cmd = match settings.channel_key {
            Some(ref key) => format!("JOIN {} {}", settings.target, key),
            None => format!("JOIN {}", settings.target),
        };
        send_irc_line(&mut writer, &join_cmd).await?;

        let mut joined = false;
        while !joined {
            let n = read_bounded_irc_line(&mut reader, &mut buf)
                .await
                .map_err(|e| {
                    format!(
                        "IRC connection dropped while joining {}: {e}",
                        settings.target
                    )
                })?;
            if n == 0 {
                return Err(format!(
                    "IRC server closed connection while joining {}.",
                    settings.target
                ));
            }
            let parsed = parse_irc_line(buf.trim_end_matches(['\r', '\n']));
            match parsed.command.as_str() {
                "PING" => {
                    let token = parsed.params.last().map(String::as_str).unwrap_or("");
                    send_irc_line(&mut writer, &format!("PONG :{token}")).await?;
                }
                "JOIN" => {
                    joined = true;
                }
                "ERROR" => {
                    return Err(format!(
                        "IRC server closed connection: {}",
                        parsed.params.last().map(String::as_str).unwrap_or("error")
                    ));
                }
                cmd if is_error_numeric(cmd) => {
                    return Err(format!(
                        "Could not join {} ({cmd}): {}",
                        settings.target,
                        parsed
                            .params
                            .last()
                            .map(String::as_str)
                            .unwrap_or("refused")
                    ));
                }
                _ => {}
            }
        }
    }

    let mut sent = 0usize;
    for msg in lines {
        send_irc_line(&mut writer, &format!("PRIVMSG {} :{msg}", settings.target)).await?;
        sent += 1;
    }

    let _ = send_irc_line(&mut writer, "QUIT :OneUptime workflow finished").await;
    Ok(sent)
}

#[derive(Debug)]
struct ParsedIrcLine {
    command: String,
    params: Vec<String>,
}

fn parse_irc_line(mut line: &str) -> ParsedIrcLine {
    if line.starts_with('@') {
        if let Some(sp) = line.find(' ') {
            line = line[sp + 1..].trim_start();
        }
    }
    if line.starts_with(':') {
        if let Some(sp) = line.find(' ') {
            line = line[sp + 1..].trim_start();
        }
    }
    let (head, trailing) = match line.find(" :") {
        Some(pos) => (&line[..pos], Some(&line[pos + 2..])),
        None => (line, None),
    };
    let mut parts = head.split_whitespace();
    let command = parts.next().unwrap_or("").to_ascii_uppercase();
    let mut params: Vec<String> = parts.map(ToString::to_string).collect();
    if let Some(t) = trailing {
        params.push(t.to_string());
    }
    ParsedIrcLine { command, params }
}

fn is_error_numeric(cmd: &str) -> bool {
    cmd.len() == 3 && cmd.parse::<u16>().is_ok_and(|n| (400..=599).contains(&n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StepHarness;
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
    use rustls::pki_types::PrivateKeyDer;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    #[test]
    fn irc_settings_validate_channel_nick_and_sasl() {
        let bad_chan = json!({ "server": "irc.example.org", "channel": "ops", "text": "hi" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(parse_irc_settings(&bad_chan).is_err());

        let half_sasl = json!({
            "server": "irc.example.org",
            "channel": "#ops",
            "text": "hi",
            "sasl-username": "bot"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(parse_irc_settings(&half_sasl).is_err());

        let good = json!({
            "server": "irc.example.org",
            "channel": "#ops",
            "text": "alert fired",
            "disable-tls": true
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let parsed = parse_irc_settings(&good).ok();
        assert!(parsed.is_some());
        if let Some(p) = parsed {
            assert_eq!(p.port, 6667);
            assert!(!p.use_tls);
            assert_eq!(p.nickname, "OneUptime");
        }
    }

    #[test]
    fn split_irc_lines_caps_at_max_lines() {
        let text = (0..25)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let lines = split_irc_message_lines(&text);
        assert_eq!(lines.len(), IRC_MAX_LINES);
        assert!(lines.last().is_some_and(|l| l.contains("(truncated)")));
    }

    #[tokio::test]
    async fn irc_step_sends_lines_to_mock_tcp_server() -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();

        let server_task = tokio::spawn(async move {
            let mut received = Vec::new();
            if let Ok((stream, _)) = listener.accept().await {
                let (rh, mut wh) = tokio::io::split(stream);
                let mut reader = BufReader::new(rh);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                    received.push(trimmed.clone());
                    if trimmed.starts_with("USER ") {
                        let _ = wh.write_all(b"PING :hello\r\n").await;
                    } else if trimmed.starts_with("PONG ") {
                        let _ = wh.write_all(b":mock 001 OneUptime :Welcome\r\n").await;
                    } else if trimmed.starts_with("JOIN ") {
                        let _ = wh.write_all(b":OneUptime JOIN #ops\r\n").await;
                    } else if trimmed.starts_with("QUIT") {
                        break;
                    }
                    line.clear();
                }
            }
            received
        });

        let mut harness = StepHarness::new();
        let args = json!({
            "server": "127.0.0.1",
            "port": port,
            "disable-tls": true,
            "channel": "#ops",
            "text": "Line 1\nLine 2"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();

        let policy = SsrfPolicy {
            allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .collect(),
            ..SsrfPolicy::default()
        };
        let outcome = run_irc_send_message(&args, &policy, None, &mut harness.context()).await?;
        assert_eq!(outcome.execute_port, "success");
        assert_eq!(outcome.return_values["linesSent"], json!(2));

        let transcripts = server_task.await?;
        assert!(transcripts.iter().any(|l| l == "JOIN #ops"));
        assert!(transcripts.iter().any(|l| l == "PRIVMSG #ops :Line 1"));
        assert!(transcripts.iter().any(|l| l == "PRIVMSG #ops :Line 2"));
        Ok(())
    }

    #[test]
    fn sasl_authenticate_lines_chunks_at_400_bytes_and_terminates_exact_multiples(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Short payload: single chunk, no trailing "+".
        let short = sasl_authenticate_lines("bot", "secret");
        assert_eq!(short.len(), 1);
        assert!(short[0].starts_with("AUTHENTICATE "));
        assert_ne!(short[0], "AUTHENTICATE +");

        // Exact 300-byte raw payload => exact 400-byte base64 => 1 chunk of 400 + "AUTHENTICATE +".
        let u_exact = "tencharbot";
        let p_exact = "p".repeat(278); // 10 + 1 + 10 + 1 + 278 = 300 raw bytes -> 400 base64 chars
        let exact = sasl_authenticate_lines(u_exact, &p_exact);
        assert_eq!(exact.len(), 2);
        assert_eq!(exact[0].len(), "AUTHENTICATE ".len() + 400);
        assert_eq!(exact[1], "AUTHENTICATE +");
        let decoded_exact = base64::engine::general_purpose::STANDARD
            .decode(exact[0].trim_start_matches("AUTHENTICATE "))?;
        assert_eq!(
            String::from_utf8(decoded_exact)?,
            format!("{u_exact}\0{u_exact}\0{p_exact}")
        );

        // 300-byte password => >400 base64 bytes (not a multiple of 400) => 2 chunks, no "+".
        let u_long = "oneuptimebot";
        let p_long = "k".repeat(IRC_PASSWORD_MAX_BYTES);
        let chunked = sasl_authenticate_lines(u_long, &p_long);
        assert_eq!(chunked.len(), 2);
        assert_eq!(chunked[0].len(), "AUTHENTICATE ".len() + 400);
        assert!(chunked[1].len() < "AUTHENTICATE ".len() + 400);
        assert_ne!(chunked[1], "AUTHENTICATE +");
        let joined_b64: String = chunked
            .iter()
            .map(|line| line.trim_start_matches("AUTHENTICATE "))
            .collect();
        let decoded_long = base64::engine::general_purpose::STANDARD.decode(joined_b64)?;
        assert_eq!(
            String::from_utf8(decoded_long)?,
            format!("{u_long}\0{u_long}\0{p_long}")
        );
        Ok(())
    }

    fn build_test_tls_acceptor() -> Result<(TlsAcceptor, TrustRoots), Box<dyn std::error::Error>> {
        let mut ca_params = CertificateParams::new(Vec::<String>::new())?;
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "OneUptime IRC Test CA");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_issuer = CertifiedIssuer::self_signed(ca_params, KeyPair::generate()?)?;

        let leaf_key = KeyPair::generate()?;
        let leaf_cert = CertificateParams::new(vec!["127.0.0.1".to_string()])?
            .signed_by(&leaf_key, &ca_issuer)?;

        let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf_cert.der().clone()],
            PrivateKeyDer::try_from(leaf_key.serialize_der())?,
        )?;
        let roots = TrustRoots::web_pki().with_extra([ca_issuer.der().clone()]);
        Ok((TlsAcceptor::from(Arc::new(server_cfg)), roots))
    }

    #[tokio::test]
    async fn irc_tls_handshake_verifies_cert_and_completes_chunked_sasl_over_tokio_rustls(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (acceptor, trusted_roots) = build_test_tls_acceptor()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let policy = SsrfPolicy {
            allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .collect(),
            ..SsrfPolicy::default()
        };

        // 1. Default RustlsIrcTlsConnector rejects a server signed by an untrusted CA.
        let untrusted_acceptor = acceptor.clone();
        let reject_server = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ = untrusted_acceptor.accept(stream).await;
            }
        });
        let default_connector = RustlsIrcTlsConnector::new()?;
        let mut reject_harness = StepHarness::new();
        let base_args = json!({
            "server": "127.0.0.1",
            "port": port,
            "channel": "#ops",
            "text": "should fail verification"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let rejected = run_irc_send_message(
            &base_args,
            &policy,
            Some(&default_connector),
            &mut reject_harness.context(),
        )
        .await?;
        assert_eq!(rejected.execute_port, "error");
        let reject_err = rejected.return_values["error"].as_str().unwrap_or("");
        assert!(
            reject_err.contains("TLS handshake"),
            "expected TLS handshake error, got: {reject_err}"
        );
        reject_server.await?;

        // 2. Trusted CA succeeds with default TLS (disable-tls omitted) for BOTH a 300-byte
        //    password (multi-chunk) and an exact 400-byte base64 payload (trailing "+").
        let cases = [
            ("oneuptimebot", "k".repeat(IRC_PASSWORD_MAX_BYTES), false),
            ("tencharbot", "p".repeat(278), true),
        ];
        let trusted_connector = RustlsIrcTlsConnector::with_roots(&trusted_roots)?;

        for (user, pass, expect_terminator) in cases {
            let case_listener = TcpListener::bind("127.0.0.1:0").await?;
            let case_port = case_listener.local_addr()?.port();
            let case_acceptor = acceptor.clone();

            let server_task = tokio::spawn(async move {
                let mut auth_lines = Vec::new();
                let mut received = Vec::new();
                if let Ok((tcp, _)) = case_listener.accept().await {
                    if let Ok(tls) = case_acceptor.accept(tcp).await {
                        let (rh, mut wh) = tokio::io::split(tls);
                        let mut reader = BufReader::new(rh);
                        let mut line = String::new();
                        let mut collecting_sasl = false;
                        while let Ok(n) = reader.read_line(&mut line).await {
                            if n == 0 {
                                break;
                            }
                            let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                            received.push(trimmed.clone());
                            if trimmed == "CAP REQ :sasl" {
                                let _ = wh.write_all(b":mock CAP * ACK :sasl\r\n").await;
                            } else if trimmed == "AUTHENTICATE PLAIN" {
                                collecting_sasl = true;
                                let _ = wh.write_all(b"AUTHENTICATE +\r\n").await;
                            } else if collecting_sasl && trimmed.starts_with("AUTHENTICATE ") {
                                let payload = trimmed.trim_start_matches("AUTHENTICATE ");
                                auth_lines.push(payload.to_string());
                                if payload == "+" || payload.len() < SASL_CHUNK_LENGTH {
                                    collecting_sasl = false;
                                    let _ = wh
                                        .write_all(b":mock 903 OneUptime :SASL auth ok\r\n")
                                        .await;
                                }
                            } else if trimmed == "CAP END" {
                                let _ = wh.write_all(b":mock 001 OneUptime :Welcome\r\n").await;
                            } else if trimmed.starts_with("JOIN ") {
                                let _ = wh.write_all(b":OneUptime JOIN #ops\r\n").await;
                            } else if trimmed.starts_with("QUIT") {
                                break;
                            }
                            line.clear();
                        }
                    }
                }
                (auth_lines, received)
            });

            let mut harness = StepHarness::new();
            let args = json!({
                "server": "127.0.0.1",
                "port": case_port,
                "channel": "#ops",
                "sasl-username": user,
                "sasl-password": pass,
                "text": "TLS + chunked SASL ok"
            })
            .as_object()
            .cloned()
            .unwrap_or_default();

            let outcome = run_irc_send_message(
                &args,
                &policy,
                Some(&trusted_connector),
                &mut harness.context(),
            )
            .await?;
            assert_eq!(
                outcome.execute_port, "success",
                "case user={user} failed: {:?}",
                outcome.return_values
            );
            let (auth_lines, transcripts) = server_task.await?;
            assert_eq!(auth_lines.len(), 2, "expected 2 AUTHENTICATE frames");
            assert_eq!(auth_lines[0].len(), SASL_CHUNK_LENGTH);
            if expect_terminator {
                assert_eq!(auth_lines[1], "+");
            } else {
                assert_ne!(auth_lines[1], "+");
                assert!(auth_lines[1].len() < SASL_CHUNK_LENGTH);
            }
            let combined_b64: String = auth_lines
                .iter()
                .filter(|chunk| chunk.as_str() != "+")
                .cloned()
                .collect();
            let decoded = base64::engine::general_purpose::STANDARD.decode(combined_b64)?;
            assert_eq!(
                String::from_utf8(decoded)?,
                format!("{user}\0{user}\0{pass}")
            );
            assert!(transcripts
                .iter()
                .any(|l| l == "PRIVMSG #ops :TLS + chunked SASL ok"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn irc_step_rejects_incoming_line_exceeding_8_kib_without_newline(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let flood = vec![b'A'; MAX_IRC_INCOMING_LINE_BYTES * 2];
                let _ = stream.write_all(&flood).await;
                let _ = stream.flush().await;
                // Keep socket open briefly so client hits line cap rather than EOF.
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });

        let mut harness = StepHarness::new();
        let args = json!({
            "server": "127.0.0.1",
            "port": port,
            "disable-tls": true,
            "channel": "#ops",
            "text": "hello"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let policy = SsrfPolicy {
            allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .collect(),
            ..SsrfPolicy::default()
        };

        let outcome = run_irc_send_message(&args, &policy, None, &mut harness.context()).await?;
        assert_eq!(outcome.execute_port, "error");
        let err = outcome.return_values["error"].as_str().unwrap_or("");
        assert!(
            err.contains("longer than 8192 bytes"),
            "expected bounded line length error, got: {err}"
        );
        server_task.await?;
        Ok(())
    }
}

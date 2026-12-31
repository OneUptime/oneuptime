//! `irc-send-message-to-channel` workflow step.
//!
//! Validates IRC server, channel, nickname, keys, and passwords before connecting; applies the
//! SMTP/egress SSRF policy with DNS pinning; has [`crate::irc_session`] deliver the message over
//! plain TCP (or an injected [`IrcTlsConnector`] when TLS is enabled), and routes connection or
//! server errors to the `"error"` port.

use std::fmt::Debug;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ou_http_kit::{node_tls_config_with, CertificateCheck, ClientTls, SsrfPolicy, TrustRoots};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::egress_target::allowed_server_addresses;
use crate::irc_session::{deliver, Pace};
use crate::irc_text::has_visible_text;
use crate::js;
use crate::types::WorkflowError;

/// Default IRC nickname matching Node's `IRC_DEFAULT_NICKNAME`.
pub const IRC_DEFAULT_NICKNAME: &str = "OneUptime";
/// Default TLS port matching Node's `IRC_DEFAULT_TLS_PORT`.
pub const IRC_DEFAULT_TLS_PORT: u16 = 6697;
/// Default plaintext port matching Node's `IRC_DEFAULT_PLAIN_TEXT_PORT`.
pub const IRC_DEFAULT_PLAIN_TEXT_PORT: u16 = 6667;
/// Maximum step wall clock time (60s, matching `IRC_MAX_STEP_TIME_IN_MS`).
const IRC_MAX_STEP_TIME_MS: u64 = 60_000;
/// The step does not start with less time than this (5s, `IRC_MIN_STEP_TIME_IN_MS`).
const IRC_MIN_STEP_TIME_MS: u64 = 5_000;
/// Nor does it connect with less than this once the server is looked up
/// (2s, `IRC_MIN_CONVERSATION_TIME_IN_MS`).
const IRC_MIN_CONVERSATION_TIME: Duration = Duration::from_secs(2);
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
    ) -> io::Result<Box<dyn IrcAsyncStream>>;
}

/// Production [`IrcTlsConnector`] with the TLS of every other connection of the server's
/// (`ou-http-kit`).
///
/// Verifies server certificates against the public roots plus any configured extra CA bundle
/// (`NODE_EXTRA_CA_CERTS` by default, or explicit [`TrustRoots`] via [`Self::with_roots`]), and
/// offers no protocol of HTTP's.
#[derive(Debug, Clone)]
pub struct KitIrcTlsConnector {
    tls: ClientTls,
}

impl KitIrcTlsConnector {
    /// Builds a TLS connector trusting this process's configured roots (WebPKI roots plus
    /// any extra CAs named by `NODE_EXTRA_CA_CERTS`).
    pub fn new() -> Result<Self, String> {
        Self::with_roots(&TrustRoots::of_process())
    }

    /// Builds a TLS connector trusting the certificates in `roots`.
    pub fn with_roots(roots: &TrustRoots) -> Result<Self, String> {
        let tls = node_tls_config_with(CertificateCheck::Required, roots)?.offering(&[])?;
        Ok(Self { tls })
    }
}

#[async_trait]
impl IrcTlsConnector for KitIrcTlsConnector {
    async fn connect(
        &self,
        server_name: &str,
        tcp: TcpStream,
    ) -> io::Result<Box<dyn IrcAsyncStream>> {
        Ok(Box::new(self.tls.connect(server_name, tcp).await?))
    }
}

/// Validated settings for `irc-send-message-to-channel`.
#[derive(Clone, PartialEq, Eq)]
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
    /// The message as typed. The session cuts it into lines.
    pub text: String,
}

impl std::fmt::Debug for IrcSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IrcSettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("use_tls", &self.use_tls)
            .field("nickname", &self.nickname)
            .field("target", &self.target)
            .field("join_channel", &self.join_channel)
            .field(
                "channel_key",
                &self.channel_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "server_password",
                &self.server_password.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "sasl",
                &self.sasl.as_ref().map(|(user, _)| (user, "[REDACTED]")),
            )
            .field("text_len", &self.text.len())
            .finish()
    }
}

/// Runs `irc-send-message-to-channel`.
pub async fn run_irc_send_message(
    args: &Map<String, Value>,
    ssrf_policy: &SsrfPolicy,
    tls_connector: Option<&dyn IrcTlsConnector>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let settings = parse_irc_settings(args)?;
    match send(&settings, ssrf_policy, tls_connector, ctx).await {
        Ok(lines_sent) => Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "delivered": true, "linesSent": lines_sent }),
        )),
        Err(reason) => {
            ctx.logs.push(reason.clone());
            Ok(irc_error(reason))
        }
    }
}

/// Looks the server up and has the message delivered, in the time the workflow has left. Returns
/// the number of lines it was sent as.
async fn send(
    settings: &IrcSettings,
    ssrf_policy: &SsrfPolicy,
    tls_connector: Option<&dyn IrcTlsConnector>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<usize, String> {
    let no_time = "Not enough of the workflow's run time is left to send a message to IRC.";
    let started = Instant::now();
    let step_time_ms = ctx
        .remaining_workflow_ms
        .saturating_sub(WORKFLOW_TIME_MARGIN_MS)
        .min(IRC_MAX_STEP_TIME_MS);
    if step_time_ms < IRC_MIN_STEP_TIME_MS {
        return Err(no_time.to_string());
    }
    let server = (settings.host.as_str(), settings.port);
    let addresses =
        allowed_server_addresses("IRC server", server, ssrf_policy, ctx.dns_lookup.as_ref())
            .await?;
    let addresses: Vec<SocketAddr> = addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, settings.port))
        .collect();
    // The lookup can take seconds of the step's time.
    let time_left = Duration::from_millis(step_time_ms).saturating_sub(started.elapsed());
    if time_left < IRC_MIN_CONVERSATION_TIME {
        return Err(no_time.to_string());
    }
    let pace = Pace::default();
    deliver(
        settings,
        &addresses,
        tls_connector,
        time_left,
        pace,
        ctx.logs,
    )
    .await
}

fn irc_error(reason: String) -> ComponentRunOutcome {
    ComponentRunOutcome {
        return_values: json!({ "error": reason }).into(),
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

    let text = value_to_text(args.get("text"));
    if text.trim().is_empty() {
        return Err(WorkflowError::BadData(
            "Message Text is required for Send Message to IRC.".to_string(),
        ));
    }
    if !has_visible_text(&text) {
        return Err(WorkflowError::BadData(
            "Message Text has nothing to send: it is blank, or holds only characters IRC cannot carry."
                .to_string(),
        ));
    }

    let disable_tls = read_bool_arg(args, "disable-tls").unwrap_or(false);
    let use_tls = !disable_tls;

    let default_port = if use_tls {
        IRC_DEFAULT_TLS_PORT
    } else {
        IRC_DEFAULT_PLAIN_TEXT_PORT
    };
    let port = parse_port(args.get("port"), default_port)?;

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

pub(crate) fn nickname_problem(nick: &str) -> Option<String> {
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

/// Converts any resolved JSON setting value to text, matching Node's `SendMessageToChannel.getText`
/// (#21715): strings as-is, numbers and booleans via JavaScript string conversion, objects/arrays
/// as JSON, and missing/null as empty.
fn value_to_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n
            .as_f64()
            .map(js::number_to_string)
            .unwrap_or_else(|| n.to_string()),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Parses `port` as Node's `SendMessageToChannel.getPort` (`Number(text)` checked with
/// `Number.isInteger` in `1..=65535`), accepting forms such as `"6667.0"` and `"6.667e3"` (#21715).
fn parse_port(value: Option<&Value>, default_port: u16) -> Result<u16, WorkflowError> {
    let text = value_to_text(value);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(default_port);
    }
    let parsed = trimmed
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= 1.0 && *n <= f64::from(u16::MAX));
    match parsed {
        Some(port) => Ok(port as u16),
        None => Err(WorkflowError::BadData(
            "Port must be a number between 1 and 65535.".to_string(),
        )),
    }
}

fn read_string_arg(args: &Map<String, Value>, key: &str) -> String {
    value_to_text(args.get(key)).trim().to_string()
}

/// Reads an optional secret (server password, channel key, SASL credential) as Node's
/// `SendMessageToChannel.getSecret` does (#21715): coerces non-string scalars to text and strips
/// trailing `\r`/`\n` line breaks while keeping spaces intact.
fn read_optional_secret(args: &Map<String, Value>, key: &str) -> Option<String> {
    let secret = value_to_text(args.get(key));
    let trimmed = secret.trim_end_matches(['\r', '\n']);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn read_bool_arg(args: &Map<String, Value>, key: &str) -> Option<bool> {
    match args.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) if n.as_f64() == Some(1.0) => Some(true),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Some(false),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StepHarness;
    use base64::Engine as _;
    use ou_http_kit::testing::run_again;
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
    use rustls::pki_types::PrivateKeyDer;
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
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

        for (text, problem) in [
            (" \n\t", "Message Text is required for Send Message to IRC."),
            (
                "\n \t\n\u{1}\u{2}",
                "Message Text has nothing to send: it is blank, or holds only characters IRC cannot carry.",
            ),
        ] {
            let mut blank = good.clone();
            blank.insert("text".to_string(), json!(text));
            let refused = parse_irc_settings(&blank).err();
            assert_eq!(
                refused,
                Some(WorkflowError::BadData(problem.to_string())),
                "{text:?}"
            );
        }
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
                    } else if let Some(token) = trimmed.strip_prefix("PING ") {
                        let pong = format!(":mock PONG mock {token}\r\n");
                        let _ = wh.write_all(pong.as_bytes()).await;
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

    /// An IRC server's certificate has a check of its own, as with Node: it stays where the
    /// installation checks no other (#17957).
    #[tokio::test]
    async fn an_irc_server_s_certificate_is_always_checked(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const SETTING: &str = "NODE_TLS_REJECT_UNAUTHORIZED";
        if std::env::var_os(SETTING).is_none() {
            let test = "irc::tests::an_irc_server_s_certificate_is_always_checked";
            run_again(test, &[(SETTING, "0".into())], &[])
                .await
                .map_err(|error| error.to_string())?;
            return Ok(());
        }
        let (acceptor, _) = build_test_tls_acceptor()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ = acceptor.accept(stream).await;
            }
        });
        let stream = TcpStream::connect(address).await?;
        let connector = KitIrcTlsConnector::new()?;
        let connected = connector.connect("127.0.0.1", stream).await;
        let refused = connected.err().ok_or("it was taken")?.to_string();
        assert!(
            refused.contains("unable to verify the first certificate"),
            "{refused}"
        );
        Ok(())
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

        // 1. Default KitIrcTlsConnector rejects a server signed by an untrusted CA.
        let untrusted_acceptor = acceptor.clone();
        let reject_server = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ = untrusted_acceptor.accept(stream).await;
            }
        });
        let default_connector = KitIrcTlsConnector::new()?;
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
        assert_eq!(
            rejected.return_values["error"],
            json!(format!("The TLS certificate of the IRC server 127.0.0.1:{port} is not trusted: unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca. A self-hosted OneUptime can trust a private certificate authority: TRUSTED_CA_CERTIFICATES_FILE on Docker Compose, ssl.trustedCaBundle on Kubernetes."))
        );
        reject_server.await?;

        // 2. Trusted CA succeeds with default TLS (disable-tls omitted) for BOTH a 300-byte
        //    password (multi-chunk) and an exact 400-byte base64 payload (trailing "+").
        let cases = [
            ("oneuptimebot", "k".repeat(IRC_PASSWORD_MAX_BYTES), false),
            ("tencharbot", "p".repeat(278), true),
        ];
        let trusted_connector = KitIrcTlsConnector::with_roots(&trusted_roots)?;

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
                            if trimmed == "CAP LS 302" {
                                let _ = wh.write_all(b":mock CAP * LS :sasl=PLAIN\r\n").await;
                            } else if let Some(token) = trimmed.strip_prefix("PING ") {
                                let pong = format!(":mock PONG mock {token}\r\n");
                                let _ = wh.write_all(pong.as_bytes()).await;
                            } else if trimmed == "CAP REQ :sasl" {
                                let _ = wh.write_all(b":mock CAP * ACK :sasl\r\n").await;
                            } else if trimmed == "AUTHENTICATE PLAIN" {
                                collecting_sasl = true;
                                let _ = wh.write_all(b"AUTHENTICATE +\r\n").await;
                            } else if collecting_sasl && trimmed.starts_with("AUTHENTICATE ") {
                                let payload = trimmed.trim_start_matches("AUTHENTICATE ");
                                auth_lines.push(payload.to_string());
                                if payload == "+" || payload.len() < 400 {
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
            assert_eq!(auth_lines[0].len(), 400);
            if expect_terminator {
                assert_eq!(auth_lines[1], "+");
            } else {
                assert_ne!(auth_lines[1], "+");
                assert!(auth_lines[1].len() < 400);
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
    async fn irc_step_reads_no_line_longer_than_irc_allows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let flood = vec![b'A'; 16_384];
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
        assert_eq!(
            outcome.return_values["error"],
            json!(format!("The server at 127.0.0.1:{port} did not answer like an IRC server. Check IRC Server, Port and Disable TLS."))
        );
        server_task.await?;
        Ok(())
    }

    /// Regression test for #21715: numeric/boolean/object settings coerce to text like Node's
    /// `getText`, secrets strip trailing CR/LF while preserving trailing spaces, and scientific or
    /// decimal-integer ports are accepted.
    #[test]
    fn irc_settings_coerce_non_string_values_strip_secret_line_breaks_and_parse_js_ports(
    ) -> Result<(), WorkflowError> {
        let base = |patch: Value| -> Map<String, Value> {
            let mut map = json!({
                "server": "irc.example.org",
                "channel": "#ops",
                "text": "ok",
                "disable-tls": true,
            })
            .as_object()
            .cloned()
            .unwrap_or_default();
            if let Some(extra) = patch.as_object() {
                map.extend(extra.clone());
            }
            map
        };

        // Message text from number, boolean, object, array.
        for (raw, expected) in [
            (json!(5), "5"),
            (json!(true), "true"),
            (json!(false), "false"),
            (json!({"count": 2}), "{\"count\":2}"),
            (json!([1, "a"]), "[1,\"a\"]"),
        ] {
            let parsed = parse_irc_settings(&base(json!({ "text": raw })))?;
            assert_eq!(parsed.text, expected, "text={raw}");
        }

        // Secrets strip trailing CR/LF, preserve trailing spaces, and accept numbers.
        let with_secrets = parse_irc_settings(&base(json!({
            "server-password": "pw\r\n",
            "channel-key": "kk\n",
            "sasl-username": "u\n",
            "sasl-password": "right \r\n",
        })))?;
        assert_eq!(with_secrets.server_password.as_deref(), Some("pw"));
        assert_eq!(with_secrets.channel_key.as_deref(), Some("kk"));
        assert_eq!(
            with_secrets.sasl,
            Some(("u".to_string(), "right ".to_string()))
        );

        let numeric_secrets = parse_irc_settings(&base(json!({
            "server-password": 123,
            "channel-key": 456,
            "sasl-username": 5,
            "sasl-password": 99,
        })))?;
        assert_eq!(numeric_secrets.server_password.as_deref(), Some("123"));
        assert_eq!(numeric_secrets.channel_key.as_deref(), Some("456"));
        assert_eq!(
            numeric_secrets.sasl,
            Some(("5".to_string(), "99".to_string()))
        );

        // Embedded newlines inside a password are still refused.
        assert!(parse_irc_settings(&base(json!({ "server-password": "a\nb" }))).is_err());

        // A numeric nickname is read as text (and rejected as an invalid IRC nick) instead of
        // silently falling back to the default nickname.
        let numeric_nick = parse_irc_settings(&base(json!({ "nickname": 5 })));
        assert!(numeric_nick.is_err(), "expected invalid nick refusal for 5");

        // Port accepts decimal-integer and scientific forms (matching Node's Number(text)).
        for (raw, expected) in [
            (json!("6667.0"), 6667),
            (json!("6.667e3"), 6667),
            (json!(6697.0), 6697),
            (json!(" 6667 "), 6667),
        ] {
            let parsed = parse_irc_settings(&base(json!({ "port": raw })))?;
            assert_eq!(parsed.port, expected, "port={raw}");
        }
        for bad_port in [
            json!("6667.5"),
            json!("0"),
            json!("70000"),
            json!(true),
            json!("NaN"),
            json!("Infinity"),
        ] {
            assert!(
                parse_irc_settings(&base(json!({ "port": bad_port }))).is_err(),
                "expected bad port refusal for {bad_port}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn irc_step_sends_numeric_message_and_trailing_newline_secrets_over_tcp(
    ) -> Result<(), Box<dyn std::error::Error>> {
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
                        let _ = wh.write_all(b":mock 001 OneUptime :Welcome\r\n").await;
                    } else if trimmed.starts_with("JOIN ") {
                        let _ = wh.write_all(b":OneUptime JOIN #ops\r\n").await;
                    } else if let Some(token) = trimmed.strip_prefix("PING ") {
                        let pong = format!(":mock PONG mock {token}\r\n");
                        let _ = wh.write_all(pong.as_bytes()).await;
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
            "port": format!("{port}.0"),
            "disable-tls": 1,
            "channel": "#ops",
            "channel-key": "kk\n",
            "server-password": 123,
            "text": 5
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
        assert_eq!(outcome.execute_port, "success", "{outcome:?}");
        assert_eq!(outcome.return_values["linesSent"], json!(1));

        let transcripts = server_task.await?;
        assert!(
            transcripts.iter().any(|l| l == "PASS 123"),
            "{transcripts:?}"
        );
        assert!(
            transcripts.iter().any(|l| l == "JOIN #ops kk"),
            "{transcripts:?}"
        );
        assert!(
            transcripts.iter().any(|l| l == "PRIVMSG #ops :5"),
            "{transcripts:?}"
        );

        // R5-EGRESS-005: IrcSettings Debug output redacts credentials.
        let secret_settings = IrcSettings {
            host: "irc.example.org".to_string(),
            port: 6697,
            use_tls: true,
            nickname: "OneUptime".to_string(),
            target: "#ops".to_string(),
            join_channel: true,
            channel_key: Some("SUPER_SECRET_CHAN_KEY".to_string()),
            server_password: Some("SUPER_SECRET_SERVER_PW".to_string()),
            sasl: Some(("botuser".to_string(), "SUPER_SECRET_SASL_PW".to_string())),
            text: "hello".to_string(),
        };
        let debug_text = format!("{secret_settings:?}");
        for leaked in [
            "SUPER_SECRET_CHAN_KEY",
            "SUPER_SECRET_SERVER_PW",
            "SUPER_SECRET_SASL_PW",
        ] {
            assert!(!debug_text.contains(leaked), "{debug_text}");
        }
        assert!(debug_text.contains("[REDACTED]"), "{debug_text}");
        Ok(())
    }
}

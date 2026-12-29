//! The RFC 3261 REGISTER client (`SipRegistrar.ts`), over UDP, TCP and TLS.
//!
//! It keeps a trunk registered with a PBX (Wazo Platform, Asterisk / FreePBX,
//! 3CX, Cisco CUCM, FreeSWITCH):
//!   - answering MD5 and SHA-256 Digest challenges (401 / 407);
//!   - with one Call-ID and a CSeq that only counts up;
//!   - for the time the PBX grants (`Expires`, `Contact;expires=`), and the
//!     longer one a 423 Interval Too Brief asks for;
//!   - refreshed before it runs out, retried with a capped exponential backoff;
//!   - and removed with `Expires: 0` when the gateway stops.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::Serialize;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::client::{random_branch, random_tag};
use crate::digest::{
    build_sip_digest_authorization, parse_sip_digest_challenge, DigestAnswerInput,
};
use crate::js;
use crate::sip_message::{serialize_sip_request, SipMessage};
use crate::transport::{open_sip_transport, Heard, SipEndpointConfig, SipTransport, To};
use crate::GatewayError;

/// The longest wait between two tries, unless it is set. A try may take ten seconds, and the
/// gateway is to be registered again within a minute of the PBX's return.
const LONGEST_WAIT_MS: f64 = 30_000.0;

/// Where a registration stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SipRegistrationState {
    #[serde(rename = "disabled")]
    Disabled,
    #[serde(rename = "registering")]
    Registering,
    #[serde(rename = "registered")]
    Registered,
    #[serde(rename = "failed")]
    Failed,
}

/// What `/healthz` and `/test` say of the registration (`SipRegistrationStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SipRegistrationStatus {
    pub state: SipRegistrationState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_registered_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_seconds: Option<u64>,
    pub consecutive_failures: u64,
    pub degraded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact_uri: Option<String>,
}

impl SipRegistrationStatus {
    /// The status when registration is not on.
    pub fn disabled() -> Self {
        Self {
            state: SipRegistrationState::Disabled,
            last_registered_at: None,
            expires_at: None,
            expires_seconds: None,
            consecutive_failures: 0,
            degraded: false,
            last_error: None,
            contact_uri: None,
        }
    }
}

/// How a registrar is made (`SipRegistrarConfig`); unset numbers take the
/// Node.js gateway's defaults, but for the longest wait between two tries.
#[derive(Debug, Clone, Default)]
pub struct SipRegistrarConfig {
    pub sip: SipEndpointConfig,
    pub auth_username: Option<String>,
    pub expires_seconds: Option<f64>,
    pub contact_host: Option<String>,
    pub contact_port: Option<u16>,
    pub request_timeout_ms: Option<f64>,
    pub initial_backoff_ms: Option<f64>,
    pub max_backoff_ms: Option<f64>,
    pub refresh_ratio: Option<f64>,
    pub jitter_ratio: Option<f64>,
    pub degraded_failure_threshold: Option<f64>,
}

/// The expiry a 2xx grants (`extractGrantedExpires`, RFC 3261 §10.2.4): the positive
/// `;expires=` of the `Contact` whose address matches `own_contact_uri` (when provided),
/// else a positive `Expires` header, else `requested_expires`, capped at `requested_expires`
/// so another device's longer binding never delays our own refresh (#21652).
pub fn extract_granted_expires(
    msg: &SipMessage,
    own_contact_uri: Option<&str>,
    requested_expires: u64,
) -> u64 {
    let own_key = own_contact_uri.and_then(parse_contact_key);
    for header_val in msg.header_values("contact") {
        for entry in split_contacts(header_val) {
            if let Some(expected) = own_key.as_ref() {
                let Some(entry_key) = contact_uri_of(entry).and_then(parse_contact_key) else {
                    continue;
                };
                if &entry_key != expected {
                    continue;
                }
                if let Some(value) = contact_header_params(entry)
                    .and_then(contact_expires)
                    .and_then(positive_int)
                {
                    return value.min(requested_expires);
                }
                break;
            } else if let Some(value) = contact_expires(entry).and_then(positive_int) {
                return value.min(requested_expires);
            }
        }
    }
    msg.header("expires")
        .and_then(positive_int)
        .unwrap_or(requested_expires)
        .min(requested_expires)
}

/// Splits a comma-separated SIP `Contact` header value into individual contact entries,
/// ignoring commas inside angle brackets `<...>` or quoted strings `"..."`.
fn split_contacts(header: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    let mut angle_depth = 0usize;
    for (idx, ch) in header.char_indices() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
            continue;
        }
        match ch {
            '"' => in_quotes = true,
            '<' => angle_depth += 1,
            '>' => angle_depth = angle_depth.saturating_sub(1),
            ',' if angle_depth == 0 => {
                let piece = header[start..idx].trim();
                if !piece.is_empty() {
                    entries.push(piece);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = header[start..].trim();
    if !tail.is_empty() {
        entries.push(tail);
    }
    entries
}

/// Extracts the SIP URI from one Contact header entry (`"Name" <sip:...>;expires=60` or bare
/// `sip:...;expires=60`).
fn contact_uri_of(entry: &str) -> Option<&str> {
    if let (Some(open), Some(close)) = (entry.find('<'), entry.find('>')) {
        if open < close {
            let uri = entry[open + 1..close].trim();
            return (!uri.is_empty()).then_some(uri);
        }
    }
    let bare = entry.trim();
    if bare.is_empty() || bare == "*" {
        return None;
    }
    // Without angle brackets, URI params and header params share `;`: take up to the first `;`
    // or whitespace only for the host part, keeping `;transport=...` if present in the whole entry.
    Some(bare)
}

/// Returns the parameter portion of one Contact entry where `;expires=` lives.
fn contact_header_params(entry: &str) -> Option<&str> {
    if let Some(close) = entry.find('>') {
        return Some(&entry[close + 1..]);
    }
    Some(entry)
}

/// Normalized comparison key for matching our registered Contact URI against a 2xx Contact
/// entry per RFC 3261 §19.1.4 `(scheme, user, host, port, transport)`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ContactKey {
    scheme: String,
    user: String,
    host: String,
    port: u16,
    transport: String,
}

fn parse_contact_key(uri: &str) -> Option<ContactKey> {
    let trimmed = uri.trim();
    let (scheme_raw, rest) = trimmed.split_once(':')?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "sip" && scheme != "sips" {
        return None;
    }
    let without_headers = rest.split('?').next().unwrap_or(rest);
    let mut parts = without_headers.split(';');
    let authority = parts.next()?.trim();
    let (user, hostport) = match authority.rsplit_once('@') {
        Some((user, hp)) => (user.to_string(), hp.trim()),
        None => (String::new(), authority),
    };
    if hostport.is_empty() {
        return None;
    }
    let default_port = if scheme == "sips" { 5061 } else { 5060 };
    let (host, port) = if let Some(after_bracket) = hostport.strip_prefix('[') {
        let end = after_bracket.find(']')?;
        let host = format!("[{}]", after_bracket[..end].to_ascii_lowercase());
        let tail = &after_bracket[end + 1..];
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse::<u16>().ok()?,
            None if tail.is_empty() => default_port,
            None => return None,
        };
        (host, port)
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        let port = p.parse::<u16>().ok()?;
        (h.to_ascii_lowercase(), port)
    } else {
        (hostport.to_ascii_lowercase(), default_port)
    };
    let mut transport = if scheme == "sips" {
        "tls".to_string()
    } else {
        "udp".to_string()
    };
    for param in parts {
        if let Some((k, v)) = param.split_once('=') {
            if k.trim().eq_ignore_ascii_case("transport") {
                let val = v.trim().to_ascii_lowercase();
                if !val.is_empty() {
                    transport = val;
                }
            }
        }
    }
    Some(ContactKey {
        scheme,
        user,
        host,
        port,
        transport,
    })
}

/// The digits of the first `;expires=` (any case, spaces allowed) in a
/// Contact value, as `/;\s*expires\s*=\s*(\d+)/i` finds them.
fn contact_expires(contact: &str) -> Option<&str> {
    for (index, _) in contact.match_indices(';') {
        let rest = &contact[index + 1..];
        let after = rest.trim_start_matches(ou_config::js::is_whitespace);
        let Some(name) = after.get(..7) else {
            continue;
        };
        if !name.eq_ignore_ascii_case("expires") {
            continue;
        }
        let after_name = after[7..].trim_start_matches(ou_config::js::is_whitespace);
        let Some(value) = after_name.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start_matches(ou_config::js::is_whitespace);
        let end = value
            .bytes()
            .position(|byte| !byte.is_ascii_digit())
            .unwrap_or(value.len());
        if end > 0 {
            return Some(&value[..end]);
        }
    }
    None
}

/// `parseInt(raw.trim(), 10)` when it is positive (`parsePositiveInt`).
fn positive_int(raw: &str) -> Option<u64> {
    let value = js::parse_int(ou_config::js::trim(raw));
    if value.is_finite() && value > 0.0 {
        // Positive and finite.
        Some(value as u64)
    } else {
        None
    }
}

struct RegistrarState {
    cseq: u64,
    effective_expires_seconds: u64,
    state: SipRegistrationState,
    last_registered_at: Option<String>,
    expires_at: Option<String>,
    granted_expires_seconds: Option<u64>,
    consecutive_failures: u64,
    last_error: Option<String>,
    contact_uri: Option<String>,
    stopped: bool,
    started: bool,
    timer: Option<JoinHandle<()>>,
    inflight: usize,
}

struct RegistrarInner {
    config: SipRegistrarConfig,
    domain: String,
    aor_user: String,
    auth_username: String,
    request_timeout_ms: f64,
    initial_backoff_ms: f64,
    max_backoff_ms: f64,
    refresh_ratio: f64,
    jitter_ratio: f64,
    degraded_failure_threshold: f64,
    call_id: String,
    from_tag: String,
    state: Mutex<RegistrarState>,
    settled: Notify,
}

impl RegistrarInner {
    /// The wait after that many failures in a row.
    fn wait_ms_after(&self, failures: u64) -> f64 {
        let exponent = i32::try_from(failures.saturating_sub(1)).unwrap_or(i32::MAX);
        let doubled = self.initial_backoff_ms * 2_f64.powi(exponent);
        js::min(self.max_backoff_ms, doubled)
    }
}

/// The registration of the gateway's trunk with its PBX (`SipRegistrar`).
#[derive(Clone)]
pub struct SipRegistrar {
    inner: Arc<RegistrarInner>,
}

impl std::fmt::Debug for SipRegistrar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SipRegistrar")
            .field("call_id", &self.inner.call_id)
            .field("status", &self.status())
            .finish()
    }
}

fn now_iso(offset_ms: u64) -> String {
    let at = Utc::now()
        + chrono::Duration::milliseconds(i64::try_from(offset_ms).unwrap_or(i64::MAX / 2));
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl SipRegistrar {
    pub fn new(config: SipRegistrarConfig) -> Self {
        let domain = ou_config::js::trim(config.sip.domain_or_host()).to_string();
        let aor_source = [
            config.sip.username.as_deref(),
            config.sip.from_number.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
        .unwrap_or("oneuptime");
        let aor_user: String = ou_config::js::trim(aor_source)
            .chars()
            .filter(|ch| !ou_config::js::is_whitespace(*ch))
            .collect();
        let auth_username = ou_config::js::trim(
            [
                config.auth_username.as_deref(),
                config.sip.username.as_deref(),
            ]
            .into_iter()
            .flatten()
            .find(|value| !value.is_empty())
            .unwrap_or(&aor_user),
        )
        .to_string();
        let expires = js::max(1.0, config.expires_seconds.unwrap_or(300.0).floor());
        let request_timeout_ms = js::max(200.0, config.request_timeout_ms.unwrap_or(5000.0));
        let initial_backoff_ms = js::max(50.0, config.initial_backoff_ms.unwrap_or(2000.0));
        let max_backoff_ms = js::max(
            initial_backoff_ms,
            config.max_backoff_ms.unwrap_or(LONGEST_WAIT_MS),
        );
        let refresh_ratio = js::min(0.95, js::max(0.1, config.refresh_ratio.unwrap_or(0.8)));
        let jitter_ratio = js::min(0.25, js::max(0.0, config.jitter_ratio.unwrap_or(0.05)));
        let degraded_failure_threshold =
            js::max(1.0, config.degraded_failure_threshold.unwrap_or(3.0));

        let call_id_host = [
            config.contact_host.as_deref(),
            config.sip.local_ip.as_deref(),
            Some(domain.as_str()),
        ]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
        .unwrap_or("oneuptime")
        .to_string();

        Self {
            inner: Arc::new(RegistrarInner {
                call_id: format!("{}@{call_id_host}", Uuid::new_v4()),
                from_tag: random_tag(),
                domain,
                aor_user,
                auth_username,
                request_timeout_ms,
                initial_backoff_ms,
                max_backoff_ms,
                refresh_ratio,
                jitter_ratio,
                degraded_failure_threshold,
                state: Mutex::new(RegistrarState {
                    cseq: 0,
                    effective_expires_seconds: if expires.is_finite() {
                        // At least 1, finite.
                        expires as u64
                    } else {
                        300
                    },
                    state: SipRegistrationState::Registering,
                    last_registered_at: None,
                    expires_at: None,
                    granted_expires_seconds: None,
                    consecutive_failures: 0,
                    last_error: None,
                    contact_uri: None,
                    stopped: false,
                    started: false,
                    timer: None,
                    inflight: 0,
                }),
                settled: Notify::new(),
                config,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, RegistrarState> {
        match self.inner.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Where the registration stands (`getStatus`).
    pub fn status(&self) -> SipRegistrationStatus {
        let st = self.lock();
        SipRegistrationStatus {
            state: st.state,
            last_registered_at: st.last_registered_at.clone(),
            expires_at: st.expires_at.clone(),
            expires_seconds: st.granted_expires_seconds,
            consecutive_failures: st.consecutive_failures,
            degraded: st.state == SipRegistrationState::Failed
                && st.consecutive_failures as f64 >= self.inner.degraded_failure_threshold,
            last_error: st.last_error.clone(),
            contact_uri: st.contact_uri.clone(),
        }
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn call_id(&self) -> &str {
        &self.inner.call_id
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn last_cseq(&self) -> u64 {
        self.lock().cseq
    }

    /// Registers, and keeps registering (`start`); whether the first worked.
    pub async fn start(&self) -> bool {
        {
            let mut st = self.lock();
            if st.started {
                return st.state == SipRegistrationState::Registered;
            }
            st.started = true;
            st.stopped = false;
            st.state = SipRegistrationState::Registering;
        }
        self.register_once().await
    }

    /// Stops refreshing, waits for a registration under way, and removes the
    /// registration with `Expires: 0` if there was one (`stop`).
    pub async fn stop(&self) {
        {
            let mut st = self.lock();
            st.stopped = true;
            if let Some(timer) = st.timer.take() {
                timer.abort();
            }
        }
        loop {
            let settled = self.inner.settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if self.lock().inflight == 0 {
                break;
            }
            settled.await;
        }
        let registered = {
            let st = self.lock();
            st.started && st.last_registered_at.is_some()
        };
        if registered {
            let timeout = js::min(3000.0, self.inner.request_timeout_ms);
            // Best effort: the gateway stops either way.
            let _ = self.perform_register_transaction(0, timeout).await;
        }
    }

    fn sanitize_error(&self, error: &GatewayError) -> String {
        let message = error.to_string();
        match self.inner.config.sip.password.as_deref() {
            Some(password) if !password.is_empty() => {
                message.split(password).collect::<Vec<_>>().join("***")
            }
            _ => message,
        }
    }

    fn schedule_next(&self, delay_ms: f64) {
        let mut st = self.lock();
        if st.stopped {
            return;
        }
        if let Some(timer) = st.timer.take() {
            timer.abort();
        }
        let bounded = js::max(25.0, js::round(delay_ms));
        let delay = if bounded.is_finite() {
            // At least 25 and finite.
            Duration::from_millis(bounded as u64)
        } else {
            Duration::from_millis(25)
        };
        let registrar = self.clone();
        st.timer = Some(tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            {
                let mut st = registrar.lock();
                // This task is the timer: taking it out keeps a stop from cancelling the attempt.
                st.timer = None;
                if st.stopped {
                    return;
                }
            }
            registrar.register_once().await;
        }));
    }

    /// One registration, then the refresh or the retry it calls for
    /// (`registerOnce`); whether it worked.
    pub async fn register_once(&self) -> bool {
        let expires = {
            let mut st = self.lock();
            if st.stopped {
                return false;
            }
            st.inflight += 1;
            st.effective_expires_seconds
        };

        let outcome = self
            .perform_register_transaction(expires, self.inner.request_timeout_ms)
            .await;

        let ok = match outcome {
            Ok(granted) => {
                {
                    let mut st = self.lock();
                    st.state = SipRegistrationState::Registered;
                    st.consecutive_failures = 0;
                    st.last_error = None;
                    st.granted_expires_seconds = Some(granted);
                    st.last_registered_at = Some(now_iso(0));
                    st.expires_at = Some(now_iso(granted.saturating_mul(1000)));
                }
                let base_refresh_ms = granted as f64 * 1000.0 * self.inner.refresh_ratio;
                let jitter_factor = if self.inner.jitter_ratio > 0.0 {
                    1.0 - self.inner.jitter_ratio * rand::random::<f64>()
                } else {
                    1.0
                };
                self.schedule_next(base_refresh_ms * jitter_factor);
                true
            }
            Err(error) => {
                let failures = {
                    let mut st = self.lock();
                    st.consecutive_failures += 1;
                    st.state = SipRegistrationState::Failed;
                    st.last_error = Some(self.sanitize_error(&error));
                    st.consecutive_failures
                };
                self.schedule_next(self.inner.wait_ms_after(failures));
                false
            }
        };

        self.lock().inflight -= 1;
        self.inner.settled.notify_waiters();
        ok
    }

    /// One REGISTER transaction (`performRegisterTransaction`), answering a
    /// 423 and a Digest challenge once each; the expiry granted.
    async fn perform_register_transaction(
        &self,
        expires_seconds: u64,
        timeout_ms: f64,
    ) -> Result<u64, GatewayError> {
        let timeout = js::timer_delay_ms(timeout_ms);
        let transport = open_sip_transport(&self.inner.config.sip, timeout).await?;
        let result = self
            .register_over(&transport, expires_seconds, Duration::from_millis(timeout))
            .await;
        transport.close();
        result
    }

    async fn register_over(
        &self,
        transport: &SipTransport,
        expires_seconds: u64,
        timeout: Duration,
    ) -> Result<u64, GatewayError> {
        let config = &self.inner.config;
        let contact_host = ou_config::js::trim(
            [
                config.contact_host.as_deref(),
                config.sip.local_ip.as_deref(),
            ]
            .into_iter()
            .flatten()
            .find(|value| !value.is_empty())
            .unwrap_or(&transport.local_address),
        )
        .to_string();
        let contact_port = config
            .contact_port
            .filter(|port| *port != 0)
            .unwrap_or(transport.local_port);
        let contact_uri = format!(
            "sip:{}@{contact_host}:{contact_port};transport={}",
            self.inner.aor_user,
            config.sip.transport.param()
        );
        self.lock().contact_uri = Some(contact_uri.clone());

        let request_uri = format!("sip:{}", self.inner.domain);
        let aor_uri = format!("sip:{}@{}", self.inner.aor_user, self.inner.domain);
        let from = format!("<{aor_uri}>;tag={}", self.inner.from_tag);
        let to = format!("<{aor_uri}>");
        let contact = format!("<{contact_uri}>");

        let mut current_expires = expires_seconds;
        let mut auth: Option<(&str, String)> = None;
        let mut auth_retried = false;
        let mut interval_retried = false;

        // The first REGISTER, a 423 retry and a Digest retry: four at most.
        for _ in 0..4 {
            let current_cseq = {
                let mut st = self.lock();
                st.cseq += 1;
                st.cseq
            };
            let via = format!(
                "SIP/2.0/{} {contact_host}:{};branch={};rport",
                transport.transport_name,
                transport.local_port,
                random_branch()
            );
            let cseq = format!("{current_cseq} REGISTER");
            let expires = current_expires.to_string();
            let mut headers: Vec<(&str, &str)> = vec![
                ("Via", &via),
                ("Max-Forwards", "70"),
                ("From", &from),
                ("To", &to),
                ("Call-ID", &self.inner.call_id),
                ("CSeq", &cseq),
                ("Contact", &contact),
                ("Expires", &expires),
                ("User-Agent", "OneUptime-SipVoiceGateway/1.0"),
            ];
            if let Some((name, value)) = auth.as_ref() {
                headers.push((name, value));
            }
            let request = serialize_sip_request("REGISTER", &request_uri, &headers, None);
            let response = self
                .send_and_await_final_response(transport, &request, current_cseq, timeout)
                .await?;
            let code = response.code();

            if (200..300).contains(&code) {
                if current_expires == 0 {
                    return Ok(0);
                }
                return Ok(extract_granted_expires(
                    &response,
                    Some(&contact_uri),
                    current_expires,
                ));
            }

            if code == 423 && current_expires > 0 && !interval_retried {
                interval_retried = true;
                let Some(min_expires) = response.header("min-expires").and_then(positive_int)
                else {
                    return Err(GatewayError::Message(
                        "SIP REGISTER rejected with 423 Interval Too Brief without Min-Expires header."
                            .to_string(),
                    ));
                };
                current_expires = current_expires.max(min_expires);
                self.lock().effective_expires_seconds = current_expires;
                continue;
            }

            if (code == 401 || code == 407) && !auth_retried {
                auth_retried = true;
                let challenge_raw = if code == 407 {
                    response.header("proxy-authenticate")
                } else {
                    response.header("www-authenticate")
                }
                .filter(|raw| !raw.is_empty());
                let Some(challenge_raw) = challenge_raw else {
                    return Err(GatewayError::Message(format!(
                        "SIP REGISTER received {code} without authentication challenge header."
                    )));
                };
                let Some(password) = config.sip.password.as_deref().filter(|p| !p.is_empty())
                else {
                    return Err(GatewayError::Message(format!(
                        "SIP REGISTER received {code} Digest challenge, but SIP password is not configured."
                    )));
                };
                let challenge = parse_sip_digest_challenge(challenge_raw)?;
                let name = if code == 407 {
                    "Proxy-Authorization"
                } else {
                    "Authorization"
                };
                auth = Some((
                    name,
                    build_sip_digest_authorization(&DigestAnswerInput {
                        challenge: &challenge,
                        username: &self.inner.auth_username,
                        password,
                        method: "REGISTER",
                        uri: &request_uri,
                        nc: None,
                        cnonce: None,
                    }),
                ));
                continue;
            }

            let reason = response.reason_phrase.as_deref().unwrap_or_default();
            return Err(GatewayError::Message(js::trim_string(&format!(
                "SIP REGISTER failed with {code} {reason}"
            ))));
        }

        Err(GatewayError::Message(
            "SIP REGISTER exceeded maximum challenge retries.".to_string(),
        ))
    }

    /// Sends a REGISTER and waits for its final response
    /// (`sendAndAwaitFinalResponse`): one of this Call-ID (or naming none),
    /// with this CSeq (or naming none).
    async fn send_and_await_final_response(
        &self,
        transport: &SipTransport,
        request: &[u8],
        expected_cseq: u64,
        timeout: Duration,
    ) -> Result<Arc<Heard>, GatewayError> {
        let call_id = self.inner.call_id.as_str();
        let is_answer = |msg: &SipMessage| {
            if !msg.is_response {
                return false;
            }
            if let Some(id) = msg.header("call-id").filter(|id| !id.is_empty()) {
                if ou_config::js::trim(id) != call_id {
                    return false;
                }
            }
            if let Some(cseq) = msg.header("cseq").filter(|cseq| !cseq.is_empty()) {
                let first = ou_config::js::trim(cseq)
                    .split(ou_config::js::is_whitespace)
                    .next()
                    .unwrap_or("0");
                let seq = js::parse_int(if first.is_empty() { "0" } else { first });
                if seq != expected_cseq as f64 {
                    return false;
                }
            }
            !(100..200).contains(&msg.code())
        };
        transport
            .ask(
                To::System,
                request,
                &self.inner.config.sip.timers,
                timeout,
                is_answer,
            )
            .await?
            .ok_or_else(|| {
                GatewayError::Message(format!(
                    "SIP REGISTER timed out after {}ms.",
                    timeout.as_millis()
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::SipTransportKind;

    #[test]
    fn granted_expiries() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(contact_expires("<sip:a@b>;expires=120"), Some("120"));
        assert_eq!(contact_expires("<sip:a@b>; EXPIRES = 60;q=1"), Some("60"));
        assert_eq!(contact_expires("<sip:a@b>;expires="), None);
        assert_eq!(positive_int("120abc"), Some(120));
        assert_eq!(positive_int("0"), None);
        assert_eq!(positive_int("-5"), None);
        assert_eq!(positive_int(""), None);

        // Another device's longer binding listed first must not override our own Contact (#21652).
        let own = "sip:1001@127.0.0.1:5060;transport=udp";
        let two_headers = crate::sip_message::parse_sip_message(
            b"SIP/2.0 200 OK\r\n\
              Contact: <sip:1001@10.9.9.9:5060>;expires=3600\r\n\
              Contact: <sip:1001@127.0.0.1:5060;transport=udp>;expires=180\r\n\
              Content-Length: 0\r\n\r\n",
        )?;
        assert_eq!(extract_granted_expires(&two_headers, Some(own), 300), 180);

        // Comma-separated contacts in a single Contact header with display name and extra URI param.
        let comma_list = crate::sip_message::parse_sip_message(
            b"SIP/2.0 200 OK\r\n\
              Contact: \"Desk, Phone\" <sip:1001@10.9.9.9:5060>;expires=3600, <sip:1001@127.0.0.1;rinstance=abc>;expires=90\r\n\
              Content-Length: 0\r\n\r\n",
        )?;
        assert_eq!(extract_granted_expires(&comma_list, Some(own), 300), 90);

        // Matching contact without `;expires=` falls back to Expires header, capped at requested.
        let header_fallback = crate::sip_message::parse_sip_message(
            b"SIP/2.0 200 OK\r\n\
              Contact: <sip:1001@10.9.9.9:5060>;expires=3600\r\n\
              Contact: <sip:1001@127.0.0.1:5060;transport=udp>\r\n\
              Expires: 240\r\n\
              Content-Length: 0\r\n\r\n",
        )?;
        assert_eq!(
            extract_granted_expires(&header_fallback, Some(own), 300),
            240
        );

        // If the PBX only echoes another device or returns a larger value than requested, cap at requested.
        let other_only = crate::sip_message::parse_sip_message(
            b"SIP/2.0 200 OK\r\n\
              Contact: <sip:1001@10.9.9.9:5060>;expires=3600\r\n\
              Content-Length: 0\r\n\r\n",
        )?;
        assert_eq!(extract_granted_expires(&other_only, Some(own), 300), 300);

        let longer_than_asked = crate::sip_message::parse_sip_message(
            b"SIP/2.0 200 OK\r\n\
              Contact: <sip:1001@127.0.0.1:5060;transport=udp>;expires=3600\r\n\
              Content-Length: 0\r\n\r\n",
        )?;
        assert_eq!(
            extract_granted_expires(&longer_than_asked, Some(own), 300),
            300
        );
        Ok(())
    }

    #[test]
    fn a_pbx_that_was_away_for_an_hour_is_asked_again_within_a_minute() {
        let registrar = SipRegistrar::new(SipRegistrarConfig::default()).inner;
        // The try that its return comes too late for: it connects, and then hears nothing.
        let one_try_ms = 2.0 * registrar.request_timeout_ms;
        let (mut away_ms, mut failures) = (0.0, 0);
        while away_ms < 3_600_000.0 {
            failures += 1;
            let until_next_ms = one_try_ms + registrar.wait_ms_after(failures);
            assert!(until_next_ms < 60_000.0, "{failures}: {until_next_ms}");
            away_ms += until_next_ms;
        }
        assert_eq!(registrar.wait_ms_after(1), 2_000.0);
        assert_eq!(registrar.wait_ms_after(2), 4_000.0);
    }

    #[tokio::test]
    async fn registrar_handles_407_sha256_provisional_mismatched_and_stop_unregister(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pbx = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let pbx_port = pbx.local_addr()?.port();
        let saw_unregister = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_unregister_c = Arc::clone(&saw_unregister);

        let srv = tokio::spawn(async move {
            let mut buf = vec![0u8; 65_536];
            let mut challenged = false;
            loop {
                let Ok((len, peer)) = pbx.recv_from(&mut buf).await else {
                    break;
                };
                let Ok(req) = crate::sip_message::parse_sip_message(&buf[..len]) else {
                    continue;
                };
                let via = req.header("via").unwrap_or("");
                let from = req.header("from").unwrap_or("");
                let to = req.header("to").unwrap_or("");
                let call_id = req.header("call-id").unwrap_or("");
                let cseq = req.header("cseq").unwrap_or("1 REGISTER");
                let expires = req.header("expires").unwrap_or("60");
                if expires.trim() == "0" {
                    saw_unregister_c.store(true, std::sync::atomic::Ordering::SeqCst);
                    let ok = format!(
                        "SIP/2.0 200 OK\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to};tag=t1\r\nCall-ID: {call_id}\r\nCSeq: {cseq}\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = pbx.send_to(ok.as_bytes(), peer).await;
                    break;
                }
                if !challenged {
                    challenged = true;
                    // Send wrong Call-ID, wrong CSeq, and 100 Trying first to exercise wait_for_message filters.
                    let wrong_id = format!(
                        "SIP/2.0 200 OK\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to}\r\nCall-ID: other-call\r\nCSeq: {cseq}\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = pbx.send_to(wrong_id.as_bytes(), peer).await;
                    let wrong_cseq = format!(
                        "SIP/2.0 200 OK\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to}\r\nCall-ID: {call_id}\r\nCSeq: 999 REGISTER\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = pbx.send_to(wrong_cseq.as_bytes(), peer).await;
                    let trying = format!(
                        "SIP/2.0 100 Trying\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to}\r\nCall-ID: {call_id}\r\nCSeq: {cseq}\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = pbx.send_to(trying.as_bytes(), peer).await;
                    let challenge = format!(
                        "SIP/2.0 407 Proxy Auth Required\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to};tag=t1\r\nCall-ID: {call_id}\r\nCSeq: {cseq}\r\nProxy-Authenticate: Digest realm=\"pbx.test\", nonce=\"n123\", algorithm=SHA-256, qop=\"auth\"\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = pbx.send_to(challenge.as_bytes(), peer).await;
                } else {
                    let contact = req.header("contact").unwrap_or("<sip:u@127.0.0.1>");
                    let ok = format!(
                        "SIP/2.0 200 OK\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to};tag=t1\r\nCall-ID: {call_id}\r\nCSeq: {cseq}\r\nContact: {contact};expires=45\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = pbx.send_to(ok.as_bytes(), peer).await;
                }
            }
        });

        let reg = SipRegistrar::new(SipRegistrarConfig {
            sip: SipEndpointConfig {
                pbx_host: "127.0.0.1".to_string(),
                pbx_port: f64::from(pbx_port),
                username: Some("1001".to_string()),
                password: Some("secret".to_string()),
                transport: SipTransportKind::Udp,
                ..SipEndpointConfig::default()
            },
            expires_seconds: Some(60.0),
            request_timeout_ms: Some(2_000.0),
            ..SipRegistrarConfig::default()
        });
        assert!(format!("{reg:?}").contains("SipRegistrar"));
        reg.start().await;
        let status = reg.status();
        assert_eq!(status.state, SipRegistrationState::Registered, "{status:?}");
        assert_eq!(status.expires_seconds, Some(45));
        reg.stop().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), srv).await;
        assert!(saw_unregister.load(std::sync::atomic::Ordering::SeqCst));

        // Silent UDP peer triggers REGISTER timeout failure cleanly.
        let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let silent_port = silent.local_addr()?.port();
        let reg_timeout = SipRegistrar::new(SipRegistrarConfig {
            sip: SipEndpointConfig {
                pbx_host: "127.0.0.1".to_string(),
                pbx_port: f64::from(silent_port),
                username: Some("1001".to_string()),
                transport: SipTransportKind::Udp,
                ..SipEndpointConfig::default()
            },
            request_timeout_ms: Some(80.0),
            initial_backoff_ms: Some(5_000.0),
            ..SipRegistrarConfig::default()
        });
        reg_timeout.start().await;
        assert_eq!(reg_timeout.status().state, SipRegistrationState::Failed);
        assert!(reg_timeout.status().last_error.is_some());
        reg_timeout.stop().await;
        Ok(())
    }
}

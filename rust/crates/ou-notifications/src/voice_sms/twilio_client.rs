//! Twilio webhook signature verification, HTTP client with CA bundle & retries, and phone number lifecycle.

use super::*;
use crate::installation_brand::installation_brand;
use crate::tries::{tried, NoAnswer, Tries, WayOut};
use crate::twilio_errors::{describe_twilio_code, read_twilio_code};
use aws_lc_rs::hmac;
use base64::engine::general_purpose::STANDARD;
use http::StatusCode;
use ou_http_kit::{through_twilios_proxy, trusting_only, trusting_process_roots};
use ou_markdown::{fit_text_to_length, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN};
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use reqwest::{redirect, Client, RequestBuilder, Response};
#[cfg(unix)]
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

// ============================================================================
// 2. TwilioWebhookSignature (HMAC-SHA1 Base64 + Dual-Lock :token)
// ============================================================================

/// Computes Twilio's `X-Twilio-Signature`: `base64(HMAC-SHA1(auth_token, url + sorted_params))`.
pub fn compute_twilio_signature(
    auth_token: &str,
    url: &str,
    params: &BTreeMap<String, Vec<String>>,
) -> String {
    let mut data = String::from(url);
    for (k, values) in params {
        for v in values {
            data.push_str(k);
            data.push_str(v);
        }
    }
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, auth_token.as_bytes());
    STANDARD.encode(hmac::sign(&key, data.as_bytes()))
}

/// Verifies Twilio's `X-Twilio-Signature` header against candidate public URLs
/// (reconstructed from forwarded headers + ingress `/api/notification` -> `/notification` rewrite)
/// AND optional dual-lock URL `:token` in constant time.
pub fn verify_twilio_webhook_signature(
    auth_token: &str,
    signature_header: &str,
    candidate_urls: &[String],
    params: &BTreeMap<String, Vec<String>>,
    expected_url_token: Option<&str>,
    presented_url_token: Option<&str>,
) -> bool {
    if auth_token.is_empty() || signature_header.trim().is_empty() {
        return false;
    }
    if let Some(exp_tok) = expected_url_token {
        let pres = presented_url_token.unwrap_or("");
        if exp_tok.is_empty() || !bool::from(pres.as_bytes().ct_eq(exp_tok.as_bytes())) {
            return false;
        }
    }
    let sig = signature_header.trim();
    candidate_urls.iter().any(|url| {
        let expected = compute_twilio_signature(auth_token, url, params);
        bool::from(expected.as_bytes().ct_eq(sig.as_bytes()))
    })
}

/// Masks a Twilio Account SID (`AC…1234`) for refusal logs without leaking secrets.
pub fn mask_twilio_account_sid(sid: &str) -> String {
    let clean: String = sid.chars().filter(char::is_ascii_alphanumeric).collect();
    if clean.len() != 34 {
        return "invalid Twilio account SID".to_owned();
    }
    format!("{}…{}", &clean[..2], &clean[clean.len() - 4..])
}

/// Rewrites internal `/api/notification/...` path to public `/notification/...` path for signature verification.
pub fn rewrite_twilio_public_path(path: &str) -> String {
    if path == "/api/notification" {
        "/notification".to_owned()
    } else if let Some(rest) = path.strip_prefix("/api/notification/") {
        format!("/notification/{rest}")
    } else if let Some(rest) = path.strip_prefix("/api/notification?") {
        format!("/notification?{rest}")
    } else {
        path.to_owned()
    }
}

/// Appends `#rc=3&rp=ct,5xx` to a Twilio status callback URL if not already present.
pub fn with_twilio_callback_retry_fragment(url: &str) -> String {
    if url.contains('#') {
        url.to_owned()
    } else {
        format!("{url}{TWILIO_CALLBACK_RETRY_FRAGMENT}")
    }
}

// ============================================================================
// 3. Twilio SMS & Voice Client
// ============================================================================

/// When a request to Twilio is sent again: when Twilio answered `429`, as Node's
/// `App/FeatureSet/Notification/Utils/TwilioHttpClient.ts` has it, and when it failed itself or was
/// not reached. No other answer, and no request that may have gone out, is sent again, so no SMS
/// or call goes out twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwilioRetryPolicy {
    /// Re-sends after a `429 Too Many Requests` (`TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS`, `5`).
    pub max_retries_on_too_many_requests: u32,
    /// The longest wait before a re-send after a `429` (`TWILIO_MAX_RETRY_DELAY_IN_MS`,
    /// `3s`): twilio-node's full jitter below `min(this, 100ms × 2^n)` before the `n`-th.
    pub max_retry_delay: Duration,
    /// Re-sends of a request that never reached Twilio, or that it failed at itself.
    pub tries: Tries,
}

impl Default for TwilioRetryPolicy {
    fn default() -> Self {
        Self {
            max_retries_on_too_many_requests: 5,
            max_retry_delay: Duration::from_secs(3),
            tries: WayOut::Message.tries(),
        }
    }
}

impl TwilioRetryPolicy {
    /// The wait before the `retry`-th re-send after a `429`.
    fn too_many_requests_wait(&self, retry: u32) -> Duration {
        let ceiling = Duration::from_millis(100)
            .saturating_mul(2u32.saturating_pow(retry))
            .min(self.max_retry_delay);
        ceiling.mul_f64(random_fraction())
    }
}

/// A random fraction in `[0, 1)`: zero should the system RNG ever fail, which only
/// takes the jitter out of a wait.
fn random_fraction() -> f64 {
    let mut bytes = [0u8; 4];
    let _ = aws_lc_rs::rand::fill(&mut bytes);
    f64::from(u32::from_be_bytes(bytes)) / 4_294_967_296.0
}

/// Twilio REST API v2010 client (SMS, Voice Call, Phone Numbers).
#[derive(Clone)]
pub struct TwilioClient {
    /// Twilio Account SID (`AC...`).
    pub account_sid: String,
    /// Twilio Auth Token.
    pub auth_token: String,
    /// Default From E.164 number.
    pub from_number: String,
    /// Base URL (`https://api.twilio.com` or local mock server URL).
    pub base_url: String,
    /// When a request is sent again.
    pub retry: TwilioRetryPolicy,
    /// What its requests go out on, or why it could not be made (see
    /// [`twilio_http_client`]).
    pub(super) client: Result<Client, String>,
}

impl std::fmt::Debug for TwilioClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TwilioClient")
            .field("account_sid", &self.account_sid)
            .field("auth_token", &"[REDACTED]")
            .field("from_number", &self.from_number)
            .field("base_url", &self.base_url)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

/// The body of Twilio's 2xx answer to the last of so many `tries`; any other answer is its refusal.
async fn twilio_answer(response: Response, tries: u32) -> Result<String, TelephonyError> {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if status.is_success() {
        return Ok(text);
    }
    tracing::warn!(
        status = status.as_u16(),
        error_code = twilio_error_code(&text),
        tries,
        "Twilio refused a request"
    );
    Err(TelephonyError::Provider {
        provider: "Twilio".to_owned(),
        status_code: status.as_u16(),
        message: if tries > 1 {
            answer_after_tries(&text, status, tries)
        } else {
            text
        },
    })
}

/// Twilio's `answer` to the last of several `tries`, with their number in what it says.
fn answer_after_tries(answer: &str, status: StatusCode, tries: u32) -> String {
    let said = refusal_words("Twilio", status.as_u16(), answer);
    let mut answer: Map<String, Value> = serde_json::from_str(answer).unwrap_or_default();
    answer.insert("message".to_owned(), tried(&said, tries).into());
    Value::Object(answer).to_string()
}

/// The `sid` in Twilio's answer about the message or call it took: empty when it names none, for
/// a message Twilio took must not be sent again.
fn created_sid(answer: &str) -> String {
    let answer: Value = serde_json::from_str(answer).unwrap_or_default();
    answer
        .get("sid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Twilio's 2xx answer as the JSON a number search or purchase reads.
fn twilio_json(answer: &str) -> Result<Value, TelephonyError> {
    serde_json::from_str(answer).map_err(invalid_twilio_json)
}

fn invalid_twilio_json(error: serde_json::Error) -> TelephonyError {
    TelephonyError::Transport(format!("Twilio answered with invalid JSON: {error}"))
}

/// The client Twilio's requests go out on, as Node's TwilioHttpClient makes it:
/// through the outbound proxy, and through `HTTP_PROXY`'s too when that is the
/// only one set ([`through_twilios_proxy`]). Given `ca_bundle`, the file `TWILIO_CA_BUNDLE` names, a connection to Twilio,
/// direct or inside a proxy's tunnel, trusts that file's certificates alone, in
/// place of this process's roots; without it, this process's roots. When the
/// file cannot be read, Node's words for why: every send fails with them, as
/// Node's do when its client cannot be made.
pub(super) fn twilio_http_client(ca_bundle: Option<&OsStr>) -> Result<Client, String> {
    let builder = match ca_bundle {
        Some(path) => trusting_only(Client::builder(), &ca_bundle_contents(path)?),
        None => trusting_process_roots(Client::builder()),
    };
    through_twilios_proxy(builder)
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .as_ref()
        .map_err(ToString::to_string)
        .cloned()
}

/// The client the server's own Twilio account is asked about on, as its sends go out
/// (`TwilioHttpClient.create()`): with the file `TWILIO_CA_BUNDLE` names, when it names one.
pub(crate) fn server_twilio_http_client() -> Result<Client, String> {
    twilio_http_client(std::env::var_os(TWILIO_CA_BUNDLE).as_deref())
}

/// The contents of the file at `path`, read once per path, as Node's
/// TwilioHttpClient keeps them; a file that could not be read is tried again.
pub(super) fn ca_bundle_contents(path: &OsStr) -> Result<Arc<[u8]>, String> {
    static READ: OnceLock<Mutex<HashMap<OsString, Arc<[u8]>>>> = OnceLock::new();
    let read = READ.get_or_init(Mutex::default);
    if let Some(contents) = read.lock().get(path) {
        return Ok(Arc::clone(contents));
    }
    let contents: Arc<[u8]> = read_as_node_does(Path::new(path))?.into();
    read.lock().insert(path.to_owned(), Arc::clone(&contents));
    Ok(contents)
}

/// The contents of the file at `path`, or why not, as Node's `fs.readFileSync`
/// says it.
fn read_as_node_does(path: &Path) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|error| node_fs_error(&error, "open", Some(path)))?;
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)
        .map_err(|error| node_fs_error(&error, "read", None))?;
    Ok(contents)
}

/// An error of the file system as Node says it: `CODE: what libuv says,
/// syscall 'path'`, an error Node has no name for being said by its number,
/// as libuv says it.
pub(crate) fn node_fs_error(error: &io::Error, syscall: &str, path: Option<&Path>) -> String {
    let said = node_errno_words(error).map_or_else(
        || {
            let number = error.raw_os_error().unwrap_or_default();
            format!("Unknown system error -{number}: Unknown system error -{number}")
        },
        |(code, words)| format!("{code}: {words}"),
    );
    match path {
        Some(path) => format!("{said}, {syscall} '{}'", path.display()),
        None => format!("{said}, {syscall}"),
    }
}

/// Node's code for the errno of `error` (`ENOENT`, `ECONNREFUSED`), when Node
/// names it.
pub(crate) fn node_error_code(error: &io::Error) -> Option<&'static str> {
    node_errno_words(error).map(|(code, _)| code)
}

/// Node's code for the errno of `error`, and what libuv says of it, when
/// Node names it.
#[cfg(unix)]
fn node_errno_words(error: &io::Error) -> Option<(&'static str, &'static str)> {
    let errno = Errno::from_io_error(error)?;
    NODE_ERRNO_WORDS
        .iter()
        .find(|(known, _, _)| *known == errno)
        .map(|(_, code, words)| (*code, *words))
}

/// Off Unix an error of the file system is no errno, and the server runs on
/// Unix alone: each is said by its number.
#[cfg(not(unix))]
fn node_errno_words(_error: &io::Error) -> Option<(&'static str, &'static str)> {
    None
}

/// The errors Node names (`util.getSystemErrorMap()`): each one's errno, code,
/// and what libuv says of it. Each system numbers them its own way, and an
/// error a system has no errno for has no entry there: EUNATCH, ENONET and
/// EREMOTEIO are Linux's alone, and FreeBSD and OpenBSD have no ENODATA
/// (#14564).
#[cfg(unix)]
pub(super) const NODE_ERRNO_WORDS: &[(Errno, &str, &str)] = &[
    (Errno::PERM, "EPERM", "operation not permitted"),
    (Errno::NOENT, "ENOENT", "no such file or directory"),
    (Errno::SRCH, "ESRCH", "no such process"),
    (Errno::INTR, "EINTR", "interrupted system call"),
    (Errno::IO, "EIO", "i/o error"),
    (Errno::NXIO, "ENXIO", "no such device or address"),
    (Errno::TOOBIG, "E2BIG", "argument list too long"),
    (Errno::NOEXEC, "ENOEXEC", "exec format error"),
    (Errno::BADF, "EBADF", "bad file descriptor"),
    (Errno::AGAIN, "EAGAIN", "resource temporarily unavailable"),
    (Errno::NOMEM, "ENOMEM", "not enough memory"),
    (Errno::ACCESS, "EACCES", "permission denied"),
    (
        Errno::FAULT,
        "EFAULT",
        "bad address in system call argument",
    ),
    (Errno::BUSY, "EBUSY", "resource busy or locked"),
    (Errno::EXIST, "EEXIST", "file already exists"),
    (Errno::XDEV, "EXDEV", "cross-device link not permitted"),
    (Errno::NODEV, "ENODEV", "no such device"),
    (Errno::NOTDIR, "ENOTDIR", "not a directory"),
    (Errno::ISDIR, "EISDIR", "illegal operation on a directory"),
    (Errno::INVAL, "EINVAL", "invalid argument"),
    (Errno::NFILE, "ENFILE", "file table overflow"),
    (Errno::MFILE, "EMFILE", "too many open files"),
    (Errno::NOTTY, "ENOTTY", "inappropriate ioctl for device"),
    (Errno::TXTBSY, "ETXTBSY", "text file is busy"),
    (Errno::FBIG, "EFBIG", "file too large"),
    (Errno::NOSPC, "ENOSPC", "no space left on device"),
    (Errno::SPIPE, "ESPIPE", "invalid seek"),
    (Errno::ROFS, "EROFS", "read-only file system"),
    (Errno::MLINK, "EMLINK", "too many links"),
    (Errno::PIPE, "EPIPE", "broken pipe"),
    (Errno::RANGE, "ERANGE", "result too large"),
    (Errno::NAMETOOLONG, "ENAMETOOLONG", "name too long"),
    (Errno::NOSYS, "ENOSYS", "function not implemented"),
    (Errno::NOTEMPTY, "ENOTEMPTY", "directory not empty"),
    (Errno::LOOP, "ELOOP", "too many symbolic links encountered"),
    #[cfg(any(target_os = "linux", target_os = "android"))]
    (Errno::UNATCH, "EUNATCH", "protocol driver not attached"),
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    (Errno::NODATA, "ENODATA", "no data available"),
    #[cfg(any(target_os = "linux", target_os = "android"))]
    (Errno::NONET, "ENONET", "machine is not on the network"),
    (Errno::PROTO, "EPROTO", "protocol error"),
    (
        Errno::OVERFLOW,
        "EOVERFLOW",
        "value too large for defined data type",
    ),
    (Errno::ILSEQ, "EILSEQ", "illegal byte sequence"),
    (Errno::NOTSOCK, "ENOTSOCK", "socket operation on non-socket"),
    (
        Errno::DESTADDRREQ,
        "EDESTADDRREQ",
        "destination address required",
    ),
    (Errno::MSGSIZE, "EMSGSIZE", "message too long"),
    (
        Errno::PROTOTYPE,
        "EPROTOTYPE",
        "protocol wrong type for socket",
    ),
    (Errno::NOPROTOOPT, "ENOPROTOOPT", "protocol not available"),
    (
        Errno::PROTONOSUPPORT,
        "EPROTONOSUPPORT",
        "protocol not supported",
    ),
    (
        Errno::SOCKTNOSUPPORT,
        "ESOCKTNOSUPPORT",
        "socket type not supported",
    ),
    (
        Errno::NOTSUP,
        "ENOTSUP",
        "operation not supported on socket",
    ),
    (
        Errno::AFNOSUPPORT,
        "EAFNOSUPPORT",
        "address family not supported",
    ),
    (Errno::ADDRINUSE, "EADDRINUSE", "address already in use"),
    (
        Errno::ADDRNOTAVAIL,
        "EADDRNOTAVAIL",
        "address not available",
    ),
    (Errno::NETDOWN, "ENETDOWN", "network is down"),
    (Errno::NETUNREACH, "ENETUNREACH", "network is unreachable"),
    (
        Errno::CONNABORTED,
        "ECONNABORTED",
        "software caused connection abort",
    ),
    (Errno::CONNRESET, "ECONNRESET", "connection reset by peer"),
    (Errno::NOBUFS, "ENOBUFS", "no buffer space available"),
    (Errno::ISCONN, "EISCONN", "socket is already connected"),
    (Errno::NOTCONN, "ENOTCONN", "socket is not connected"),
    (
        Errno::SHUTDOWN,
        "ESHUTDOWN",
        "cannot send after transport endpoint shutdown",
    ),
    (Errno::TIMEDOUT, "ETIMEDOUT", "connection timed out"),
    (Errno::CONNREFUSED, "ECONNREFUSED", "connection refused"),
    (Errno::HOSTDOWN, "EHOSTDOWN", "host is down"),
    (Errno::HOSTUNREACH, "EHOSTUNREACH", "host is unreachable"),
    (Errno::ALREADY, "EALREADY", "connection already in progress"),
    #[cfg(any(target_os = "linux", target_os = "android"))]
    (Errno::REMOTEIO, "EREMOTEIO", "remote I/O error"),
    (Errno::CANCELED, "ECANCELED", "operation canceled"),
];

impl TwilioClient {
    /// Creates a new non-redirecting Twilio client.
    pub fn new(
        account_sid: impl Into<String>,
        auth_token: impl Into<String>,
        from_number: impl Into<String>,
        base_url: Option<String>,
    ) -> Self {
        Self::from_parts(
            account_sid.into(),
            auth_token.into(),
            from_number.into(),
            base_url,
        )
    }

    pub(super) fn from_parts(
        account_sid: String,
        auth_token: String,
        from_number: String,
        base_url: Option<String>,
    ) -> Self {
        Self {
            account_sid,
            auth_token,
            from_number,
            base_url: base_url.unwrap_or_else(|| TWILIO_API_BASE_URL.to_owned()),
            retry: TwilioRetryPolicy::default(),
            client: twilio_http_client(std::env::var_os(TWILIO_CA_BUNDLE).as_deref()),
        }
    }

    /// The URL of `resource` under the account (`/2010-04-01/Accounts/{sid}/{resource}`).
    fn account_url(&self, resource: &str) -> String {
        format!(
            "{}/2010-04-01/Accounts/{}/{resource}",
            self.base_url.trim_end_matches('/'),
            path_segment(&self.account_sid)
        )
    }

    /// Twilio's answer to the request that `request` builds afresh for every try, with the
    /// account's Basic auth. It is sent again as [`TwilioRetryPolicy`] has it.
    async fn send(
        &self,
        request: &(dyn Fn(&Client) -> RequestBuilder + Sync),
    ) -> Result<String, TelephonyError> {
        let client = self.http_client()?;
        let began = Instant::now();
        let mut turned_away = 0;
        let mut failed = 0;
        loop {
            let sent = request(client)
                .basic_auth(&self.account_sid, Some(&self.auth_token))
                .send()
                .outside()
                .await;
            let tries = turned_away + failed + 1;
            let is_turned_away = sent
                .as_ref()
                .is_ok_and(|response| response.status() == StatusCode::TOO_MANY_REQUESTS);
            let wait = if is_turned_away {
                turned_away += 1;
                (turned_away <= self.retry.max_retries_on_too_many_requests)
                    .then(|| self.retry.too_many_requests_wait(turned_away))
            } else {
                failed += 1;
                self.retry.tries.wait_after(&sent, failed, began)
            };
            let Some(wait) = wait else {
                return match sent {
                    Ok(response) => twilio_answer(response, tries).await,
                    Err(error) => Err(request_error("Twilio", NoAnswer { error, tries })),
                };
            };
            drop(sent);
            tokio::time::sleep(wait).outside().await;
        }
    }

    /// What its requests go out on. A client that could not be made sends
    /// nothing: each request fails with why.
    fn http_client(&self) -> Result<&Client, TelephonyError> {
        self.client
            .as_ref()
            .map_err(|why| TelephonyError::Validation(why.clone()))
    }

    /// Sends an SMS fitted to `MAX_SMS_LENGTH` (`1,600`) with GSM-7 truncation note.
    pub async fn send_sms(
        &self,
        to: &str,
        body: &str,
        status_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        let body = installation_brand().text(body).into_owned();
        let fitted = fit_text_to_length(&body, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN);
        let url = self.account_url("Messages.json");
        // In the order twilio-node writes Node's `messages.create`.
        let mut form = vec![("To", to.to_owned())];
        if let Some(cb) = status_callback_url {
            form.push(("StatusCallback", with_twilio_callback_retry_fragment(cb)));
        }
        form.push(("From", self.from_number.clone()));
        form.push(("Body", fitted));
        let answer = self.send(&|client| client.post(&url).form(&form)).await?;
        Ok(created_sid(&answer))
    }

    /// How the SMS stands that Twilio took as `sid`.
    pub async fn sms_standing(&self, sid: &str) -> Result<SmsStanding, TelephonyError> {
        let url = self.account_url(&format!("Messages/{}.json", path_segment(sid)));
        let sms = twilio_json(&self.send(&|client| client.get(&url)).await?)?;
        let status = filled_text(&sms, "status").unwrap_or_default();
        Ok(match status.to_ascii_lowercase().as_str() {
            "delivered" | "read" => SmsStanding::Delivered,
            "undelivered" | "failed" => {
                let code = sms.get("error_code").filter(|code| !code.is_null());
                let said = filled_text(&sms, "error_message").unwrap_or_default();
                let why = if code.is_none() && said.is_empty() {
                    "The SMS was not delivered, and Twilio gave no error code.".to_owned()
                } else {
                    describe_twilio_code(code, &said)
                };
                SmsStanding::NotDelivered {
                    code: read_twilio_code(code),
                    why,
                }
            }
            _ => SmsStanding::OnItsWay,
        })
    }

    /// Posts a pre-built TwiML payload to Twilio's `Calls.json` endpoint.
    async fn post_call_twiml(
        &self,
        to: &str,
        twiml: String,
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        let url = self.account_url("Calls.json");
        // In the order twilio-node writes Node's `calls.create`.
        let mut form = vec![("To", to.to_owned()), ("From", self.from_number.clone())];
        if let Some(cb) = status_callback_url {
            form.push(("StatusCallback", with_twilio_callback_retry_fragment(cb)));
            form.push(("StatusCallbackEvent", "completed".to_owned()));
            form.push(("StatusCallbackMethod", "POST".to_owned()));
        }
        if let Some(cb) = voicemail_callback_url {
            form.push(("MachineDetection", TWILIO_MACHINE_DETECTION_MODE.to_owned()));
            form.push(("AsyncAmd", "true".to_owned()));
            form.push((
                "AsyncAmdStatusCallback",
                with_twilio_callback_retry_fragment(cb),
            ));
            form.push(("AsyncAmdStatusCallbackMethod", "POST".to_owned()));
        }
        form.push(("Twiml", twiml));
        let answer = self.send(&|client| client.post(&url).form(&form)).await?;
        Ok(created_sid(&answer))
    }

    /// Places a Twilio voice call using Node's multi-attempt speech fallback chain
    /// ([`build_speech_attempts`]): tries the chosen localized/English voice with SSML,
    /// then without SSML, then English, and finally the Twilio account default voice
    /// (`<Say>` without attributes) whenever Twilio refuses TwiML/voice/SSML (`#14108`).
    #[allow(clippy::too_many_arguments)]
    pub async fn make_call_with_speech_fallback(
        &self,
        to: &str,
        steps: &[TwimlStep],
        language: &str,
        preferred_voice: Option<&str>,
        record_number_prefixes: &[String],
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        let attempts = build_speech_attempts(language, preferred_voice, record_number_prefixes);
        let ways = attempts.into_iter().map(|speech| ((), steps, speech));
        let ways = ways.collect();
        self.call_in_a_way_it_takes(to, ways, status_callback_url, voicemail_callback_url)
            .await
            .map(|(sid, ())| sid)
    }

    /// Places `call` in the first of its ways that Twilio takes ([`SpokenCall::otherwise`]): the
    /// call's ID, and how it is said.
    pub async fn place<'a>(
        &self,
        to: &str,
        call: &'a SpokenCall,
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<(String, &'a SpokenCall), TelephonyError> {
        let ways = call
            .each_way()
            .map(|(said, speech)| (said, said.steps.as_slice(), speech))
            .collect();
        self.call_in_a_way_it_takes(to, ways, status_callback_url, voicemail_callback_url)
            .await
    }

    /// Asks for a call in one of `ways` after another until Twilio takes one, and answers its ID
    /// and which way that is. Twilio may refuse a voice, or how a text is marked for it.
    async fn call_in_a_way_it_takes<W>(
        &self,
        to: &str,
        ways: Vec<(W, &[TwimlStep], CallSpeechOptions)>,
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<(String, W), TelephonyError> {
        let brand = installation_brand();
        let mut ways = ways.into_iter().peekable();
        while let Some((way, steps, speech)) = ways.next() {
            let twiml = build_twiml_for_call_with_speech(&brand.steps(steps), &speech);
            let placed = self
                .post_call_twiml(to, twiml, status_callback_url, voicemail_callback_url)
                .await;
            match placed {
                Ok(sid) => return Ok((sid, way)),
                Err(error) if ways.peek().is_some() && is_twilio_twiml_or_voice_error(&error) => {
                    tracing::warn!(
                        voice = ?speech.voice,
                        ssml = speech.is_ssml_allowed,
                        %error,
                        "Twilio did not take a call with this voice, and is asked for it in another way"
                    );
                }
                Err(error) => return Err(error),
            }
        }
        Err(TelephonyError::Validation(
            "No call speech attempts available.".to_owned(),
        ))
    }

    /// Places a Twilio voice call as Node's `CallService.makeCall` places it: its
    /// fitted TwiML (`<= 4,000`); its status posted to `status_callback_url` when it
    /// completes (`#rc=3&rp=ct,5xx` retry fragment added); and, given
    /// `voicemail_callback_url`, answering-machine detection run alongside the call
    /// (`DetectMessageEnd`, `AsyncAmd`), whose answer is posted there, so the person
    /// who picks up hears the call at once. Without a voice of OneUptime's it speaks in the
    /// account's default one. A call whose voice or SSML Twilio refuses is asked for in the next
    /// of its ways of speaking ([`build_speech_attempts`]).
    pub async fn make_call(
        &self,
        to: &str,
        steps: &[TwimlStep],
        language: &str,
        preferred_voice: Option<&str>,
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        self.make_call_with_speech_fallback(
            to,
            steps,
            language,
            preferred_voice,
            &[],
            status_callback_url,
            voicemail_callback_url,
        )
        .await
    }

    /// Has the call `call_id`, which voicemail answered, say `message` and end
    /// (`leaveVoicemailMessage`). Twilio refuses it for a call that is over.
    pub async fn leave_message(
        &self,
        call_id: &str,
        message: &VoicemailMessage,
    ) -> Result<(), TelephonyError> {
        let steps = [
            TwimlStep::Say {
                message: message.text.clone(),
            },
            TwimlStep::Hangup,
        ];
        let speech = CallSpeechOptions {
            voice: message.voice.clone(),
            ..CallSpeechOptions::default()
        };
        let twiml = build_twiml_for_call_with_speech(&steps, &speech);
        let url = self.account_url(&format!("Calls/{}.json", path_segment(call_id)));
        let form = [("Twiml", twiml)];
        self.send(&|client| client.post(&url).form(&form)).await?;
        Ok(())
    }

    /// Searches the numbers of a country that take calls (`TwilioCallProvider
    /// .searchAvailableNumbers`).
    pub async fn search_available_numbers(
        &self,
        search: &AvailableNumberSearch<'_>,
    ) -> Result<Vec<AvailablePhoneNumber>, TelephonyError> {
        let mut query = vec![("VoiceEnabled", "true".to_owned())];
        if let Some(area_code) = search.area_code {
            query.push(("AreaCode", area_code.to_owned()));
        }
        if let Some(contains) = search.contains {
            query.push(("Contains", contains.to_owned()));
        }
        query.push(("PageSize", search.limit.to_string()));
        let url = self.account_url(&format!(
            "AvailablePhoneNumbers/{}/Local.json",
            path_segment(&search.country_code.trim().to_ascii_uppercase())
        ));
        let answer = twilio_json(&self.send(&|client| client.get(&url).query(&query)).await?)?;
        Ok(listed(&answer, "available_phone_numbers")
            .filter_map(|number| {
                Some(AvailablePhoneNumber {
                    phone_number: number.get("phone_number")?.as_str()?.to_owned(),
                    friendly_name: filled_text(number, "friendly_name").unwrap_or_default(),
                    iso_country: search.country_code.to_owned(),
                    locality: filled_text(number, "locality"),
                    region: filled_text(number, "region"),
                })
            })
            .take(usize::try_from(search.limit).unwrap_or(usize::MAX))
            .collect())
    }

    /// Buys a phone number, its calls answered by `webhooks`
    /// (`TwilioCallProvider.purchaseNumber`).
    pub async fn purchase_number(
        &self,
        phone_number: &str,
        webhooks: &CallWebhooks,
    ) -> Result<PurchasedPhoneNumber, TelephonyError> {
        let url = self.account_url("IncomingPhoneNumbers.json");
        let form = [
            ("PhoneNumber", phone_number),
            ("VoiceUrl", &webhooks.voice),
            ("VoiceMethod", "POST"),
            ("StatusCallback", &webhooks.ended),
            ("StatusCallbackMethod", "POST"),
        ];
        let answer = twilio_json(&self.send(&|client| client.post(&url).form(&form)).await?)?;
        named_number(&answer)
    }

    /// Has `webhooks` answer the calls of a number the account owns already, and returns the
    /// number as Twilio names it (`TwilioCallProvider.assignExistingNumber`).
    pub async fn assign_existing_number(
        &self,
        incoming_number_sid: &str,
        webhooks: &CallWebhooks,
    ) -> Result<PurchasedPhoneNumber, TelephonyError> {
        let url = self.account_url(&format!(
            "IncomingPhoneNumbers/{}.json",
            path_segment(incoming_number_sid)
        ));
        let form = [
            ("VoiceUrl", webhooks.voice.as_str()),
            ("VoiceMethod", "POST"),
            ("StatusCallback", &webhooks.ended),
            ("StatusCallbackMethod", "POST"),
        ];
        let answer = twilio_json(&self.send(&|client| client.post(&url).form(&form)).await?)?;
        named_number(&answer)
    }

    /// Lists the first hundred phone numbers the account owns
    /// (`TwilioCallProvider.listOwnedNumbers`).
    pub async fn list_owned_numbers(&self) -> Result<Vec<OwnedPhoneNumber>, TelephonyError> {
        let url = self.account_url("IncomingPhoneNumbers.json");
        let query = [("PageSize", MAX_OWNED_NUMBERS.to_string())];
        let answer = twilio_json(&self.send(&|client| client.get(&url).query(&query)).await?)?;
        Ok(listed(&answer, "incoming_phone_numbers")
            .filter_map(|number| {
                Some(OwnedPhoneNumber {
                    sid: number.get("sid")?.as_str()?.to_owned(),
                    phone_number: number.get("phone_number")?.as_str()?.to_owned(),
                    friendly_name: filled_text(number, "friendly_name").unwrap_or_default(),
                    voice_url: number
                        .get("voice_url")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
            })
            .take(MAX_OWNED_NUMBERS)
            .collect())
    }

    /// Releases a phone number. One Twilio no longer has (HTTP `404`, or its code `20404`) counts
    /// as released, so releasing it again never fails: `false` for it.
    pub async fn release_number(&self, incoming_number_sid: &str) -> Result<bool, TelephonyError> {
        let url = self.account_url(&format!(
            "IncomingPhoneNumbers/{}.json",
            path_segment(incoming_number_sid)
        ));
        match self.send(&|client| client.delete(&url)).await {
            Ok(_) => Ok(true),
            Err(TelephonyError::Provider {
                status_code,
                message,
                ..
            }) if status_code == 404 || twilio_error_code(&message) == Some(20404) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

/// How many of an account's own numbers are listed.
const MAX_OWNED_NUMBERS: usize = 100;

/// The objects of the list `name` of a Twilio answer.
fn listed<'a>(answer: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    answer
        .get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// The text of a field that has some.
fn filled_text(object: &Value, field: &str) -> Option<String> {
    object
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The number Twilio's answer names, with the id it is changed and released by.
fn named_number(answer: &Value) -> Result<PurchasedPhoneNumber, TelephonyError> {
    match (
        filled_text(answer, "sid"),
        filled_text(answer, "phone_number"),
    ) {
        (Some(sid), Some(phone_number)) => Ok(PurchasedPhoneNumber { sid, phone_number }),
        _ => Err(TelephonyError::Transport(
            "Twilio's answer does not name the phone number".to_owned(),
        )),
    }
}

/// The code of a Twilio refusal, by its answer.
pub(crate) fn twilio_error_code(answer: &str) -> Option<i64> {
    serde_json::from_str::<Value>(answer)
        .ok()?
        .get("code")?
        .as_i64()
}

/// What a Twilio refusal says, by its answer.
pub(crate) fn twilio_sentence(answer: &str) -> Option<String> {
    let answer: Value = serde_json::from_str(answer).ok()?;
    let said = answer.get("message")?.as_str()?.trim();
    (!said.is_empty()).then(|| said.to_owned())
}

/// How an SMS stands that Twilio took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmsStanding {
    /// How it ends is not known yet.
    OnItsWay,
    Delivered,
    /// Twilio or a carrier gave up on it, for this reason, with Twilio's code where it gives one.
    NotDelivered {
        code: Option<String>,
        why: String,
    },
}

/// Which numbers are searched for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvailableNumberSearch<'a> {
    /// ISO-3166 alpha-2 country code (`US`, `GB`).
    pub country_code: &'a str,
    /// The area code they start with.
    pub area_code: Option<&'a str>,
    /// Digits they have anywhere.
    pub contains: Option<&'a str>,
    /// How many are found at most.
    pub limit: u32,
}

/// Phone number search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailablePhoneNumber {
    /// E.164 phone number.
    pub phone_number: String,
    /// Human-readable display number.
    pub friendly_name: String,
    /// The country it was searched in.
    pub iso_country: String,
    /// The city or town it is of, when the provider says.
    pub locality: Option<String>,
    /// The state or region it is of, when the provider says.
    pub region: Option<String>,
}

/// Phone number already owned in the provider account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedPhoneNumber {
    /// The provider's id for the number.
    pub sid: String,
    /// E.164 phone number.
    pub phone_number: String,
    /// Human-readable display number.
    pub friendly_name: String,
    /// Configured incoming voice webhook URL, if any.
    pub voice_url: Option<String>,
}

/// Where a provider sends what it has to say of the calls to a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallWebhooks {
    /// Asked what to do with a call.
    pub voice: String,
    /// Told that a call is over.
    pub ended: String,
}

/// Purchased phone number handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchasedPhoneNumber {
    /// The provider's id for the number.
    pub sid: String,
    /// E.164 phone number.
    pub phone_number: String,
}

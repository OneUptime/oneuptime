//! The control API (`Server.ts`), every POST of which is signed with HMAC-SHA256 and
//! `GATEWAY_SECRET`. Without the secret it takes none, and places no calls:
//!
//!   GET  /healthz  whether it runs and is registered, and the registration's
//!                  state; with ?exclude=registration whether it runs, also
//!                  while the PBX is away
//!   GET  /voices   the speech backend and the Piper voices there are
//!   POST /test     a SIP OPTIONS check of the PBX
//!   POST /call     an outbound call, its keypad actions and its signed outcome

use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::serve::Listener;
use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::callbacks::{is_valid_callback_url, verify_gateway_signature, Report};
use crate::calls::CallsInProgress;
use crate::client::{CallOutcome, DtmfCallback, InEnglish, SipCallInput, SipCallResult, SipClient};
use crate::js;
use crate::registrar::{SipRegistrar, SipRegistrationStatus};
use crate::sip_message::contains_sip_ctl;
use crate::srtp::{scrub_sdp_crypto_keys, SipSrtpMode};
use crate::talk::{KeyPressed, Keypad};
use crate::transport::{SipEndpointConfig, SipTransportKind};
use crate::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference, TtsVoicesInfo};
use crate::GatewayError;

/// The largest request body read: 1 MiB.
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// How the control API is served (`SipVoiceGatewayServerConfig`).
#[derive(Debug, Clone, Default)]
pub struct GatewayServerConfig {
    pub port: u16,
    pub host: Option<String>,
    pub gateway_secret: Option<String>,
    pub default_sip: Option<SipEndpointConfig>,
    pub tts_engine: TtsPreference,
    pub piper_voices_dir: Option<String>,
    /// The programs that speak, when they are not the ones on the PATH.
    pub piper_binary: Option<String>,
    pub espeak_binary: Option<String>,
    pub inbound_sip_enabled: bool,
    pub inbound_sip_listen_port: Option<u16>,
    pub registrar: Option<SipRegistrar>,
}

struct ServerState {
    config: GatewayServerConfig,
    tts: Arc<TtsEngine>,
    calls: CallsInProgress,
}

/// The control API's HTTP server (`SipVoiceGatewayServer`).
pub struct SipVoiceGatewayServer {
    state: Arc<ServerState>,
    port: AtomicU16,
    shutdown: CancellationToken,
    accept: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for SipVoiceGatewayServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SipVoiceGatewayServer")
            .field("port", &self.port())
            .finish()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HealthBody {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    degraded: Option<bool>,
    service: &'static str,
    tts_engine: &'static str,
    piper_binary_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tts_warning: Option<String>,
    inbound_sip_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    inbound_sip_port: Option<u16>,
    srtp_mode: &'static str,
    sip_registration: SipRegistrationStatus,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VoicesBody {
    ok: bool,
    active_engine: &'static str,
    piper_binary_available: bool,
    piper_voices: Vec<String>,
    orphaned_piper_voices: Vec<String>,
    espeak_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TestBody {
    ok: bool,
    status_code: u16,
    message: String,
    sip_registration: SipRegistrationStatus,
}

#[derive(Serialize)]
struct CallBody<'a> {
    ok: bool,
    #[serde(flatten)]
    result: &'a SipCallResult,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CallingBody<'a> {
    ok: bool,
    call_id: &'a str,
    status: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusCallback<'a> {
    call_id: &'a str,
    status: CallOutcome,
    status_message: &'a str,
    sip_status_code: u16,
    dtmf_digit: Option<&'a str>,
    /// An older OneUptime does not know of this: it is told of no key that way, as it names no
    /// address for one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    key_is_answered: bool,
    duration_seconds: u64,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    ok: bool,
    error: &'a str,
}

fn json_response(status: u16, body: &impl Serialize) -> Response<Full<Bytes>> {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let length = payload.len();
    let mut response = Response::new(Full::new(Bytes::from(payload)));
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let headers = response.headers_mut();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        http::header::CONTENT_LENGTH,
        http::HeaderValue::from(length),
    );
    response
}

fn error_response(status: u16, error: &str) -> Response<Full<Bytes>> {
    json_response(status, &ErrorBody { ok: false, error })
}

/// The request's signature header, as Node's `req.headers` held it: every
/// value of it, joined with `, `, its bytes read as Latin-1.
fn signature_header(request: &Request<Incoming>) -> Option<String> {
    let values: Vec<String> = request
        .headers()
        .get_all("x-oneuptime-signature")
        .iter()
        .map(|value| {
            value
                .as_bytes()
                .iter()
                .map(|byte| char::from(*byte))
                .collect()
        })
        .collect();
    if values.is_empty() {
        None
    } else {
        Some(values.join(", "))
    }
}

/// The endpoint a request calls (`resolveSipConfig`): the request's `sip`
/// fields over the gateway's own, read with `||` and `??` as Node read them.
pub fn resolve_sip_config(
    base: Option<&SipEndpointConfig>,
    override_value: Option<&Value>,
) -> Result<SipEndpointConfig, GatewayError> {
    let empty = Map::new();
    let fields = override_value.and_then(Value::as_object).unwrap_or(&empty);
    let field = |name: &str| fields.get(name);
    let base_text = |value: Option<&String>| value.filter(|text| !text.is_empty()).cloned();

    let pbx_host = js::truthy_text_of(field("pbxHost"))
        .or_else(|| {
            base.map(|base| base.pbx_host.clone())
                .filter(|host| !host.is_empty())
        })
        .unwrap_or_default();
    let pbx_port = match field("pbxPort").filter(|value| js::truthy(value)) {
        Some(value) => js::number_of(value),
        None => base
            .map(|base| base.pbx_port)
            .filter(|port| *port != 0.0 && !port.is_nan())
            .unwrap_or(5060.0),
    };
    let transport = js::truthy_text_of(field("transport"))
        .or_else(|| base.map(|base| base.transport.param().to_string()))
        .unwrap_or_else(|| "udp".to_string());

    if pbx_host.is_empty() {
        return Err(GatewayError::Message(
            "SIP PBX host is not configured.".to_string(),
        ));
    }

    let srtp_mode = js::truthy_text_of(field("srtpMode"))
        .or_else(|| base.map(|base| base.srtp().as_str().to_string()))
        .unwrap_or_else(|| "off".to_string());

    let domain = js::truthy_text_of(field("domain"))
        .or_else(|| base.and_then(|base| base_text(base.domain.as_ref())))
        .unwrap_or_else(|| pbx_host.clone());

    let reject_unauthorized = match field("rejectUnauthorized") {
        Some(Value::Bool(flag)) => Some(*flag),
        None | Some(Value::Null) => base.and_then(|base| base.reject_unauthorized),
        // Anything but `false` keeps the check (`rejectUnauthorized !== false`).
        Some(_) => Some(true),
    };

    Ok(SipEndpointConfig {
        domain: Some(domain),
        username: js::text_of(field("username")).or_else(|| base.and_then(|b| b.username.clone())),
        password: js::text_of(field("password")).or_else(|| base.and_then(|b| b.password.clone())),
        from_number: js::text_of(field("fromNumber"))
            .or_else(|| base.and_then(|b| b.from_number.clone())),
        local_ip: js::text_of(field("localIp")).or_else(|| base.and_then(|b| b.local_ip.clone())),
        custom_ca_pem: field("customCaPem")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| base.and_then(|b| b.custom_ca_pem.clone())),
        reject_unauthorized,
        rtp_port_min: js::number_field(field("rtpPortMin"))
            .or_else(|| base.and_then(|b| b.rtp_port_min)),
        rtp_port_max: js::number_field(field("rtpPortMax"))
            .or_else(|| base.and_then(|b| b.rtp_port_max)),
        srtp_mode: Some(SipSrtpMode::parse_lenient(&srtp_mode)),
        timers: base.map(|b| b.timers).unwrap_or_default(),
        transport: SipTransportKind::parse_lenient(&transport),
        pbx_host,
        pbx_port,
    })
}

/// A JSON field read with `||` and used as text: its JavaScript string.
fn truthy_string(value: Option<&Value>) -> Option<String> {
    value.filter(|value| js::truthy(value)).map(js::string_of)
}

/// Where the keys of a call go. A call whose keys are described otherwise ends with the first one,
/// as that of an older OneUptime.
fn keypad_of(value: Option<&Value>) -> Option<Keypad> {
    let keypad = Keypad::deserialize(value?)
        .map_err(|error| tracing::warn!("The keys of a call are not understood: {error}"))
        .ok()?;
    is_valid_callback_url(&keypad.url).then_some(keypad)
}

impl SipVoiceGatewayServer {
    pub fn new(config: GatewayServerConfig) -> Self {
        let tts = Arc::new(TtsEngine::new(TtsEngineConfig {
            engine_preference: config.tts_engine,
            piper_voices_dir: config
                .piper_voices_dir
                .clone()
                .filter(|dir| !dir.is_empty())
                .or_else(|| Some("/voices".to_string())),
            piper_binary: config.piper_binary.clone(),
            espeak_binary: config.espeak_binary.clone(),
        }));
        Self {
            state: Arc::new(ServerState {
                config,
                tts,
                calls: CallsInProgress::default(),
            }),
            port: AtomicU16::new(0),
            shutdown: CancellationToken::new(),
            accept: Mutex::new(None),
        }
    }

    /// The port the server listens on, once started.
    pub fn port(&self) -> u16 {
        self.port.load(Ordering::SeqCst)
    }

    /// Listens on the configured host and port (`start`); the port bound.
    pub async fn start(&self) -> Result<u16, GatewayError> {
        let host = self
            .state
            .config
            .host
            .clone()
            .filter(|host| !host.is_empty())
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let mut listener = TcpListener::bind((host.as_str(), self.state.config.port)).await?;
        let port = listener.local_addr()?.port();
        self.port.store(port, Ordering::SeqCst);

        let state = Arc::clone(&self.state);
        let shutdown = self.shutdown.clone();
        let accept = tokio::spawn(async move {
            loop {
                // One that cannot be accepted is said in the log, and the next is tried a moment
                // later.
                let (stream, _) = tokio::select! {
                    () = shutdown.cancelled() => break,
                    accepted = Listener::accept(&mut listener) => accepted,
                };
                let state = Arc::clone(&state);
                let shutdown = shutdown.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request| {
                        let state = Arc::clone(&state);
                        async move { Ok::<_, Infallible>(handle(&state, request).await) }
                    });
                    let connection = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service);
                    tokio::select! {
                        _ = connection => {}
                        // `closeAllConnections`: a stopped server drops its connections.
                        () = shutdown.cancelled() => {}
                    }
                });
            }
        });
        if let Ok(mut slot) = self.accept.lock() {
            *slot = Some(accept);
        }
        Ok(port)
    }

    /// Places no new call from now on, lets those in progress come to their end for up to
    /// `within`, and stops.
    pub async fn finish(&self, within: Duration) {
        let left = self.state.calls.finish(within).await;
        if left > 0 {
            tracing::warn!(
                "The gateway stops with {left} calls it placed in progress or not reported"
            );
        }
        self.stop().await;
    }

    /// Stops listening and drops every connection (`stop`).
    pub async fn stop(&self) {
        self.shutdown.cancel();
        let accept = self.accept.lock().ok().and_then(|mut slot| slot.take());
        if let Some(accept) = accept {
            let _ = accept.await;
        }
    }
}

impl Drop for SipVoiceGatewayServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn handle(state: &Arc<ServerState>, request: Request<Incoming>) -> Response<Full<Bytes>> {
    match route(state, request).await {
        Ok(response) => response,
        Err(error) => error_response(500, &scrub_sdp_crypto_keys(&error.to_string())),
    }
}

fn registration_of(state: &ServerState) -> SipRegistrationStatus {
    state
        .config
        .registrar
        .as_ref()
        .map_or_else(SipRegistrationStatus::disabled, SipRegistrar::status)
}

/// The engine that speaks, or "none".
fn engine_name(info: &TtsVoicesInfo) -> &'static str {
    info.active_engine.map_or("none", TtsBackendKind::as_str)
}

async fn inspect(state: &ServerState) -> Result<TtsVoicesInfo, GatewayError> {
    let tts = Arc::clone(&state.tts);
    tokio::task::spawn_blocking(move || tts.inspect())
        .await
        .map_err(|error| GatewayError::Message(error.to_string()))
}

/// Whether `/healthz` is asked about everything but the registration, in the words of Kubernetes'
/// own API server. A gateway from before this was here answers as without it.
fn leaves_out_registration(query: Option<&str>) -> bool {
    query.is_some_and(|query| {
        query
            .split('&')
            .any(|asked| asked == "exclude=registration")
    })
}

async fn route(
    state: &Arc<ServerState>,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, GatewayError> {
    let method = request.method().clone();
    let pathname = request.uri().path().to_string();

    if method == Method::GET && pathname == "/healthz" {
        let info = inspect(state).await?;
        let registration = registration_of(state);
        let degraded = registration.degraded && !leaves_out_registration(request.uri().query());
        let config = &state.config;
        let body = HealthBody {
            ok: !degraded,
            degraded: degraded.then_some(true),
            service: "oneuptime-sip-voice-gateway",
            tts_engine: engine_name(&info),
            piper_binary_available: info.piper_binary_available,
            tts_warning: info.warning,
            inbound_sip_enabled: config.inbound_sip_enabled,
            inbound_sip_port: config
                .inbound_sip_listen_port
                .filter(|port| config.inbound_sip_enabled && *port != 0),
            srtp_mode: config
                .default_sip
                .as_ref()
                .map_or("off", |sip| sip.srtp().as_str()),
            sip_registration: registration,
        };
        return Ok(json_response(if degraded { 503 } else { 200 }, &body));
    }

    if method == Method::GET && pathname == "/voices" {
        let info = inspect(state).await?;
        return Ok(json_response(
            200,
            &VoicesBody {
                ok: true,
                active_engine: engine_name(&info),
                piper_binary_available: info.piper_binary_available,
                piper_voices: info.piper_voices,
                orphaned_piper_voices: info.orphaned_piper_voices,
                espeak_available: info.espeak_available,
                warning: info.warning,
            },
        ));
    }

    if method != Method::POST {
        return Ok(error_response(404, "Not Found"));
    }

    let signature = signature_header(&request);
    let body = match Limited::new(request.into_body(), MAX_BODY_BYTES)
        .collect()
        .await
    {
        Ok(collected) => collected.to_bytes(),
        Err(error) => {
            if error
                .downcast_ref::<http_body_util::LengthLimitError>()
                .is_some()
            {
                return Ok(error_response(413, "Request body exceeds 1 MB limit."));
            }
            return Err(GatewayError::Message(error.to_string()));
        }
    };
    let raw_body = String::from_utf8_lossy(&body).into_owned();

    let secret = state
        .config
        .gateway_secret
        .as_deref()
        .filter(|secret| !secret.is_empty());
    if secret.is_none() {
        return Ok(error_response(
            503,
            "SIP Voice Gateway GATEWAY_SECRET is not configured.",
        ));
    }

    if !verify_gateway_signature(&raw_body, signature.as_deref(), secret) {
        return Ok(error_response(403, "Invalid HMAC signature."));
    }

    let parsed: Value =
        match serde_json::from_str(if raw_body.is_empty() { "{}" } else { &raw_body }) {
            Ok(value) => value,
            Err(_) => return Ok(error_response(400, "Invalid JSON payload.")),
        };
    // `JSON.parse(...) || {}`, and only an object's fields read as fields.
    let empty = Map::new();
    let fields = parsed.as_object().unwrap_or(&empty);

    if pathname == "/test" {
        let sip = resolve_sip_config(state.config.default_sip.as_ref(), fields.get("sip"))?;
        if sip_endpoint_has_ctl(&sip) {
            return Ok(error_response(
                400,
                "Invalid SIP parameter: control characters are not allowed.",
            ));
        }
        let client = SipClient::new(sip, Arc::clone(&state.tts));
        let ping = client.ping_options(5_000).await?;
        let body = TestBody {
            ok: ping.ok,
            status_code: ping.status_code,
            message: js::trim_string(&format!("SIP OPTIONS {} {}", ping.status_code, ping.reason)),
            sip_registration: registration_of(state),
        };
        return Ok(json_response(if ping.ok { 200 } else { 502 }, &body));
    }

    if pathname == "/call" {
        let (Some(to), Some(message)) = (
            truthy_string(fields.get("to")),
            truthy_string(fields.get("message")),
        ) else {
            return Ok(error_response(
                400,
                "Both \"to\" and \"message\" are required.",
            ));
        };
        let sip = resolve_sip_config(state.config.default_sip.as_ref(), fields.get("sip"))?;
        let from = truthy_string(fields.get("from"));
        let call_id =
            truthy_string(fields.get("callId")).unwrap_or_else(|| Uuid::new_v4().to_string());
        if sip_endpoint_has_ctl(&sip)
            || contains_sip_ctl(&call_id)
            || contains_sip_ctl(&to)
            || from.as_deref().is_some_and(contains_sip_ctl)
        {
            return Ok(error_response(
                400,
                "Invalid SIP parameter: control characters are not allowed.",
            ));
        }
        let status_callback_url = truthy_string(fields.get("statusCallbackUrl"));
        if let Some(url) = status_callback_url.as_deref() {
            if !is_valid_callback_url(url) {
                return Ok(error_response(
                    400,
                    "Invalid statusCallbackUrl: must be an http or https URL.",
                ));
            }
        }
        let english = fields.get("english").and_then(|english| {
            Some(InEnglish {
                message: truthy_string(english.get("message"))?,
                keypad: keypad_of(english.get("keypad")),
            })
        });
        let actions: Map<String, Value> = fields
            .get("actions")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for value in actions.values() {
            if let Some(url) = truthy_string(Some(value)) {
                if !is_valid_callback_url(&url) {
                    return Ok(error_response(
                        400,
                        "Invalid action callback URL: must be an http or https URL.",
                    ));
                }
            }
        }

        let Some(call) = state.calls.begin() else {
            return Ok(error_response(
                503,
                "The SIP voice gateway is stopping and takes no new calls.",
            ));
        };
        let calls = state.calls.clone();
        let secret = state.config.gateway_secret.clone();
        let on_dtmf: DtmfCallback = {
            let call_id = call_id.clone();
            let calls = calls.clone();
            Arc::new(move |digit: String| {
                let action_url = truthy_string(actions.get(&digit));
                let call_id = call_id.clone();
                let calls = calls.clone();
                let secret = secret.clone();
                Box::pin(async move {
                    if let Some(url) = action_url {
                        // The call is over once a key is pressed, whatever comes of it.
                        let telling = calls.go_on();
                        tokio::spawn(async move {
                            let _telling = telling;
                            let pressed = KeyPressed {
                                call_id: &call_id,
                                digit: &digit,
                            };
                            post_callback(&calls, &url, &pressed, secret.as_deref()).await;
                        });
                    }
                })
            })
        };

        let input = SipCallInput {
            call_id: Some(call_id.clone()),
            to,
            from,
            message,
            language: js::text_of(fields.get("language")),
            keypad: keypad_of(fields.get("keypad")),
            english,
            gateway_secret: state.config.gateway_secret.clone(),
            repeat_count: js::number_field(fields.get("repeatCount")),
            dtmf_timeout_ms: js::number_field(fields.get("dtmfTimeoutMs")),
            ring_timeout_ms: js::number_field(fields.get("ringTimeoutMs")),
            frame_interval_ms: js::number_field(fields.get("frameIntervalMs")),
            on_dtmf: Some(on_dtmf),
        };
        let client = SipClient::new(sip, Arc::clone(&state.tts)).among(&state.calls);
        let secret = state.config.gateway_secret.clone();

        if fields.get("sync").is_some_and(js::truthy) {
            let result = execute_call(
                &calls,
                &client,
                input,
                status_callback_url.as_deref(),
                secret.as_deref(),
            )
            .await?;
            return Ok(json_response(
                200,
                &CallBody {
                    ok: result.outcome == CallOutcome::Answered,
                    result: &result,
                },
            ));
        }

        // The call goes on after the 202.
        let placed_call_id = call_id.clone();
        tokio::spawn(async move {
            let _call = call;
            let placed = execute_call(
                &calls,
                &client,
                input,
                status_callback_url.as_deref(),
                secret.as_deref(),
            )
            .await;
            // The call never started: its transport to the PBX could not be
            // opened (a refused or timed-out connection, a certificate not
            // trusted, a host that does not resolve). The 202 is answered, so
            // the status callback is told it failed and why, else the app's
            // call would stay calling.
            if let (Err(error), Some(url)) = (placed, status_callback_url.as_deref()) {
                post_callback(
                    &calls,
                    url,
                    &StatusCallback {
                        call_id: &placed_call_id,
                        status: CallOutcome::Failed,
                        status_message: &error.to_string(),
                        sip_status_code: 0,
                        dtmf_digit: None,
                        key_is_answered: false,
                        duration_seconds: 0,
                    },
                    secret.as_deref(),
                )
                .await;
            }
        });
        return Ok(json_response(
            202,
            &CallingBody {
                ok: true,
                call_id: &call_id,
                status: "calling",
            },
        ));
    }

    Ok(error_response(404, "Not Found"))
}

/// Places the call, then tells the status callback how it went.
async fn execute_call(
    calls: &CallsInProgress,
    client: &SipClient,
    input: SipCallInput,
    status_callback_url: Option<&str>,
    secret: Option<&str>,
) -> Result<SipCallResult, GatewayError> {
    let result = client.place_call(input).await?;
    if let Some(url) = status_callback_url {
        post_callback(
            calls,
            url,
            &StatusCallback {
                call_id: &result.call_id,
                status: result.outcome,
                status_message: &result.status_message,
                sip_status_code: result.sip_status_code,
                dtmf_digit: result
                    .dtmf_digit
                    .as_deref()
                    .filter(|digit| !digit.is_empty()),
                key_is_answered: result.key_is_answered,
                duration_seconds: result.duration_seconds,
            },
            secret,
        )
        .await;
    }
    Ok(result)
}

/// Returns whether any SIP endpoint field interpolated into SIP headers or SDP contains
/// CR, LF, or NUL, or whether a non-empty `local_ip` is not a valid IP address.
fn sip_endpoint_has_ctl(sip: &SipEndpointConfig) -> bool {
    contains_sip_ctl(&sip.pbx_host)
        || sip.domain.as_deref().is_some_and(contains_sip_ctl)
        || sip.username.as_deref().is_some_and(contains_sip_ctl)
        || sip.from_number.as_deref().is_some_and(contains_sip_ctl)
        || sip.local_ip.as_deref().is_some_and(|ip| {
            contains_sip_ctl(ip) || (!ip.is_empty() && ip.parse::<IpAddr>().is_err())
        })
}

/// Posts `payload`, signed (`postCallback`). While OneUptime does not take it, it is sent again
/// behind what goes on here; a gateway that is stopped waits for that too.
async fn post_callback(
    calls: &CallsInProgress,
    url: &str,
    payload: &impl Serialize,
    secret: Option<&str>,
) {
    let Ok(raw_body) = serde_json::to_string(payload) else {
        return;
    };
    let report = Report {
        url: url.to_owned(),
        raw_body,
        secret: secret.map(str::to_owned),
    };
    if !report.is_settled().await {
        let telling = calls.go_on();
        tokio::spawn(async move {
            let _telling = telling;
            report.send_again().await
        });
    }
}

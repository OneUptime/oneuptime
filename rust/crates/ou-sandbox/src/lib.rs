//! Bounded zero-unsafe JavaScript execution sandbox (`ou-sandbox`) implementing
//! ADR-004, `VMRunner.ts`, and `VMHttpBridge.ts` parity bounds. The scripts run in QuickJS,
//! compiled to WebAssembly (`ou-js-engine`), behind the `ScriptEngineDriver` interface.

pub mod crypto_host;
pub mod error;
pub mod host;
pub mod http_bridge;
pub mod js;
mod script;
mod shared_memory;

#[cfg(any(test, feature = "testkit"))]
pub use crypto_host::generate_totp_code;
#[cfg(any(test, feature = "testkit"))]
pub use crypto_host::DefaultTotpProvider;
pub use crypto_host::{
    compute_hash_bytes, compute_hmac_bytes, random_bytes, random_bytes_size_error, random_int,
    random_uuid, HashAlgorithm, Hasher, TotpProvider, MAX_CRYPTO_INPUT_CHARS, MAX_RANDOM_BYTES,
    MAX_RANDOM_INT_RANGE,
};
pub use error::{sanitize_error_message, SandboxError, MAX_SCRIPT_ERROR_MESSAGE_LEN};
pub use host::{
    CapturedMetric, FuelTracker, HostRuntime, LogBuffer, MemoryTracker, TimerManager,
    DEADLINE_GRACE_MS, MAX_CAPTURED_METRICS, MAX_CONCURRENT_TIMERS, MAX_LOG_BYTES,
    MAX_LOG_CHARACTERS, MAX_LOG_MESSAGES, MAX_LOG_MESSAGE_CHARACTERS, MAX_METRIC_NAME_LEN,
};
#[cfg(any(test, feature = "testkit"))]
pub use http_bridge::resolve_effective_request_url;
pub use http_bridge::{
    validate_and_strip_config, AgentTlsOptions, BodyFailure, DisabledHttpBridge, DnsLookup,
    HttpBridge, HttpBridgeAnswer, HttpBridgeRequest, HttpBridgeResponse, HttpBudgetTracker,
    HttpCallSize, PinnedHttpBridge, SanitizedAxiosConfig, TokioDnsLookup, MAX_HTTP_CONFIG_BYTES,
    MAX_HTTP_REQUEST_BYTES, MAX_HTTP_RESPONSE_BYTES, MAX_HTTP_URL_BYTES, MAX_PENDING_HTTP_REQUESTS,
};

use async_trait::async_trait;
use ou_config::js_json::{JsObject, JsValue};
use ou_http_kit::{SsrfPolicy, TrustRoots};
use serde::{Deserialize, Serialize};
use shared_memory::Share;
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;

/// Default script wall-clock timeout (`5,000 ms`).
pub const DEFAULT_SCRIPT_TIMEOUT_MS: u64 = 5_000;
/// The least memory a script can be given (`32 MiB`, ADR-004).
#[cfg(any(test, feature = "testkit"))]
pub const MIN_MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// The most memory a script can be given (`128 MiB`, ADR-004): what Node's isolate had
/// (`VMRunner.ts`), and what the guides to monitors and runbooks say.
pub const MAX_MEMORY_LIMIT_BYTES: usize = 128 * 1024 * 1024;
/// The memory a script has unless its caller says otherwise (`128 MiB`).
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = MAX_MEMORY_LIMIT_BYTES;
/// How many steps a script may take unless its caller says otherwise: any number. Its time limit ends
/// it, as in Node.js.
pub const DEFAULT_FUEL_LIMIT: u64 = u64::MAX;

/// Per-invocation options configuring timeouts, budgets, and host capabilities.
#[derive(Debug, Clone)]
pub struct SandboxOptions {
    /// Cloned JSON arguments exposed to the script as `args`, their keys in this order.
    pub args: JsValue,
    /// Per-script wall-clock timeout in milliseconds.
    pub script_timeout_ms: u64,
    /// Optional remaining workflow budget in milliseconds (`min(script, remaining)` applies).
    pub remaining_workflow_ms: Option<u64>,
    /// How many steps the script may take (`u64::MAX`: any number): a call is one, a turn of a loop
    /// one or two.
    pub fuel_limit: u64,
    /// Per-invocation heap memory ceiling in bytes: `128 MiB` for a
    /// workflow's, a monitor's and a Runner's script alike (ADR-004).
    pub memory_limit_bytes: usize,
    /// SSRF policy applied by the default `PinnedHttpBridge`.
    pub http_policy: SsrfPolicy,
    /// Optional custom `HttpBridge` overriding the default `PinnedHttpBridge`.
    pub http_bridge: Option<Arc<dyn HttpBridge>>,
    /// The monitor's one-time code (TOTP) secrets, behind
    /// `oneuptime.getTotpCode(name)`. Without them `getTotpCode` fails, as in
    /// `VMRunner`, saying it works only in a monitor's script.
    pub totp_provider: Option<Arc<dyn TotpProvider>>,
    /// The sentence the default bridge's refusal of a private network address
    /// ends with, saying what can reach one (`VMRunner`'s
    /// `privateNetworkHint`, decided by the caller; it starts with a space).
    /// Empty, the refusal ends at "is not allowed."
    pub private_network_hint: String,
    /// The project whose script it is, if any: what memory there is for the
    /// scripts of a process goes first to the project that has least of it.
    pub project_id: Option<String>,
    /// The certificates the default bridge's HTTPS servers must chain to:
    /// this process's (the web PKI's roots and those of the file
    /// `NODE_EXTRA_CA_CERTS` names), or a Runner's, which are Node's Runner's.
    pub trust_roots: TrustRoots,
}

impl Default for SandboxOptions {
    fn default() -> Self {
        Self {
            args: JsObject::new().into(),
            script_timeout_ms: DEFAULT_SCRIPT_TIMEOUT_MS,
            remaining_workflow_ms: None,
            fuel_limit: DEFAULT_FUEL_LIMIT,
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            http_policy: SsrfPolicy::default(),
            http_bridge: None,
            totp_provider: None,
            private_network_hint: String::new(),
            project_id: None,
            trust_roots: TrustRoots::of_process(),
        }
    }
}

impl SandboxOptions {
    /// Disables outbound HTTP (`axios`, `http`, `https`) and Tokio socket I/O for
    /// pure-expression sandboxes (such as monitor JavaScript Expression criteria).
    pub fn without_http(mut self) -> Self {
        self.http_bridge = Some(Arc::new(DisabledHttpBridge));
        self
    }

    /// Validates and sets a production ADR-004 memory budget within `32 MiB..=128 MiB`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_adr004_memory_limit(mut self, bytes: usize) -> Result<Self, SandboxError> {
        if !(MIN_MEMORY_LIMIT_BYTES..=MAX_MEMORY_LIMIT_BYTES).contains(&bytes) {
            return Err(SandboxError::InvalidConfiguration(format!(
                "ADR-004 memory budget must be within {MIN_MEMORY_LIMIT_BYTES}..={MAX_MEMORY_LIMIT_BYTES} bytes, got {bytes}"
            )));
        }
        self.memory_limit_bytes = bytes;
        Ok(self)
    }

    /// Computes the effective wall-clock timeout `min(script_timeout_ms, remaining_workflow_ms)`.
    /// Returns `SandboxError::Timeout` immediately if `remaining_workflow_ms == Some(0)`.
    pub fn effective_timeout_ms(&self) -> Result<u64, SandboxError> {
        let base = if self.script_timeout_ms == 0 {
            DEFAULT_SCRIPT_TIMEOUT_MS
        } else {
            self.script_timeout_ms
        };
        match self.remaining_workflow_ms {
            Some(0) => Err(SandboxError::Timeout { timeout_ms: 0 }),
            Some(rem) => Ok(base.min(rem).max(1)),
            None => Ok(base),
        }
    }
}

/// Complete outcome of a bounded sandbox execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxResult {
    /// Serialized JSON return value (`null` if undefined or on error), its keys in the
    /// script's order.
    pub return_value: JsValue,
    /// Whether the script returned a value JSON can write, `null` included:
    /// `VMRunner`'s `returnValue` is `undefined` otherwise (no return,
    /// `undefined`, a function), and a caller such as the Runner's JavaScript
    /// step reports a return only when there is one.
    #[serde(default)]
    pub has_return_value: bool,
    /// Captured `console.log` messages (`VMRunner`'s caps: 1,000 messages,
    /// 500,000 characters, 1,000,000 UTF-8 bytes).
    pub log_messages: Vec<String>,
    /// Captured `oneuptime.captureMetric` entries (max 100).
    pub captured_metrics: Vec<CapturedMetric>,
    /// Sanitized script error message if execution threw, timed out, or exceeded a cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_error: Option<String>,
    /// Whether the run ended on an error of the engine's own, which says
    /// nothing of the script.
    #[serde(default)]
    pub has_engine_stopped: bool,
    /// Whether the script did not get to its end: it passed a limit, got no
    /// memory, or the engine failed. What it would have come to, nobody knows.
    #[serde(default)]
    pub was_cut_short: bool,
    /// Total fuel steps consumed during execution.
    pub fuel_consumed: u64,
    /// Peak tracked memory footprint in bytes.
    pub peak_memory_bytes: usize,
    /// Elapsed wall-clock execution duration in milliseconds, without
    /// [`waited_ms`](Self::waited_ms).
    pub elapsed_ms: u64,
    /// How long the script waited for memory that other scripts held.
    #[serde(default)]
    pub waited_ms: u64,
}

/// What runs scripts (ADR-004). [`QuickJsDriver`] does.
#[async_trait]
pub trait ScriptEngineDriver: Send + Sync + Debug {
    /// Short identifier of the underlying engine (`"quickjs-wasm"`).
    fn engine_name(&self) -> &'static str;

    /// Executes `code` under `options`, returning a [`SandboxResult`] or hard engine error.
    async fn execute(
        &self,
        code: &str,
        options: SandboxOptions,
    ) -> Result<SandboxResult, SandboxError>;
}

/// Runs scripts in QuickJS, compiled to WebAssembly (`ou-js-engine`).
#[derive(Debug, Default, Clone, Copy)]
pub struct QuickJsDriver;

#[async_trait]
impl ScriptEngineDriver for QuickJsDriver {
    fn engine_name(&self) -> &'static str {
        "quickjs-wasm"
    }

    async fn execute(
        &self,
        code: &str,
        options: SandboxOptions,
    ) -> Result<SandboxResult, SandboxError> {
        let timeout_ms = options.effective_timeout_ms()?;
        let engine = script::engine().await?;
        let share = Share::new(
            options.project_id.unwrap_or_default(),
            options.remaining_workflow_ms.map(Duration::from_millis),
        );
        let http_bridge = options.http_bridge.unwrap_or_else(|| {
            Arc::new(
                PinnedHttpBridge::new(options.http_policy.clone())
                    .with_private_network_hint(options.private_network_hint)
                    .with_trust_roots(options.trust_roots),
            )
        });
        let host = HostRuntime::new(
            timeout_ms,
            options.fuel_limit,
            options.memory_limit_bytes,
            options.http_policy,
            Some(http_bridge),
            options.totp_provider,
        );
        let host = Arc::new(host.with_share(share));
        let exec_res = script::execute(engine, code, &options.args, Arc::clone(&host)).await;
        let elapsed_ms = host.elapsed().as_millis() as u64;
        let waited_ms = host.memory.waited().as_millis() as u64;
        let log_messages = host.logs.lock().messages();
        let captured_metrics = std::mem::take(&mut *host.metrics.lock());
        let fuel_consumed = host.fuel.consumed();
        let peak_memory_bytes = host.memory.peak_bytes();

        match exec_res {
            Ok(return_value) => Ok(SandboxResult {
                has_return_value: return_value.is_some(),
                return_value: return_value.unwrap_or_default(),
                log_messages,
                captured_metrics,
                script_error: None,
                has_engine_stopped: false,
                was_cut_short: false,
                fuel_consumed,
                peak_memory_bytes,
                elapsed_ms,
                waited_ms,
            }),
            Err(err) => Ok(SandboxResult {
                return_value: JsValue::Null,
                has_return_value: false,
                log_messages,
                captured_metrics,
                script_error: Some(sanitize_error_message(&script_error_message(&err))),
                has_engine_stopped: err == SandboxError::EngineStopped,
                was_cut_short: err.has_cut_the_script_short(),
                fuel_consumed,
                peak_memory_bytes,
                elapsed_ms,
                waited_ms,
            }),
        }
    }
}

/// High-level sandbox runner facade delegating to a configured [`ScriptEngineDriver`].
#[derive(Debug, Clone)]
pub struct SandboxRunner {
    driver: Arc<dyn ScriptEngineDriver>,
}

impl Default for SandboxRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl SandboxRunner {
    /// Creates a runner that uses [`QuickJsDriver`].
    pub fn new() -> Self {
        Self {
            driver: Arc::new(QuickJsDriver),
        }
    }

    /// Creates a runner backed by a custom [`ScriptEngineDriver`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_driver(driver: Arc<dyn ScriptEngineDriver>) -> Self {
        Self { driver }
    }

    /// Returns the active driver name.
    #[cfg(any(test, feature = "testkit"))]
    pub fn engine_name(&self) -> &'static str {
        self.driver.engine_name()
    }

    /// Executes `code` under `options`, matching `VMRunner.runCodeInSandbox` by returning a
    /// [`SandboxResult`] with `script_error` populated rather than panicking or rejecting.
    pub async fn run_code(&self, code: &str, options: SandboxOptions) -> SandboxResult {
        match self.driver.execute(code, options).await {
            Ok(result) => result,
            Err(err) => SandboxResult {
                return_value: JsValue::Null,
                has_return_value: false,
                log_messages: Vec::new(),
                captured_metrics: Vec::new(),
                script_error: Some(sanitize_error_message(&script_error_message(&err))),
                has_engine_stopped: err == SandboxError::EngineStopped,
                was_cut_short: err.has_cut_the_script_short(),
                fuel_consumed: 0,
                peak_memory_bytes: 0,
                elapsed_ms: 0,
                waited_ms: 0,
            },
        }
    }
}

/// The message VMRunner reports `error` by: a script that does not compile
/// by the compiler's message alone, as `error.message` has it.
fn script_error_message(error: &SandboxError) -> String {
    match error {
        SandboxError::SyntaxError(message) => message.clone(),
        other => other.to_string(),
    }
}

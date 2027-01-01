use super::*;
use crate::runner_runtime::TRUNCATED_OUTPUT_MARKER;
use ou_config::js_json::{self, JsValue};
use ou_http_kit::{clean_header_name, clean_header_value, url_encoded_form};

// ============================================================================
// Pluggable Queue & Worker-Side Step Backends
// ============================================================================

/// Queue abstraction for dispatching immediate & delayed `Runbook` queue jobs
/// (backed by `ou_jobs::PgJobQueue` in production and `InMemoryRunbookQueue` in tests).
#[async_trait]
pub trait RunbookQueueDispatcher: Send + Sync + std::fmt::Debug {
    /// Enqueues an execution check/resume job with optional `delay`.
    async fn enqueue(&self, job: QueuedRunbookJob) -> Result<(), String>;

    /// Whether this dispatcher writes directly to PostgreSQL's `ou_jobs` table, allowing
    /// [`crate::RunbookExecutionEngine::start_execution_by`] to insert the `RunbookExecution`
    /// row and enqueue its `Runbook:Execute` job in a single database transaction (#21717).
    fn uses_pg_jobs_table(&self) -> bool {
        false
    }
}

/// Production queue dispatcher backed by `ou_jobs::PgJobQueue` (ADR-002).
#[derive(Debug, Clone)]
pub struct PgRunbookQueueDispatcher {
    pg_queue: ou_jobs::PgJobQueue,
}

impl PgRunbookQueueDispatcher {
    /// Wraps a `PgJobQueue` for Runbook execution & delayed Runner check-backs.
    pub fn new(pg_queue: ou_jobs::PgJobQueue) -> Self {
        Self { pg_queue }
    }

    /// Converts a `QueuedRunbookJob` into an `ou_jobs::EnqueueJob` targeting the `"Runbook"` queue.
    pub fn to_enqueue_job(job: &QueuedRunbookJob) -> ou_jobs::EnqueueJob {
        ou_jobs::runbook_execution_job(job.runbook_execution_id, job.enqueued_at, job.delay)
    }
}

#[async_trait]
impl RunbookQueueDispatcher for PgRunbookQueueDispatcher {
    async fn enqueue(&self, job: QueuedRunbookJob) -> Result<(), String> {
        let enq = Self::to_enqueue_job(&job);
        self.pg_queue
            .enqueue(&enq)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn uses_pg_jobs_table(&self) -> bool {
        true
    }
}

/// In-memory queue dispatcher supporting failure injection for rollback tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryRunbookQueue {
    jobs: RwLock<Vec<QueuedRunbookJob>>,
    fail_next: RwLock<Option<String>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryRunbookQueue {
    /// Creates an empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Injects a one-shot dispatch failure to verify CAS rollback behavior.
    pub fn fail_next_enqueue(&self, reason: impl Into<String>) {
        *self.fail_next.write() = Some(reason.into());
    }

    /// Returns a snapshot of all enqueued jobs.
    pub fn snapshot(&self) -> Vec<QueuedRunbookJob> {
        self.jobs.read().clone()
    }

    /// Drains all enqueued jobs.
    pub fn drain(&self) -> Vec<QueuedRunbookJob> {
        std::mem::take(&mut *self.jobs.write())
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl RunbookQueueDispatcher for InMemoryRunbookQueue {
    async fn enqueue(&self, job: QueuedRunbookJob) -> Result<(), String> {
        if let Some(err) = self.fail_next.write().take() {
            return Err(err);
        }
        self.jobs.write().push(job);
        Ok(())
    }
}

/// Execution context passed to [`WorkerStepExecutor::execute_ai_step_with_context`] so real
/// LLM-backed executors have the project, linked incident/alert/maintenance, actor, and prior
/// step outputs needed by Node's `AIStepExecutor` (`#14460`).
#[derive(Debug, Clone)]
pub struct AiStepExecutionContext<'a> {
    /// Owning project ID.
    pub project_id: Uuid,
    /// Runbook ID.
    pub runbook_id: Uuid,
    /// Runbook execution ID.
    pub execution_id: Uuid,
    /// Snapshot of runbook name.
    pub runbook_name: &'a str,
    /// Linked incident, if any.
    pub incident_id: Option<Uuid>,
    /// Linked alert, if any.
    pub alert_id: Option<Uuid>,
    /// Linked scheduled maintenance, if any.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// User who triggered the runbook, if any.
    pub triggered_by_user_id: Option<Uuid>,
    /// Earlier step states in this execution (ordered).
    pub previous_steps: &'a [RunbookStepExecutionState],
}

/// Execution context passed to [`WorkerStepExecutor::execute_http_step_with_context`] so
/// worker-side HTTP request steps resolve `{{global.variables.*}}` and `{{local.variables.*}}`
/// with server access (`RunbookVariableAccess::Server`) and redact resolved secrets from
/// recorded responses and error messages.
#[derive(Debug, Clone)]
pub struct HttpStepExecutionContext {
    /// Owning project ID.
    pub project_id: Uuid,
    /// Runbook ID (for `{{local.variables.*}}`).
    pub runbook_id: Uuid,
    /// Loaded runbook variable records for this project/runbook.
    pub variable_records: Vec<RunbookVariableRecord>,
    /// Error encountered while loading runbook variables from storage, if any.
    pub variable_load_error: Option<String>,
}

/// Worker-side executor for `HttpRequest` and `AI` runbook steps.
///
/// Each returns what Node's step executors return (`StepRunResult`): whether
/// the step succeeded, its output and, for a failure, why - a failed HTTP
/// step keeps the response it got as its output.
#[async_trait]
pub trait WorkerStepExecutor: Send + Sync + std::fmt::Debug {
    /// Executes an SSRF-guarded HTTP request step without runbook execution context.
    async fn execute_http_step(&self, step: &RunbookStep) -> RunnerJobResult;
    /// Executes an SSRF-guarded HTTP request step with full runbook variable context (`#16421`).
    async fn execute_http_step_with_context(
        &self,
        _ctx: &HttpStepExecutionContext,
        step: &RunbookStep,
    ) -> RunnerJobResult {
        self.execute_http_step(step).await
    }
    /// Executes an agentic AI step without extra execution context.
    async fn execute_ai_step(
        &self,
        step: &RunbookStep,
        inputs: &Map<String, Value>,
    ) -> RunnerJobResult;
    /// Executes an agentic AI step with full execution context (`#14460`).
    async fn execute_ai_step_with_context(
        &self,
        _ctx: &AiStepExecutionContext<'_>,
        step: &RunbookStep,
        inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        self.execute_ai_step(step, inputs).await
    }
    /// Executes an agentic AI step with full execution context, and with what started the run
    /// (`AIStepExecutor.ts`, `A4-T6-11`).
    async fn execute_ai_step_with_trigger(
        &self,
        ctx: &AiStepExecutionContext<'_>,
        _trigger_type: Option<&RunbookTriggerType>,
        _trigger_details: Option<&Map<String, Value>>,
        step: &RunbookStep,
        inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        self.execute_ai_step_with_context(ctx, step, inputs).await
    }
}

/// The most of an answer an HTTP step reads (10 MiB), Node's
/// `HTTP_STEP_MAX_RESPONSE_BYTES` (StepExecutors.ts).
pub const HTTP_STEP_MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

/// What a step's output keeps (50 000 bytes), Node's `MAX_OUTPUT_BYTES`
/// (StepExecutors.ts).
pub const MAX_STEP_OUTPUT_BYTES: usize = 50_000;

/// Node's `truncate` (StepExecutors.ts): the first `MAX_STEP_OUTPUT_BYTES`
/// bytes, a character they cut in two read as U+FFFD as Node's decoder
/// reads it, and a note that the rest was cut.
pub fn truncate_step_output(text: &str) -> String {
    if text.len() <= MAX_STEP_OUTPUT_BYTES {
        return text.to_string();
    }
    format!(
        "{}\n... [output truncated]",
        String::from_utf8_lossy(&text.as_bytes()[..MAX_STEP_OUTPUT_BYTES])
    )
}

/// A step header's value as axios sends it (AxiosHeaders): text as
/// written, a number or `true` as its text, a list as one header line per
/// item, an object as JavaScript writes one; `null` and `false` are not
/// sent.
fn header_values(value: &Value) -> Vec<String> {
    match value {
        Value::Null | Value::Bool(false) => Vec::new(),
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items.iter().flat_map(header_values).collect(),
        Value::Object(_) => vec!["[object Object]".to_string()],
        Value::Bool(true) | Value::Number(_) => vec![value.to_string()],
    }
}

/// A step that failed before it produced any output.
pub(super) fn failed_step_result(error_message: String) -> RunnerJobResult {
    RunnerJobResult {
        success: false,
        output: String::new(),
        structured_output: None,
        exit_code: None,
        error_message: Some(error_message),
    }
}

/// Repeated response headers whose later copies Node's http module drops
/// (`matchKnownFields`, lib/_http_incoming.js).
const SINGLE_VALUE_RESPONSE_HEADERS: &[&str] = &[
    "content-type",
    "content-length",
    "user-agent",
    "referer",
    "host",
    "authorization",
    "proxy-authorization",
    "if-modified-since",
    "if-unmodified-since",
    "from",
    "location",
    "max-forwards",
    "retry-after",
    "etag",
    "last-modified",
    "server",
    "age",
    "expires",
];

/// The response headers as Node's `JSON.stringify(response.headers, null, 2)`
/// writes them: in the order they came, a value read as Latin-1, cookies to
/// be set as a list, and a repeated header as Node's http module folds it.
fn describe_response_headers(headers: &HeaderMap) -> String {
    let json_text = |text: &str| Value::String(text.to_string()).to_string();
    let entries: Vec<String> = headers
        .keys()
        .map(|name| {
            let values: Vec<String> = headers
                .get_all(name)
                .iter()
                .map(|value| {
                    value
                        .as_bytes()
                        .iter()
                        .map(|&byte| char::from(byte))
                        .collect()
                })
                .collect();
            let value_json = match name.as_str() {
                "set-cookie" => {
                    let items: Vec<String> = values.iter().map(|v| json_text(v)).collect();
                    format!("[\n    {}\n  ]", items.join(",\n    "))
                }
                single if SINGLE_VALUE_RESPONSE_HEADERS.contains(&single) => {
                    json_text(values.first().map(String::as_str).unwrap_or_default())
                }
                "cookie" => json_text(&values.join("; ")),
                _ => json_text(&values.join(", ")),
            };
            format!("  {}: {value_json}", json_text(name.as_str()))
        })
        .collect();
    if entries.is_empty() {
        return "{}".to_string();
    }
    format!("{{\n{}\n}}", entries.join(",\n"))
}

/// How much of a response body is described (1 MiB). It is more than the output keeps, because
/// the secrets are taken out first and `[REDACTED]` can be far shorter than they are.
const MAX_DESCRIBED_BODY_BYTES: usize = 1024 * 1024;

/// The response body as axios hands it to Node's step: text that parses as
/// JSON is parsed - a JSON string is the text it holds, anything else is
/// laid out with two-space indents as `JSON.stringify(data, null, 2)` does,
/// keeping the server's key order - and any other text is as it came. Of a
/// long one the beginning, and the note that the rest was cut.
fn describe_response_body(body: &str) -> String {
    let mut text = match js_json::parse(body) {
        Some(JsValue::String(text)) => text,
        Some(parsed) => js_json::stringify_indented_head(&parsed, MAX_DESCRIBED_BODY_BYTES),
        None => body.to_string(),
    };
    if text.len() > MAX_DESCRIBED_BODY_BYTES {
        text.truncate(text.floor_char_boundary(MAX_DESCRIBED_BODY_BYTES));
        text.push_str(TRUNCATED_OUTPUT_MARKER);
    }
    text
}

/// Default worker-side executor using `ou-http-kit` with strict SSRF & DNS-pinning.
#[derive(Debug, Default)]
pub struct DefaultWorkerStepExecutor {
    /// Outbound SSRF policy (blocks private/loopback/link-local/metadata by default).
    pub ssrf_policy: SsrfPolicy,
    /// Optional DNS override resolver for testing pinned sockets.
    pub fixed_ips: Option<Vec<IpAddr>>,
    /// This server's version, which its requests say as their `User-Agent`.
    pub app_version: String,
}

/// What an HTTP step reads when it does not say so itself, as axios asks for it.
const DEFAULT_ACCEPT: &str = "application/json, text/plain, */*";
/// What the body of a POST, PUT or PATCH is called when it is not JSON and the step does not say.
const FORM_CONTENT_TYPE: &str = "application/x-www-form-urlencoded";

impl DefaultWorkerStepExecutor {
    /// Whether a step is told what its host's name resolved to, as Node's EgressGuard decides
    /// it: only where private networks are open to steps (a self-hosted install, whose operator
    /// runs the network). Elsewhere every failure reads the same, so the answer cannot be used
    /// to map internal names.
    fn tells_addresses(&self) -> bool {
        self.ssrf_policy.allow_private_networks && !self.ssrf_policy.opaque_errors
    }

    /// Why an HTTP step's host name did not resolve. The resolver's own words are this host's,
    /// not Node's.
    fn unresolvable_host_message(&self, host: &str, err: &std::io::Error) -> String {
        if self.tells_addresses() {
            format!("Could not resolve runbook http step host {host}: {err}")
        } else {
            format!("Runbook HTTP step host {host} could not be reached.")
        }
    }

    /// Why an HTTP step may not call the host of `url`, which resolved to `ips`, in the words of
    /// Node's EgressGuard.
    fn refused_host_message(&self, url: &url::Url, ips: &[IpAddr]) -> String {
        let host = url.host_str().unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let blocked = |ip: IpAddr| {
            let refusal = check_address(ip, !self.ssrf_policy.allow_private_networks)?;
            Some((ip, refusal.reason))
        };
        if let Some((ip, reason)) = host.parse().ok().and_then(blocked) {
            return format!("Runbook HTTP step host {ip} is not allowed: {reason}.");
        }
        if !self.tells_addresses() {
            return format!("Runbook HTTP step host {host} could not be reached.");
        }
        match ips.iter().copied().find_map(blocked) {
            Some((ip, reason)) => format!(
                "Runbook HTTP step host {host} resolves to {ip}, which is not allowed: {reason}."
            ),
            None => format!("Runbook HTTP step host {host} is not allowed."),
        }
    }

    /// The headers of a step's request as axios sends them: the step's own, from an object
    /// (`payload.headers`) or the Dashboard's JSON text (`config.headersJson`), and for a step
    /// that does not name them who asks, what it reads and what its body is (#17044). A header
    /// given as `null` or `false` is not sent. A name or value Node's http module will not send
    /// fails the step, in its words.
    fn request_headers(&self, payload: &Value, method: &Method) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::new();
        let mut named = HashSet::new();
        let headers_json = payload.get("headersJson").and_then(Value::as_str);
        let parsed = match headers_json.map(str::trim).filter(|json| !json.is_empty()) {
            Some(json) => match serde_json::from_str::<Value>(json) {
                Ok(Value::Object(headers)) => Some(headers),
                Ok(_) => {
                    return Err("Invalid headers JSON: headers must be a JSON object.".to_string())
                }
                Err(err) => return Err(format!("Invalid headers JSON: {err}")),
            },
            None => None,
        };
        let own = payload.get("headers").and_then(Value::as_object);
        for (name, value) in own.or(parsed.as_ref()).into_iter().flatten() {
            let values = header_values(value);
            let header = match clean_header_name(name) {
                Ok(Some(header)) => header,
                Ok(None) => continue,
                Err(_) if values.is_empty() => continue,
                Err(err) => return Err(err),
            };
            // A later header of the same name replaces an earlier one.
            headers.remove(&header);
            for text in values {
                headers.append(header.clone(), clean_header_value(&text));
            }
            named.insert(header);
        }

        // Node parses a body that is JSON, and axios calls an object or an array JSON.
        let body = payload.get("body").and_then(Value::as_str);
        let is_json = body
            .and_then(js_json::parse)
            .is_some_and(|body| body.is_object_like());
        let content_type = match *method {
            _ if is_json => Some("application/json"),
            Method::POST | Method::PUT | Method::PATCH => Some(FORM_CONTENT_TYPE),
            _ => None,
        };
        let user_agent = HeaderValue::from_str(&outbound_user_agent(&self.app_version));
        for (header, value) in [
            (ACCEPT, Some(HeaderValue::from_static(DEFAULT_ACCEPT))),
            (USER_AGENT, user_agent.ok()),
            (CONTENT_TYPE, content_type.map(HeaderValue::from_static)),
        ] {
            if let Some(value) = value.filter(|_| !named.contains(&header)) {
                headers.insert(header, value);
            }
        }
        Ok(headers)
    }

    /// Node's `runHttpStep`: resolves runbook variables with server access, checks
    /// certificate settings, sends the request once with redirects refused and SSRF pinning,
    /// and redacts resolved secrets from recorded responses and errors before truncation.
    async fn send_http_step(
        &self,
        step: &RunbookStep,
        ctx: Option<&HttpStepExecutionContext>,
    ) -> Result<RunnerJobResult, String> {
        let references = get_http_step_variable_references(&step.payload);
        let (payload, secret_values) = if references.is_empty() {
            (step.payload.clone(), Vec::new())
        } else {
            let Some(ctx) = ctx else {
                return Err(HTTP_STEP_VARIABLES_OUTSIDE_RUN_MESSAGE.to_string());
            };
            if ctx.variable_load_error.is_some() {
                return Err(HTTP_STEP_VARIABLES_UNREAD_MESSAGE.to_string());
            }
            let resolution = resolve_runbook_variables(
                ctx.project_id,
                Some(ctx.runbook_id),
                &references,
                RunbookVariableAccess::Server,
                &ctx.variable_records,
            );
            if !resolution.problems.is_empty() {
                return Err(describe_runbook_variable_problems(&resolution.problems));
            }
            let texts = get_http_step_variable_texts(&step.payload);
            if let Some(refusal) = resolution.refusal_of_long_values(&texts) {
                return Err(refusal);
            }
            let filled = fill_http_step_payload(&step.payload, |reference| {
                resolution
                    .variables
                    .get(&reference.key())
                    .map(|resolved| resolved.value.as_str())
            });
            (filled, resolution.secret_values)
        };
        let redact = |text: &str| redact_http_step_secrets(text, &secret_values);

        // Validate certificate settings (after variable substitution for caCertificate)
        // before parsing or contacting any remote host.
        let cert_settings = get_http_step_certificate_settings(&payload);
        let ca_variable = get_http_step_ca_certificate_variable(&step.payload);
        if let Some(refusal) =
            get_http_step_ca_certificate_run_refusal(&cert_settings, ca_variable.as_ref())
        {
            return Err(redact(&refusal));
        }

        // The target as Node's EgressGuard.assertUrlAllowed reads it, in its
        // words for the label "Runbook HTTP step".
        let url_str = payload
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if url_str.is_empty() {
            return Err("Runbook HTTP step URL is required.".to_string());
        }
        let parsed = url::Url::parse(url_str)
            .map_err(|_| redact(&format!("Invalid runbook http step URL: {url_str}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(redact(&format!(
                "Runbook HTTP step URL must use http or https (got {}).",
                parsed.scheme()
            )));
        }
        // The method as axios sends it: upper-cased, GET when unset.
        let method_str = payload
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("GET")
            .to_uppercase();
        let method = Method::from_bytes(method_str.as_bytes()).map_err(|_| {
            redact(&format!(
                "Method must be a valid HTTP token [\"{method_str}\"]"
            ))
        })?;

        let ips: Vec<IpAddr> = match (&self.fixed_ips, parsed.host()) {
            (Some(fixed), _) => fixed.clone(),
            (None, Some(url::Host::Domain(domain))) => {
                if self.ssrf_policy.validate_hostname(domain).is_err() {
                    return Err(redact(&self.refused_host_message(&parsed, &[])));
                }
                let port = parsed.port_or_known_default().unwrap_or(80);
                tokio::net::lookup_host((domain, port))
                    .await
                    .map_err(|err| redact(&self.unresolvable_host_message(domain, &err)))?
                    .map(|sa| sa.ip())
                    .collect()
            }
            // An address is checked by the SSRF policy as written. An http(s)
            // URL always has a host - the parser refuses one without - so
            // Node's "Runbook HTTP step host is required." cannot arise here.
            (None, _) => Vec::new(),
        };

        let headers = self
            .request_headers(&payload, &method)
            .map_err(|refusal| redact(&refusal))?;
        let is_form = headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .is_some_and(|media| media.trim().eq_ignore_ascii_case(FORM_CONTENT_TYPE));
        // The body goes as it is written rather than read and written again, so the order of its
        // keys stays the author's. When `Content-Type` asks for a URL-encoded form and the body
        // is a JSON object/array, encode it as form fields matching axios's `transformRequest`.
        let body = match payload.get("body").and_then(Value::as_str) {
            Some(text) if is_form => match js_json::parse(text) {
                Some(parsed) if parsed.is_object_like() => {
                    let encoded = url_encoded_form(&parsed)
                        .map_err(|_| "Request form body exceeded the allowed size.".to_string())?;
                    Some(bytes::Bytes::from(encoded))
                }
                _ => Some(bytes::Bytes::from(text.to_owned())),
            },
            Some(text) => Some(bytes::Bytes::from(text.to_owned())),
            None => None,
        };

        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: Duration::from_millis(resolve_step_timeout_ms(step.timeout_in_ms)),
            max_response_bytes: HTTP_STEP_MAX_RESPONSE_BYTES,
            ..RetryConfig::default()
        };

        let mut tls_options = TlsOptions::default();
        let certificate_check = if cert_settings.skips_certificate_checks {
            StepCertificateCheck::Skipped
        } else if let Some(ca_pem) = cert_settings.ca_certificate {
            tls_options.ca_pems = Some(vec![ca_pem]);
            StepCertificateCheck::ByItsCa(ca_variable.as_ref().map(|variable| StepCaVariable {
                name: &variable.name,
                kept_under: variable.kept_under(),
            }))
        } else {
            StepCertificateCheck::AsEveryRequest
        };

        let request = PinnedRequest {
            method,
            url: url_str,
            resolved_ips: ips.clone(),
            headers,
            body,
            certificate_check: certificate_check.into(),
            tls_options,
        };
        let asked_at = tokio::time::Instant::now();
        let resp = match request.send(&self.ssrf_policy, &retry).await {
            Ok(resp) => resp,
            Err(PinnedRequestError::Ssrf(_)) => {
                return Err(redact(&self.refused_host_message(&parsed, &ips)))
            }
            Err(error) => {
                let step = StepRequest {
                    url: &parsed,
                    time_limit: retry.request_timeout,
                    certificate_check,
                };
                let failure = step.failure(&error, asked_at.elapsed());
                return Err(redact(&failure.to_string()));
            }
        };

        // Redact secrets BEFORE truncating so a secret straddling the 50 KB
        // boundary cannot leak its prefix. Of one that the body's own cut went
        // through, the redaction takes out the beginning.
        let raw_output = format!(
            "Status: {} {}\nHeaders: {}\nBody: {}",
            resp.status.as_u16(),
            resp.status.canonical_reason().unwrap_or_default(),
            describe_response_headers(&resp.headers),
            describe_response_body(&String::from_utf8_lossy(&resp.body)),
        );
        let output = truncate_step_output(&redact(&raw_output));
        let status = resp.status.as_u16();
        Ok(RunnerJobResult {
            success: (200..400).contains(&status),
            output,
            structured_output: None,
            exit_code: None,
            error_message: (!(200..400).contains(&status)).then(|| format!("HTTP {status}")),
        })
    }
}

#[async_trait]
impl WorkerStepExecutor for DefaultWorkerStepExecutor {
    async fn execute_http_step(&self, step: &RunbookStep) -> RunnerJobResult {
        self.send_http_step(step, None)
            .await
            .unwrap_or_else(failed_step_result)
    }

    async fn execute_http_step_with_context(
        &self,
        ctx: &HttpStepExecutionContext,
        step: &RunbookStep,
    ) -> RunnerJobResult {
        self.send_http_step(step, Some(ctx))
            .await
            .unwrap_or_else(failed_step_result)
    }

    async fn execute_ai_step(
        &self,
        step: &RunbookStep,
        inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        let prompt = step
            .payload
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("");
        // AIStepExecutor.runAiStep's words for a step with no prompt.
        if prompt.trim().is_empty() {
            return failed_step_result(
                "AI step has no prompt configured. Edit the step and describe what the AI should do."
                    .to_string(),
            );
        }
        RunnerJobResult {
            success: true,
            output: json!({
                "status": "completed",
                "prompt": prompt,
                "inputKeys": inputs.keys().collect::<Vec<_>>(),
            })
            .to_string(),
            structured_output: None,
            exit_code: None,
            error_message: None,
        }
    }
}

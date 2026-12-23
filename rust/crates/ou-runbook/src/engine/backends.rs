use super::*;

// ============================================================================
// Pluggable Queue & Worker-Side Step Backends
// ============================================================================

/// Queue abstraction for dispatching immediate & delayed `Runbook` queue jobs
/// (backed by `ou_jobs::PgJobQueue` in production and `InMemoryRunbookQueue` in tests).
#[async_trait]
pub trait RunbookQueueDispatcher: Send + Sync + std::fmt::Debug {
    /// Enqueues an execution check/resume job with optional `delay`.
    async fn enqueue(&self, job: QueuedRunbookJob) -> Result<(), String>;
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
        let exec_id = job.runbook_execution_id.to_string();
        let mut enq = ou_jobs::EnqueueJob::new(
            RUNBOOK_QUEUE_NAME,
            json!({
                "jobName": RUNBOOK_EXECUTION_JOB_NAME,
                "isScheduledRun": false,
                "dueAt": job.enqueued_at,
                "runbookExecutionId": exec_id,
                "enqueuedAt": job.enqueued_at,
                "data": {
                    "runbookExecutionId": exec_id,
                    "enqueuedAt": job.enqueued_at,
                },
            }),
        );
        enq.delay = job.delay;
        enq.idempotency_key = job.idempotency_key.clone();
        // Tried once, as Node's `attempts: 1` (RunbookExecutionJob.ts) and the
        // Runbook queue's no-retry policy: the execution is queued again by
        // its Runner's result, its next look or the stuck-execution sweep.
        enq.max_attempts = 1;
        enq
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
}

/// In-memory queue dispatcher supporting failure injection for rollback tests.
#[derive(Debug, Default)]
pub struct InMemoryRunbookQueue {
    jobs: RwLock<Vec<QueuedRunbookJob>>,
    fail_next: RwLock<Option<String>>,
}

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
    /// Executes an agentic AI step with full execution context plus trigger type and trigger
    /// metadata (`AIStepExecutor.ts`, `A4-T6-11`).
    async fn execute_ai_step_with_trigger(
        &self,
        ctx: &AiStepExecutionContext<'_>,
        _trigger_type: RunbookTriggerType,
        _trigger_details: Option<&str>,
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

/// The response body as axios hands it to Node's step: text that parses as
/// JSON is parsed - a JSON string is the text it holds, anything else is
/// laid out with two-space indents as `JSON.stringify(data, null, 2)` does
/// (serde_json writes an object's keys sorted, where JavaScript keeps the
/// server's order) - and any other text is as it came.
fn describe_response_body(body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(Value::String(text)) => text,
        Ok(parsed) => serde_json::to_string_pretty(&parsed).unwrap_or_default(),
        Err(_) => body.to_string(),
    }
}

/// Default worker-side executor using `ou-http-kit` with strict SSRF & DNS-pinning.
#[derive(Debug, Default)]
pub struct DefaultWorkerStepExecutor {
    /// Outbound SSRF policy (blocks private/loopback/link-local/metadata by default).
    pub ssrf_policy: SsrfPolicy,
    /// Optional DNS override resolver for testing pinned sockets.
    pub fixed_ips: Option<Vec<IpAddr>>,
}

impl DefaultWorkerStepExecutor {
    /// Why an HTTP step's host name did not resolve, as Node's EgressGuard
    /// says it: the resolver's reason only where private networks are open
    /// to steps (a self-hosted install, whose operator runs the network);
    /// elsewhere the same words for every failure, so the answer cannot be
    /// used to map internal names. The resolver's own words are this
    /// host's, not Node's.
    fn unresolvable_host_message(&self, host: &str, err: &std::io::Error) -> String {
        if self.ssrf_policy.allow_private_networks && !self.ssrf_policy.opaque_errors {
            format!("Could not resolve runbook http step host {host}: {err}")
        } else {
            format!("Runbook HTTP step host {host} could not be reached.")
        }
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

        // The step's headers as axios sends them; accept both an object
        // (`payload.headers`) and Dashboard's JSON string (`config.headersJson`).
        // A name or value Node's http module will not send fails the step, in its words.
        let mut headers = HeaderMap::new();
        let parsed_headers_json: Option<Map<String, Value>> = match payload
            .get("headersJson")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw_json) => match serde_json::from_str::<Value>(raw_json) {
                Ok(Value::Object(map)) => Some(map),
                Ok(_) => {
                    return Err("Invalid headers JSON: headers must be a JSON object.".to_string());
                }
                Err(err) => return Err(redact(&format!("Invalid headers JSON: {err}"))),
            },
            None => None,
        };
        let step_headers = payload
            .get("headers")
            .and_then(Value::as_object)
            .or(parsed_headers_json.as_ref());
        for (name, value) in step_headers.into_iter().flatten() {
            let values = header_values(value);
            if values.is_empty() {
                continue;
            }
            let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                redact(&format!(
                    "Header name must be a valid HTTP token [\"{name}\"]"
                ))
            })?;
            // A later header of the same name replaces an earlier one.
            headers.remove(&header_name);
            for text in values {
                let header_value = HeaderValue::from_str(&text).map_err(|_| {
                    redact(&format!("Invalid character in header content [\"{name}\"]"))
                })?;
                headers.append(header_name.clone(), header_value);
            }
        }

        // Node parses a body that is JSON, and axios sends an object or an
        // array as application/json unless the step names a content type.
        // The text goes as written rather than re-serialized, so its key
        // order stays the author's.
        let body = payload.get("body").and_then(Value::as_str);
        let is_json_payload = body
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .is_some_and(|parsed| parsed.is_object() || parsed.is_array());
        if is_json_payload && !headers.contains_key(http::header::CONTENT_TYPE) {
            headers.insert(
                http::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        let body = body.map(|text| bytes::Bytes::from(text.to_owned()));

        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: Duration::from_millis(resolve_step_timeout_ms(step.timeout_in_ms)),
            max_response_bytes: HTTP_STEP_MAX_RESPONSE_BYTES,
            ..RetryConfig::default()
        };

        let mut tls_options = TlsOptions::default();
        let certificate_check = if cert_settings.skips_certificate_checks {
            CertificateCheck::Skipped
        } else {
            if let Some(ca_pem) = cert_settings.ca_certificate {
                tls_options.ca_pems = Some(vec![ca_pem]);
            }
            CertificateCheck::Required
        };

        let request = PinnedRequest {
            method,
            url: url_str,
            resolved_ips: ips,
            headers,
            body,
            certificate_check,
            tls_options,
        };

        let resp = match request
            .send(&self.ssrf_policy, &retry)
            .await
            .map_err(HttpClientError::from)
        {
            Ok(resp) => resp,
            // ResponseTooLarge.getMessage(HTTP_STEP_MAX_RESPONSE_BYTES).
            Err(HttpClientError::ResponseTooLarge { .. }) => {
                return Err("The answer was larger than 10\u{a0}MB, so it was not read.".to_string())
            }
            // The client's own words, redacted of any resolved runbook secrets.
            Err(err) => return Err(redact(&err.to_string())),
        };

        // Redact secrets BEFORE truncating so a secret straddling the 50 KB
        // boundary cannot leak its prefix.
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

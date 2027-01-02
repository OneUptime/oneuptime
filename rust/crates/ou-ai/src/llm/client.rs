//! Unified 7-provider HTTP `LLMClient`.

use super::*;
use bytes::Bytes;
use chrono::Utc;
use http::{HeaderMap, HeaderValue, Method};
use ou_http_kit::{
    send_pinned_request, AllowlistEntry, BoundedResponse, HttpClientError, RetryConfig,
};
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

// ============================================================================
// 5. Unified 7-Provider LLM Client
// ============================================================================

/// Multi-provider SSRF-guarded LLM client with streaming SSE fallback, adapting a refused
/// request to what its endpoint accepts.
#[derive(Debug)]
pub struct LLMClient {
    pub(super) adaptations: RequestAdaptationCache,
    pub(super) dns: Arc<dyn DnsLookup>,
    pub(super) extra_allowlist: Vec<AllowlistEntry>,
    pub(super) block_private_addresses: bool,
    pub(super) max_answer_bytes: usize,
    pub(super) retry_clock: Arc<dyn RetryClock>,
    pub(super) served_models: ServedModelCache,
}

impl Default for LLMClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LLMClient {
    /// Builds a production `LLMClient` using system DNS and `LLM_PROVIDER_MAX_ANSWER_BYTES` (16 MiB).
    ///
    /// Defaults to `block_private_addresses = true` (fail-closed); self-hosted deployments wire
    /// `BILLING_ENABLED || DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` via
    /// [`Self::with_block_private_addresses`].
    pub fn new() -> Self {
        Self {
            adaptations: RequestAdaptationCache::new(),
            dns: Arc::new(SystemDnsLookup),
            extra_allowlist: Vec::new(),
            block_private_addresses: true,
            max_answer_bytes: LLM_PROVIDER_MAX_ANSWER_BYTES,
            retry_clock: Arc::new(SystemRetryClock),
            served_models: ServedModelCache::default(),
        }
    }

    /// Configures whether private RFC1918/ULA/CGNAT addresses are blocked for project-owned LLM
    /// providers (`BILLING_ENABLED || DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, matching Node's
    /// `DataSourceEgressGuard`). Global providers always allow private networks; loopback,
    /// link-local/IMDS, and Kubernetes API service IPs are always refused.
    #[must_use]
    pub fn with_block_private_addresses(mut self, block_private_addresses: bool) -> Self {
        self.block_private_addresses = block_private_addresses;
        self
    }

    /// Times retries with `clock` (a test's, which need not wait).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_retry_clock(mut self, clock: Arc<dyn RetryClock>) -> Self {
        self.retry_clock = clock;
        self
    }

    /// Replaces the DNS lookup implementation (e.g. `StaticDnsLookup` for deterministic tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_dns(mut self, dns: Arc<dyn DnsLookup>) -> Self {
        self.dns = dns;
        self
    }

    /// Appends explicit SSRF allowlist entries (for operator-allowlisted or local mock test hosts).
    pub fn with_extra_allowlist(mut self, entries: Vec<AllowlistEntry>) -> Self {
        self.extra_allowlist = entries;
        self
    }

    /// Overrides the maximum response size cap (never exceeds `LLM_PROVIDER_MAX_ANSWER_BYTES`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_max_answer_bytes(mut self, bytes: usize) -> Self {
        self.max_answer_bytes = bytes.min(LLM_PROVIDER_MAX_ANSWER_BYTES);
        self
    }

    /// Returns a reference to the per-endpoint adaptation cache.
    #[cfg(any(test, feature = "testkit"))]
    pub fn adaptations(&self) -> &RequestAdaptationCache {
        &self.adaptations
    }

    /// Resolves the target HTTP endpoint URL for `config`.
    pub fn resolve_endpoint_url(config: &LLMProviderConfig) -> Result<String, LlmError> {
        let base = match config
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(configured) => configured,
            None => config
                .llm_type
                .base_url_default()
                .map_err(|message| LlmError::InvalidConfig(message.to_string()))?,
        };

        Ok(match config.api_type() {
            LlmType::OpenAI | LlmType::Groq | LlmType::Mistral | LlmType::OpenAICompatible => {
                openai_compatible_chat_url(base)
            }
            LlmType::AzureOpenAI => {
                azure_openai_chat_url(base, config.azure_api_version.as_deref())
            }
            LlmType::Anthropic => anthropic_messages_url(base),
            // Node appends /api/chat to the Base URL as typed; a trailing slash
            // or the path itself typed in would then name a path Ollama does
            // not serve, so neither is doubled here.
            LlmType::Ollama => {
                let base = base.trim_end_matches('/');
                if base.ends_with("/api/chat") {
                    base.to_string()
                } else {
                    format!("{base}/api/chat")
                }
            }
        })
    }

    /// Executes a completion request against any of the 7 supported LLM providers.
    pub async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let cfg = &request.llm_provider_config;
        // Whose API is spoken. What a person is told names the provider by its own type.
        let api_type = cfg.api_type();
        // Node checks the key before the Base URL.
        let headers = build_provider_headers(cfg)?;
        let endpoint = Self::resolve_endpoint_url(cfg)?;
        // An OpenAI-compatible provider whose Model Name is blank uses the model its server
        // lists first (`getOpenAICompatibleServedModel`); the others have a default.
        let served_model_key = asks_server_for_model(cfg).then(|| {
            served_model_cache_key(
                cfg,
                &build_openai_compatible_models_url(
                    cfg.base_url.as_deref().map(str::trim).unwrap_or_default(),
                ),
            )
        });
        let model = match &served_model_key {
            Some(key) => match self.served_models.get(key) {
                Some(model) => model,
                None => {
                    let model = match request.request_retries {
                        None => {
                            self.fetch_openai_compatible_served_model(
                                cfg,
                                request.include_provider_error_details,
                            )
                            .await?
                        }
                        Some(retries) => {
                            self.fetch_openai_compatible_served_model_with_retries(
                                cfg,
                                request.include_provider_error_details,
                                Some(retries),
                            )
                            .await?
                        }
                    };
                    self.served_models.store(key.clone(), model.clone());
                    model
                }
            },
            None => cfg.effective_model(),
        };
        let parsed_url = Url::parse(&endpoint)
            .map_err(|e| LlmError::InvalidConfig(format!("malformed endpoint URL: {e}")))?;
        let host = parsed_url
            .host_str()
            .ok_or_else(|| LlmError::InvalidConfig("endpoint URL missing host".to_string()))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let port = parsed_url.port_or_known_default().unwrap_or(443);

        // send_pinned_request checks the URL and these addresses against the
        // policy before it connects, and refuses them as HttpClientError::Ssrf.
        let policy = build_llm_ssrf_policy_for_deployment(
            cfg.is_global_provider,
            self.block_private_addresses,
            self.extra_allowlist.clone(),
        );
        if let Err(err) = policy.validate_hostname(&host) {
            return Err(LlmError::SsrfBlocked(format_egress_refusal(
                cfg.llm_type,
                &err,
            )));
        }
        let timeout = cfg.effective_timeout(request.request_timeout_in_ms);
        let resolved_ips =
            self.dns
                .resolve(&host, port)
                .await
                .map_err(|err| match err {
                    LlmError::Transport(raw) if policy.opaque_errors => {
                        LlmError::SsrfBlocked(format_egress_refusal(
                            cfg.llm_type,
                            &policy.not_found(format!("could not resolve {host} - {raw}")),
                        ))
                    }
                    LlmError::Transport(raw) => LlmError::Transport(
                        format_provider_transport_error(cfg.llm_type, &raw, Some(timeout)),
                    ),
                    other => other,
                })?;
        let retries = request
            .request_retries
            .unwrap_or(DEFAULT_REQUEST_ATTEMPTS - 1);
        // One try per call: the retries are this client's own (`send_with_retries`). The
        // timeout holds for the whole of a try, body and all (`abortAttemptOnTimeout`).
        let attempt_cfg = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
            request_timeout: timeout,
            max_response_bytes: self.max_answer_bytes,
        };

        let base_url = cfg.base_url.as_deref().unwrap_or_default();
        let project_id = request.project_id;
        let mut adaptation = (self.adaptations).get_or_init(project_id, api_type, base_url, &model);
        // A refused request is adapted to what its endpoint accepts and sent again on the OpenAI
        // and Anthropic wires (`postOpenAIChatCompletion`, `postAnthropicMessages`); Ollama's is
        // sent once.
        let adapts = api_type != LlmType::Ollama;
        let mut adaptations_left = if adapts {
            MAX_REQUEST_ADAPTATION_ATTEMPTS
        } else {
            0
        };
        let mut attempted = AttemptedTokenLimitParams::default();
        loop {
            let body = build_provider_request_body(request, &model, &adaptation);
            attempted.record(&body);
            let call = ProviderCall {
                policy: &policy,
                attempt: &attempt_cfg,
                method: Method::POST,
                endpoint: &endpoint,
                resolved_ips: &resolved_ips,
                headers: &headers,
                body: Some(Bytes::from(body.to_string())),
            };
            let started_at = Instant::now();
            let response = self
                .send_with_retries(&call, retries, retry_deadline(timeout))
                .await
                .map_err(|error| no_answer(cfg.llm_type, error, timeout));
            report_exchange(
                "POST",
                &endpoint,
                &headers,
                Some(&body),
                response.as_ref(),
                started_at,
            );
            let response = response?;

            if response.status.is_redirection() {
                return Err(LlmError::RedirectRefused(response.status.as_u16()));
            }

            if !response.status.is_success() {
                let status = response.status.as_u16();
                let next = match (adaptations_left, api_type) {
                    (0, _) => None,
                    (_, LlmType::Anthropic) => {
                        anthropic_adaptation_for_error(status, &response.body, &adaptation, &body)
                    }
                    _ => request_adaptation_for_error(
                        status,
                        &response.body,
                        &adaptation,
                        attempted,
                        &body,
                    ),
                };
                if let Some(next) = next {
                    log_request_adaptation(cfg.llm_type, &model, &adaptation, &next);
                    adaptations_left -= 1;
                    adaptation = next;
                    continue;
                }
                // The server may serve another model by now: the next request asks it again.
                if let Some(key) = &served_model_key {
                    self.served_models.forget(key);
                }
                if let Some(overflow) = describe_context_window_overflow(
                    cfg.llm_type,
                    &request.messages,
                    request.additional_params.as_ref(),
                    &response.body,
                ) {
                    return Err(LlmError::Unanswered(overflow));
                }
                let hint = match cfg.llm_type {
                    LlmType::AzureOpenAI if api_type == LlmType::Anthropic => {
                        describe_foundry_claude_failure(status, &response.body, &model)
                    }
                    LlmType::AzureOpenAI => describe_azure_openai_failure(
                        status,
                        &response.body,
                        azure_endpoint_uses_v1_api(&endpoint),
                        &model,
                    ),
                    LlmType::Anthropic => describe_anthropic_failure(
                        status,
                        cfg.api_key.as_deref().unwrap_or_default(),
                        &endpoint,
                    ),
                    _ => None,
                };
                return Err(LlmError::ProviderHttp {
                    status,
                    message: describe_provider_http_error_with_hint(
                        cfg.llm_type,
                        &response.body,
                        request.include_provider_error_details,
                        hint.as_deref(),
                    ),
                    provider_message: provider_message_of(
                        &response.body,
                        request.include_provider_error_details,
                    ),
                    hint,
                });
            }

            // What the endpoint took is remembered for the next request to it; an answer with
            // a thinking block comes from a model that thinks, whatever it is called.
            if adapts {
                if api_type == LlmType::Anthropic
                    && !adaptation.reserves_thinking_room
                    && has_anthropic_thinking(&response.body)
                {
                    adaptation.reserves_thinking_room = true;
                }
                self.adaptations
                    .store(project_id, api_type, base_url, &model, adaptation);
            }

            let answer = parse_provider_response(
                api_type,
                &model,
                &response.body,
                request.include_provider_error_details,
            )?;
            if answer.reasoning.is_some() {
                self.remember_thinking_model(project_id, api_type, base_url, &model);
            }
            return Ok(answer);
        }
    }

    /// Remembers that `model` reasons (`rememberThinkingModelIfReasoned`): an answer with its
    /// reasoning in it (tags, a field of its own, thinking blocks), so later short calls leave
    /// room for thinking on top of the caller's cap.
    pub(super) fn remember_thinking_model(
        &self,
        project_id: Option<Uuid>,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
    ) {
        let adaptation = (self.adaptations).get_or_init(project_id, llm_type, base_url, model);
        if !adaptation.reserves_thinking_room {
            self.adaptations.store(
                project_id,
                llm_type,
                base_url,
                model,
                RequestAdaptation {
                    reserves_thinking_room: true,
                    ..adaptation
                },
            );
        }
    }

    /// Fetches the first chat model listed at `GET <base>/models` on an OpenAI-compatible
    /// server when `Model Name` was left empty (`LLMService.getOpenAICompatibleServedModel`).
    ///
    /// On a non-2xx HTTP response, includes Node's empty-Model-Name hint in `ProviderHttp`.
    pub async fn fetch_openai_compatible_served_model(
        &self,
        config: &LLMProviderConfig,
        include_provider_error_details: bool,
    ) -> Result<String, LlmError> {
        self.fetch_openai_compatible_served_model_with_retries(
            config,
            include_provider_error_details,
            None,
        )
        .await
    }

    async fn fetch_openai_compatible_served_model_with_retries(
        &self,
        config: &LLMProviderConfig,
        include_provider_error_details: bool,
        request_retries: Option<u32>,
    ) -> Result<String, LlmError> {
        let base = config
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                LlmError::InvalidConfig(
                    "Base URL is required for OpenAI-compatible LLM".to_string(),
                )
            })?;
        let models_url = build_openai_compatible_models_url(base);
        let parsed_url = Url::parse(&models_url)
            .map_err(|e| LlmError::InvalidConfig(format!("malformed endpoint URL: {e}")))?;
        let host = parsed_url
            .host_str()
            .ok_or_else(|| LlmError::InvalidConfig("endpoint URL missing host".to_string()))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let port = parsed_url.port_or_known_default().unwrap_or(443);

        let policy = build_llm_ssrf_policy_for_deployment(
            config.is_global_provider,
            self.block_private_addresses,
            self.extra_allowlist.clone(),
        );
        if let Err(err) = policy.validate_hostname(&host) {
            return Err(LlmError::SsrfBlocked(format_egress_refusal(
                config.llm_type,
                &err,
            )));
        }
        let timeout = Duration::from_secs(30);
        let resolved_ips =
            self.dns
                .resolve(&host, port)
                .await
                .map_err(|err| match err {
                    LlmError::Transport(raw) if policy.opaque_errors => {
                        LlmError::SsrfBlocked(format_egress_refusal(
                            config.llm_type,
                            &policy.not_found(format!("could not resolve {host} - {raw}")),
                        ))
                    }
                    LlmError::Transport(raw) => LlmError::Transport(
                        format_provider_transport_error(config.llm_type, &raw, Some(timeout)),
                    ),
                    other => other,
                })?;
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::ACCEPT,
            HeaderValue::from_static("application/json"),
        );
        if let Some(key) = config
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            headers.insert(
                http::header::AUTHORIZATION,
                key_header(&format!("Bearer {key}"))?,
            );
        }
        let attempt_cfg = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
            request_timeout: timeout,
            max_response_bytes: self
                .max_answer_bytes
                .min(LLM_PROVIDER_MAX_MODELS_LIST_BYTES),
        };
        let retries = request_retries.unwrap_or(DEFAULT_REQUEST_ATTEMPTS - 1);
        let call = ProviderCall {
            policy: &policy,
            attempt: &attempt_cfg,
            method: Method::GET,
            endpoint: &models_url,
            resolved_ips: &resolved_ips,
            headers: &headers,
            body: None,
        };
        let started_at = Instant::now();
        let response = self
            .send_with_retries(&call, retries, retry_deadline(timeout))
            .await
            .map_err(|error| no_answer(config.llm_type, error, timeout));
        // Test LLM Provider shows the model list request too.
        report_exchange(
            "GET",
            &models_url,
            &headers,
            None,
            response.as_ref(),
            started_at,
        );
        let response = response?;
        if response.status.is_redirection() {
            return Err(LlmError::RedirectRefused(response.status.as_u16()));
        }
        if !response.status.is_success() {
            let status = response.status.as_u16();
            let hint = describe_empty_model_name_models_list_hint(status);
            return Err(LlmError::ProviderHttp {
                status,
                message: describe_provider_http_error_with_hint(
                    config.llm_type,
                    &response.body,
                    include_provider_error_details,
                    Some(&hint),
                ),
                provider_message: provider_message_of(
                    &response.body,
                    include_provider_error_details,
                ),
                hint: Some(hint),
            });
        }
        let parsed: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
        get_first_listed_model(&parsed).ok_or_else(|| {
            LlmError::InvalidConfig(
                "Model Name is empty and the server listed no models. Type the name of a model it serves in Model Name."
                    .to_string(),
            )
        })
    }

    /// Sends `call` as Node's `API` sends a completion (`LLMService.buildRequestPolicy`): tried
    /// again, up to `retries` more times, only after a failure that asking again could fix (no
    /// answer at all, or a status [`is_retryable_status`] takes: `retryOnlyOnRetryableErrors`),
    /// after the wait [`retry_delay`] gives, and only while the next try would start within
    /// `deadline` of the first (`totalTimeoutInMs`): a wait that would end past it is not
    /// waited. A refusal of the address or an answer too large is final, and the last failure
    /// is the answer.
    pub(super) async fn send_with_retries(
        &self,
        call: &ProviderCall<'_>,
        retries: u32,
        deadline: Duration,
    ) -> Result<BoundedResponse, HttpClientError> {
        let started = self.retry_clock.now();
        let mut attempt = 0u32;
        loop {
            let outcome = send_pinned_request(
                call.policy,
                call.attempt,
                call.method.clone(),
                call.endpoint,
                call.resolved_ips.to_vec(),
                call.headers.clone(),
                call.body.clone(),
            )
            .await;
            let retry_after = match &outcome {
                Ok(response) if is_retryable_status(response.status) => response
                    .headers
                    .get(http::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string),
                Err(HttpClientError::Transport(_)) => None,
                _ => return outcome,
            };
            if attempt >= retries {
                return outcome;
            }
            let delay = retry_delay(
                attempt,
                retry_after.as_deref(),
                Utc::now(),
                self.retry_clock.random(),
            );
            if self.retry_clock.now().saturating_duration_since(started) + delay >= deadline {
                return outcome;
            }
            self.retry_clock.sleep(delay).await;
            attempt += 1;
        }
    }
}

/// Why a request to a provider of `llm_type`, which had `timeout` for its answer, has none to
/// use.
fn no_answer(llm_type: LlmType, error: HttpClientError, timeout: Duration) -> LlmError {
    match error {
        HttpClientError::Ssrf(refusal) => {
            LlmError::SsrfBlocked(format_egress_refusal(llm_type, &refusal))
        }
        HttpClientError::ResponseTooLarge { max_bytes } => LlmError::AnswerTooLarge {
            provider: Some(provider_name(llm_type)),
            max_bytes,
        },
        HttpClientError::TooManyValues { .. } => answer_not_read(&provider_name(llm_type), &error),
        HttpClientError::Transport(words) => LlmError::Transport(format_provider_transport_error(
            llm_type,
            &words,
            Some(timeout),
        )),
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod coverage_tests;

//! Real RFC 8555 ACME v2 client, PostgreSQL/in-memory ACME storage, PKCS#10 DER CSR generation
//! and uploaded custom domain certificate validation (`UploadedCertificate.ts`) (`#14444`). The
//! DNS providers of a DNS-01 challenge are [`crate::dns01`]'s, and what a failed order says is
//! [`crate::acme_order_error`]'s.

mod answers;
mod crypto;
mod storage_and_certs;

pub use answers::AcmeProblemDetails;
pub use crypto::*;
pub use storage_and_certs::*;

use crate::dns01::{AcmeDnsProvider, AcmeDnsRecord};
use crate::tls::{
    compile_certified_key, normalize_hostname, parse_pem_blocks, parse_x509_der,
    AcmeChallengeStore, AcmeConfig, TlsError,
};
use answers::{AcmeAuthorizationResponse, AcmeDirectory, AcmeOrderResponse};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use crypto::AcmeAccountKey;
use ou_config::BUILD_VERSION;
use ou_http_kit::{
    node_tls_config, outbound_user_agent, through_the_outbound_proxy, unanswered_code,
    unanswered_reason, CertificateCheck,
};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Signed-request session state threaded through one ACME order execution.
struct AcmeSessionCtx<'a> {
    new_nonce_url: &'a str,
    account_key: &'a AcmeAccountKey,
    kid: Option<&'a str>,
    nonce: &'a mut String,
}

/// Tuning options for [`AcmeOrderExecutor`].
#[derive(Debug, Clone)]
pub struct AcmeOrderOptions {
    /// Poll interval when waiting for authorization or order finalization.
    pub poll_interval: Duration,
    /// Maximum polling attempts per authorization or finalization step.
    pub max_poll_attempts: usize,
}

impl Default for AcmeOrderOptions {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(2),
            max_poll_attempts: 45,
        }
    }
}

/// A request of an order that got no answer at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnansweredRequest {
    /// Where it went.
    pub url: String,
    /// Node's code for why, where it has one (`ECONNREFUSED`).
    pub code: Option<String>,
    /// Why, in words.
    pub message: String,
}

impl UnansweredRequest {
    /// Why the request to `url` got no answer, as `error` tells it.
    pub(crate) fn of(url: &str, error: &reqwest::Error) -> Self {
        let message = unanswered_reason(error, &[]).to_string();
        // What Node adds for its own command line says nothing of this server.
        let message = message
            .split_once("; if the root CA is installed locally")
            .map_or(message.as_str(), |(reason, _)| reason)
            .to_string();
        Self {
            url: url.to_string(),
            code: unanswered_code(error),
            message,
        }
    }
}

/// Why an order failed, as [`AcmeOrderExecutor`] met it. [`crate::acme_order_error::describe`]
/// puts it in words, and says whose move it is.
#[derive(Debug, thiserror::Error)]
pub enum AcmeOrderError {
    /// The ACME server refused: an error answer's problem document, or the one of an
    /// authorization or an order it found invalid.
    #[error("{} ({})", .problem.detail, .problem.problem_type)]
    Refused {
        /// What it said.
        problem: Box<AcmeProblemDetails>,
        /// When it takes another order, from its `Retry-After` header.
        retry_after: Option<DateTime<Utc>>,
    },
    /// A request of the order got no answer at all.
    #[error("no answer from {}: {}", .0.url, .0.message)]
    Unanswered(UnansweredRequest),
    /// The ACME server's directory answered, but with no directory.
    #[error("the ACME directory answered with {}", .status.map_or_else(|| "nothing it could read".to_string(), |status| format!("HTTP {status}")))]
    NoDirectory {
        /// The HTTP error it answered with; `None` for an answer that is no directory.
        status: Option<u16>,
    },
    /// OneUptime itself will not order with what it is given (a setting, an account key it cannot
    /// use), and says what to change.
    #[error("{0}")]
    NotOrdered(String),
    /// Anything else: the database, an answer that makes no sense.
    #[error(transparent)]
    Tls(TlsError),
}

impl From<TlsError> for AcmeOrderError {
    fn from(error: TlsError) -> Self {
        match error {
            TlsError::Acme(sentence)
                if [
                    ACCOUNT_KEY_UNDECRYPTABLE_MESSAGE,
                    ACCOUNT_KEY_UNREADABLE_MESSAGE,
                    ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE,
                ]
                .contains(&sentence.as_str()) =>
            {
                Self::NotOrdered(sentence)
            }
            error => Self::Tls(error),
        }
    }
}

/// How often a request the ACME server did not answer, or was too busy for, is sent again
/// (`ACME_RETRY_MAX_ATTEMPTS`).
const BUSY_RETRIES: usize = 2;

/// How long an order waits before it sends one again, when the server does not say
/// (`ACME_RETRY_DEFAULT_DELAY_IN_SECONDS`).
const BUSY_DELAY: Duration = Duration::from_secs(2);

/// The longest an order waits for a busy server: a longer `Retry-After` is a rate limit, which
/// the order says at once.
const LONGEST_BUSY_DELAY: Duration = Duration::from_secs(10);

/// How often a request is signed again with a new nonce when the ACME server does not take its
/// nonce, as acme-client did for Node: a server may refuse any it handed out (RFC 8555 6.5).
const NONCE_RETRIES: usize = 5;

/// Real RFC 8555 ACME v2 order and renewal executor.
pub struct AcmeOrderExecutor {
    config: AcmeConfig,
    http: reqwest::Client,
    busy_delay: Duration,
    challenges: AcmeChallengeStore,
    dns_provider: Option<Arc<dyn AcmeDnsProvider>>,
    /// The PEM of `LETS_ENCRYPT_ACCOUNT_KEY`'s key, when it is set.
    account_key_override: Option<String>,
}

impl fmt::Debug for AcmeOrderExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeOrderExecutor")
            .field("directory_url", &self.config.directory_url)
            .field("dns_provider", &self.dns_provider)
            .field(
                "account_key",
                &self.account_key_override.as_ref().map(|_| "[REDACTED]"),
            )
            .finish_non_exhaustive()
    }
}

impl AcmeOrderExecutor {
    /// Creates a production executor validating `config` (HTTPS directory URL, complete EAB).
    pub fn new(
        config: AcmeConfig,
        challenges: AcmeChallengeStore,
        dns_provider: Option<Arc<dyn AcmeDnsProvider>>,
    ) -> Result<Self, TlsError> {
        config.validate()?;
        // Trusting this process's roots, a certificate it refuses told in Node's words.
        let tls = node_tls_config(CertificateCheck::of_process())
            .map_err(|e| TlsError::Acme(format!("ACME HTTP client setup failed: {e}")))?;
        let http = through_the_outbound_proxy(tls.onto(reqwest::Client::builder()))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| TlsError::Acme(format!("ACME HTTP client setup failed: {e}")))?;
        Ok(Self {
            config,
            http,
            busy_delay: BUSY_DELAY,
            challenges,
            dns_provider,
            account_key_override: None,
        })
    }

    /// Creates an executor with a custom `reqwest::Client` (e.g. for local mock ACME / Pebble
    /// tests with custom root CAs or loopback HTTP), which asks a busy server again at once.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_custom_client(
        config: AcmeConfig,
        http: reqwest::Client,
        challenges: AcmeChallengeStore,
        dns_provider: Option<Arc<dyn AcmeDnsProvider>>,
    ) -> Self {
        Self {
            config,
            http,
            busy_delay: Duration::from_millis(5),
            challenges,
            dns_provider,
            account_key_override: None,
        }
    }

    /// Signs every order with the account key `LETS_ENCRYPT_ACCOUNT_KEY` gives, as Node did, in
    /// place of the one OneUptime keeps in its database. `value` is the setting as it is set: a
    /// private key's PEM encoded in base64, as `config.example.env` documents it, or the PEM
    /// itself ([`decode_account_key`]). Blank or `None` keeps to the stored key.
    ///
    /// # Errors
    /// When `value` holds no RSA, P-256 or P-384 private key
    /// ([`ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE`]): no order could be signed with it.
    pub fn with_account_key_setting(mut self, value: Option<&str>) -> Result<Self, TlsError> {
        let pem = value.and_then(decode_account_key);
        if let Some(pem) = pem.as_deref() {
            AcmeAccountKey::from_pem(pem)
                .map_err(|_| TlsError::Acme(ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE.to_string()))?;
        }
        self.account_key_override = pem;
        Ok(self)
    }

    /// Executes a complete RFC 8555 ACME v2 certificate issuance flow for `domain` and stores
    /// the resulting certificate and key in `storage`.
    pub async fn issue_certificate(
        &self,
        domain: &str,
        storage: &dyn AcmeStorage,
        options: &AcmeOrderOptions,
    ) -> Result<StoredAcmeCertificate, AcmeOrderError> {
        let norm_domain = normalize_hostname(domain);
        if norm_domain.is_empty() {
            return Err(AcmeOrderError::Tls(TlsError::Acme(
                "ACME domain cannot be empty".to_string(),
            )));
        }

        // 1. Fetch ACME directory
        let directory_url = &self.config.directory_url;
        let dir_resp = self.ask(http::Method::GET, directory_url).await?;
        if !dir_resp.status().is_success() {
            return Err(AcmeOrderError::NoDirectory {
                status: Some(dir_resp.status().as_u16()),
            });
        }
        let directory: AcmeDirectory = dir_resp.json().await.map_err(|e| {
            tracing::debug!("{directory_url} answered with no ACME directory: {e}");
            AcmeOrderError::NoDirectory { status: None }
        })?;

        // 2. The account key: LETS_ENCRYPT_ACCOUNT_KEY's, or the one stored (made once)
        let account_key = self.load_or_create_account_key(storage).await?;

        // 3. Obtain initial anti-replay nonce
        let mut nonce = self.fetch_nonce(&directory.new_nonce).await?;

        // 4. Register or look up ACME account (with optional RFC 8555 EAB signed over directory.new_account)
        let mut account_payload = serde_json::json!({
            "termsOfServiceAgreed": true
        });
        if let Some(ref email) = self
            .config
            .contact_email
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let mailto = if email.starts_with("mailto:") {
                email.to_string()
            } else {
                format!("mailto:{}", email.trim())
            };
            account_payload["contact"] = serde_json::json!([mailto]);
        }
        if let (Some(kid), Some(hmac_b64)) = (
            self.config
                .eab_kid
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
            self.config
                .eab_hmac_key
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
        ) {
            let eab = account_key.build_eab_jws_for_url(&directory.new_account, kid, hmac_b64)?;
            account_payload["externalAccountBinding"] = eab;
        }
        let mut session = AcmeSessionCtx {
            new_nonce_url: &directory.new_nonce,
            account_key: &account_key,
            kid: None,
            nonce: &mut nonce,
        };
        let acc_resp = self
            .signed_post(&directory.new_account, &mut session, Some(&account_payload))
            .await?;
        let account_kid = acc_resp
            .headers()
            .get(http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string)
            .ok_or_else(|| {
                TlsError::Acme("ACME newAccount response missing Location account URL".to_string())
            })?;
        session.kid = Some(&account_kid);

        // 5. Create new order for `norm_domain`
        let order_payload = serde_json::json!({
            "identifiers": [{ "type": "dns", "value": norm_domain }]
        });
        let order_resp = self
            .signed_post(&directory.new_order, &mut session, Some(&order_payload))
            .await?;
        let order_url = order_resp
            .headers()
            .get(http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let mut order: AcmeOrderResponse = order_resp
            .json()
            .await
            .map_err(|e| TlsError::Acme(format!("invalid ACME newOrder JSON: {e}")))?;

        // 6. Complete every authorization via DNS-01 (when configured) or HTTP-01
        for authz_url in &order.authorizations {
            self.fulfill_authorization(authz_url, &mut session, &norm_domain, storage, options)
                .await?;
        }

        // 7. Generate PKCS#10 DER CSR + fresh P-256 domain key & finalize order
        let (csr_der, cert_key_pem) = build_p256_csr_der(&norm_domain)?;
        let finalize_payload = serde_json::json!({
            "csr": BASE64_URL.encode(&csr_der)
        });
        let fin_resp = self
            .signed_post(&order.finalize, &mut session, Some(&finalize_payload))
            .await?;
        order = fin_resp
            .json()
            .await
            .map_err(|e| TlsError::Acme(format!("invalid ACME finalize JSON: {e}")))?;

        // 8. Poll order URL until `valid` and certificate URL is ready
        let poll_url = order_url.unwrap_or_else(|| order.finalize.clone());
        let mut attempts = 0usize;
        while order.status != "valid" || order.certificate.is_none() {
            if order.status == "invalid" {
                let problem = order.error.unwrap_or_else(|| AcmeProblemDetails {
                    problem_type: "urn:ietf:params:acme:error:orderNotReady".to_string(),
                    detail: "ACME order became invalid during finalization.".to_string(),
                    subproblems: Vec::new(),
                });
                return Err(refused(problem, None));
            }
            attempts += 1;
            if attempts > options.max_poll_attempts {
                return Err(AcmeOrderError::Tls(TlsError::Acme(format!(
                    "timed out waiting for ACME order for {norm_domain} to become valid (last status: {})",
                    order.status
                ))));
            }
            tokio::time::sleep(options.poll_interval).await;
            let poll_resp = self.signed_post(&poll_url, &mut session, None).await?;
            order = poll_resp
                .json()
                .await
                .map_err(|e| TlsError::Acme(format!("invalid ACME order poll JSON: {e}")))?;
        }

        // 9. Download issued PEM certificate chain via POST-as-GET
        let cert_url = order.certificate.ok_or_else(|| {
            TlsError::Acme("ACME order became valid without certificate URL".to_string())
        })?;
        let cert_resp = self.signed_post(&cert_url, &mut session, None).await?;
        let cert_pem = cert_resp
            .text()
            .await
            .map_err(|e| TlsError::Acme(format!("failed to read issued certificate PEM: {e}")))?;

        // 10. Parse leaf X.509 validity and verify key matches leaf before persisting
        let leaf_der = parse_pem_blocks(&cert_pem)
            .into_iter()
            .find_map(|(label, res)| (label == "CERTIFICATE").then_some(res))
            .ok_or_else(|| {
                TlsError::Acme("ACME server returned PEM without a CERTIFICATE block".to_string())
            })??;
        let leaf_info = parse_x509_der(&leaf_der)?;
        compile_certified_key(&cert_pem, &cert_key_pem)?;

        let stored = StoredAcmeCertificate {
            domain: norm_domain,
            certificate_pem: cert_pem.trim().to_string(),
            private_key_pem: cert_key_pem,
            issued_at: leaf_info.not_before,
            expires_at: leaf_info.not_after,
        };
        storage.upsert_certificate(&stored).await?;
        Ok(stored)
    }

    /// The account key this order is signed with, as Node chose it
    /// (`getOrCreateAcmeAccountKeyInBase64`): `LETS_ENCRYPT_ACCOUNT_KEY`'s when it is set, else the
    /// one `storage` keeps, else a new one, stored once. A stored key this client cannot use fails
    /// the order and stays as it is: replacing it would lose the installation's ACME account.
    async fn load_or_create_account_key(
        &self,
        storage: &dyn AcmeStorage,
    ) -> Result<AcmeAccountKey, TlsError> {
        if let Some(ref pem) = self.account_key_override {
            return AcmeAccountKey::from_pem(pem)
                .map_err(|_| TlsError::Acme(ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE.to_string()));
        }
        let stored = match storage.load_account_key().await? {
            Some(stored) => stored,
            None => {
                let (_, pem) = generate_p256_key_pair_pem()?;
                storage.create_account_key(&pem).await?
            }
        };
        decode_account_key(&stored)
            .and_then(|pem| AcmeAccountKey::from_pem(&pem).ok())
            .ok_or_else(|| TlsError::Acme(ACCOUNT_KEY_UNREADABLE_MESSAGE.to_string()))
    }

    /// How long to wait before a request is sent again: one that could not be sent, or one the
    /// server was too busy for (429 or 5xx; RFC 8555 6.6). `None` when it is not sent again, as
    /// one that used all of its time up is not: the order has no more to give it.
    fn wait_before_retry(
        &self,
        answer: &Result<reqwest::Response, reqwest::Error>,
        retries: &mut usize,
    ) -> Option<Duration> {
        let is_busy = match answer {
            Ok(answer) => {
                answer.status() == http::StatusCode::TOO_MANY_REQUESTS
                    || answer.status().is_server_error()
            }
            Err(error) => !error.is_timeout(),
        };
        if !is_busy || *retries == 0 {
            return None;
        }
        let delay = answer
            .as_ref()
            .ok()
            .and_then(parse_retry_after)
            .and_then(|at| (at - Utc::now()).to_std().ok())
            .unwrap_or(self.busy_delay);
        if delay > LONGEST_BUSY_DELAY {
            return None;
        }
        *retries -= 1;
        Some(delay)
    }

    /// A request to the ACME server. Every one says who sends it: a server may refuse one that
    /// does not (RFC 8555 6.1).
    fn request(&self, method: http::Method, url: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, url)
            .header(http::header::USER_AGENT, outbound_user_agent(BUILD_VERSION))
    }

    /// Sends a request that changes nothing, again while the server is busy or out of reach.
    async fn ask(
        &self,
        method: http::Method,
        url: &str,
    ) -> Result<reqwest::Response, AcmeOrderError> {
        let mut retries = BUSY_RETRIES;
        loop {
            let answer = self.request(method.clone(), url).send().await;
            match self.wait_before_retry(&answer, &mut retries) {
                Some(delay) => tokio::time::sleep(delay).await,
                None => return answer.map_err(|error| unanswered(url, &error)),
            }
        }
    }

    async fn fetch_nonce(&self, new_nonce_url: &str) -> Result<String, AcmeOrderError> {
        let resp = self.ask(http::Method::HEAD, new_nonce_url).await?;
        extract_replay_nonce(&resp).ok_or_else(|| {
            AcmeOrderError::Tls(TlsError::Acme(
                "ACME newNonce response missing Replay-Nonce".to_string(),
            ))
        })
    }

    async fn signed_post(
        &self,
        url: &str,
        session: &mut AcmeSessionCtx<'_>,
        payload: Option<&serde_json::Value>,
    ) -> Result<reqwest::Response, AcmeOrderError> {
        let mut retries = BUSY_RETRIES;
        let mut nonce_retries = NONCE_RETRIES;
        loop {
            let jws = session
                .account_key
                .sign_jws(url, session.nonce, session.kid, payload)?;
            let answer = self
                .request(http::Method::POST, url)
                .header(http::header::CONTENT_TYPE, "application/jose+json")
                .json(&jws)
                .send()
                .await;
            let next_nonce = answer.as_ref().ok().and_then(extract_replay_nonce);
            if let Some(delay) = self.wait_before_retry(&answer, &mut retries) {
                tokio::time::sleep(delay).await;
                // The nonce it was signed with is spent, whatever came of the request.
                *session.nonce = match next_nonce {
                    Some(next_nonce) => next_nonce,
                    None => self.fetch_nonce(session.new_nonce_url).await?,
                };
                continue;
            }
            let resp = answer.map_err(|error| unanswered(url, &error))?;
            let has_next_nonce = next_nonce.is_some();
            if let Some(next_nonce) = next_nonce {
                *session.nonce = next_nonce;
            }
            if resp.status().is_success() {
                return Ok(resp);
            }
            let status = resp.status();
            let retry_after = parse_retry_after(&resp);
            let body_text = resp.text().await.unwrap_or_default();
            let Ok(problem) = serde_json::from_str::<AcmeProblemDetails>(&body_text) else {
                return Err(AcmeOrderError::Tls(TlsError::Acme(format!(
                    "ACME POST {url} returned HTTP {}: {}",
                    status.as_u16(),
                    body_text.trim()
                ))));
            };
            let is_bad_nonce = problem
                .problem_type
                .to_ascii_lowercase()
                .ends_with(":badnonce");
            if !is_bad_nonce || nonce_retries == 0 {
                return Err(refused(problem, retry_after));
            }
            nonce_retries -= 1;
            if !has_next_nonce {
                *session.nonce = self.fetch_nonce(session.new_nonce_url).await?;
            }
        }
    }

    async fn fulfill_authorization(
        &self,
        authz_url: &str,
        session: &mut AcmeSessionCtx<'_>,
        domain: &str,
        storage: &dyn AcmeStorage,
        options: &AcmeOrderOptions,
    ) -> Result<(), AcmeOrderError> {
        let resp = self.signed_post(authz_url, session, None).await?;
        let authz: AcmeAuthorizationResponse = resp
            .json()
            .await
            .map_err(|e| TlsError::Acme(format!("invalid ACME authorization JSON: {e}")))?;
        if authz.status == "valid" {
            return Ok(());
        }

        // Over DNS alone with a provider (`HOST` with `ACME_DNS_PROVIDER`), so port 80 can stay
        // closed; else on port 80.
        let challenge_type = match self.dns_provider {
            Some(_) => "dns-01",
            None => "http-01",
        };
        let challenge = authz
            .challenges
            .iter()
            .find(|c| c.challenge_type == challenge_type)
            .ok_or_else(|| {
                TlsError::Acme(format!(
                    "the ACME server offered no {challenge_type} challenge for {domain}"
                ))
            })?;

        let key_authorization = format!("{}.{}", challenge.token, session.account_key.thumbprint);
        let answered_over_dns = self
            .dns_provider
            .as_ref()
            .map(|provider| (provider, AcmeDnsRecord::proving(domain, &key_authorization)));
        if let Some((provider, record)) = &answered_over_dns {
            tracing::debug!(full_domain = %domain, "Adding the TXT record {} through {}", record.name, provider.title());
            if let Err(refusal) = provider.add_txt_record(record).await {
                // One that was added, and is not served in time, is not left behind either.
                remove_txt_record(provider.as_ref(), record).await;
                return Err(AcmeOrderError::NotOrdered(refusal));
            }
        } else {
            self.challenges
                .set(challenge.token.clone(), key_authorization.clone());
            storage
                .save_http01_challenge(domain, &challenge.token, &key_authorization)
                .await?;
        }

        // Notify CA to validate challenge, then poll authorization until valid/invalid,
        // ALWAYS cleaning up challenge state in both memory/PG and DNS!
        let trigger_and_poll = async {
            let empty_obj = serde_json::json!({});
            let _ = self
                .signed_post(&challenge.url, session, Some(&empty_obj))
                .await?;

            for _ in 0..options.max_poll_attempts {
                let poll_resp = self.signed_post(authz_url, session, None).await?;
                let updated: AcmeAuthorizationResponse = poll_resp
                    .json()
                    .await
                    .map_err(|e| TlsError::Acme(format!("invalid ACME authz poll JSON: {e}")))?;
                match updated.status.as_str() {
                    "valid" => return Ok(()),
                    "invalid" => {
                        let problem = updated
                            .challenges
                            .into_iter()
                            .find_map(|c| c.error)
                            .unwrap_or_else(|| AcmeProblemDetails {
                                problem_type: "urn:ietf:params:acme:error:unauthorized".to_string(),
                                detail: format!("ACME challenge validation failed for {domain}."),
                                subproblems: Vec::new(),
                            });
                        return Err(refused(problem, None));
                    }
                    _ => {
                        tokio::time::sleep(options.poll_interval).await;
                    }
                }
            }
            Err(AcmeOrderError::Tls(TlsError::Acme(format!(
                "timed out waiting for ACME authorization for {domain}"
            ))))
        }
        .await;

        // Guaranteed cleanup
        if let Some((provider, record)) = &answered_over_dns {
            remove_txt_record(provider.as_ref(), record).await;
        } else {
            self.challenges.remove(&challenge.token);
            let _ = storage.delete_http01_challenge(&challenge.token).await;
        }

        trigger_and_poll
    }
}

/// Removes a challenge's record after its order, whatever came of it. One left behind is said,
/// and does no harm.
async fn remove_txt_record(provider: &dyn AcmeDnsProvider, record: &AcmeDnsRecord) {
    if let Err(reason) = provider.remove_txt_record(record).await {
        let reason = reason.trim();
        let reason = reason.strip_suffix('.').unwrap_or(reason);
        tracing::warn!(
            "Could not remove the TXT record {} through {} after the order: {reason}. It does no harm: remove it by hand when you like.",
            record.name,
            provider.title()
        );
    }
}

/// The ACME server's refusal.
fn refused(problem: AcmeProblemDetails, retry_after: Option<DateTime<Utc>>) -> AcmeOrderError {
    AcmeOrderError::Refused {
        problem: Box::new(problem),
        retry_after,
    }
}

/// A request to `url` that got no answer.
fn unanswered(url: &str, error: &reqwest::Error) -> AcmeOrderError {
    AcmeOrderError::Unanswered(UnansweredRequest::of(url, error))
}

fn extract_replay_nonce(resp: &reqwest::Response) -> Option<String> {
    resp.headers()
        .get("replay-nonce")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn parse_retry_after(resp: &reqwest::Response) -> Option<DateTime<Utc>> {
    let raw = resp
        .headers()
        .get(http::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if let Ok(secs) = raw.parse::<i64>() {
        return Some(Utc::now() + ChronoDuration::seconds(secs.max(0)));
    }
    DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

#[cfg(test)]
mod acme_coverage_tests {
    use super::*;
    use axum::routing::{get, head, post};
    use axum::{Json, Router};
    use serde_json::json;

    #[tokio::test]
    async fn acme_executor_covers_unreadable_override_key_and_missing_cert_url(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let storage = InMemoryAcmeStorage::default();
        let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder()).build()?;

        // Unreadable account_key_override returns ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE (L418).
        let mut bad_exec = AcmeOrderExecutor::with_custom_client(
            AcmeConfig::default(),
            client.clone(),
            AcmeChallengeStore::new(),
            None,
        );
        bad_exec.account_key_override = Some("not-a-valid-pem".to_string());
        let err = bad_exec.load_or_create_account_key(&storage).await;
        assert!(err.is_err());

        // Mock ACME server whose finalize returns `status: "valid"` with NO `certificate` URL (L379-380).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        let base_dir = base.clone();
        let base_ord = base.clone();
        let app = Router::new()
            .route(
                "/directory",
                get(move || {
                    let b = base_dir.clone();
                    async move {
                        Json(json!({
                            "newNonce": format!("{b}/new-nonce"),
                            "newAccount": format!("{b}/new-account"),
                            "newOrder": format!("{b}/new-order"),
                        }))
                    }
                }),
            )
            .route(
                "/new-nonce",
                head(|| async { ([("replay-nonce", "n-1")], "") }),
            )
            .route(
                "/new-account",
                post(|| async {
                    (
                        [("replay-nonce", "n-2"), ("location", "/acct/1")],
                        Json(json!({"status": "valid"})),
                    )
                }),
            )
            .route(
                "/new-order",
                post(move || {
                    let b = base_ord.clone();
                    async move {
                        (
                            [
                                ("replay-nonce", "n-3".to_string()),
                                ("location", format!("{b}/order/1")),
                            ],
                            Json(json!({
                                "status": "ready",
                                "authorizations": [],
                                "finalize": format!("{b}/finalize/1"),
                            })),
                        )
                    }
                }),
            )
            .route(
                "/finalize/1",
                post(|| async {
                    (
                        [("replay-nonce", "n-4")],
                        Json(json!({
                            "status": "valid",
                            "authorizations": [],
                            "finalize": "/finalize/1"
                        })),
                    )
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let cfg = AcmeConfig {
            directory_url: format!("{base}/directory"),
            contact_email: Some("ops@example.test".to_string()),
            ..AcmeConfig::default()
        };
        let exec =
            AcmeOrderExecutor::with_custom_client(cfg, client, AcmeChallengeStore::new(), None);
        let missing_cert = exec
            .issue_certificate(
                "status.example.test",
                &storage,
                &AcmeOrderOptions::default(),
            )
            .await;
        assert!(missing_cert.is_err());
        server.abort();
        Ok(())
    }
}

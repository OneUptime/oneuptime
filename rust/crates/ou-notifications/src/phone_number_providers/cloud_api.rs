//! Requests to a cloud provider's number API (Node `Utils/ProviderHttpClient.ts`).

use std::time::Duration;

use chrono::Utc;
use http::{header, StatusCode};
use ou_http_kit::{parse_retry_after, trusting_process_roots};
use ou_runtime::job_places::WaitsOutside;
use reqwest::{redirect, Client, Method, Response};
use serde_json::Value;

use super::PhoneNumberError;
use crate::voice_sms::{scrubbed_provider_text, unanswered};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ATTEMPTS: u32 = 3;
const MIN_ASKED_WAIT: Duration = Duration::from_millis(250);
const MAX_WAIT: Duration = Duration::from_secs(15);
const FIRST_WAIT: Duration = Duration::from_millis(500);
/// The longest time added to a wait, so that requests that failed together are not sent
/// together again.
const MAX_JITTER: Duration = Duration::from_millis(250);

/// What a request sends.
#[derive(Debug, Clone, Copy)]
pub(super) enum Sent<'a> {
    Nothing,
    Json(&'a Value),
    Form(&'a [(&'a str, &'a str)]),
}

/// One provider's number API, asked with one project's credentials.
#[derive(Clone)]
pub(super) struct CloudApi {
    /// How it is named when it cannot be reached.
    name: &'static str,
    base_url: String,
    authorization: String,
    /// What nothing it says may show.
    secrets: Vec<String>,
    /// The wait before a second attempt, when the provider asks for none.
    pub(super) first_wait: Duration,
}

impl CloudApi {
    pub(super) fn new(
        name: &'static str,
        base_url: String,
        authorization: String,
        secrets: Vec<String>,
    ) -> Self {
        Self {
            name,
            base_url,
            authorization,
            secrets,
            first_wait: FIRST_WAIT,
        }
    }

    /// `text` of the provider, fit to be shown.
    pub(super) fn repeatable(&self, text: &str) -> String {
        let secrets: Vec<&str> = self.secrets.iter().map(String::as_str).collect();
        scrubbed_provider_text(text, &secrets)
    }

    /// The JSON of a 2xx answer, or nothing for one that holds none. Any other answer is a
    /// refusal, which `refusal` words from its status and its JSON.
    pub(super) async fn ask(
        &self,
        method: Method,
        path: &str,
        sent: Sent<'_>,
        refusal: impl Fn(StatusCode, &Value) -> String,
    ) -> Result<Value, PhoneNumberError> {
        let (status, answer) = self.answer_of(method, path, sent).await?;
        if status.is_success() {
            Ok(answer)
        } else {
            Err(PhoneNumberError::Refused(refusal(status, &answer)))
        }
    }

    /// Asks again, twice at most, when the provider is busy or failing, or was not reached.
    async fn answer_of(
        &self,
        method: Method,
        path: &str,
        sent: Sent<'_>,
    ) -> Result<(StatusCode, Value), PhoneNumberError> {
        let client = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| self.unreached(error))?;
        let url = format!("{}{path}", self.base_url);
        let mut attempt = 1;
        loop {
            let backoff = self
                .first_wait
                .saturating_mul(2_u32.saturating_pow(attempt - 1))
                .min(MAX_WAIT);
            let wait = match self.send_once(&client, method.clone(), &url, sent).await {
                Ok(response) if attempt < MAX_ATTEMPTS && may_pass(response.status()) => {
                    asked_wait(&response).unwrap_or_else(|| {
                        (backoff + MAX_JITTER.mul_f64(rand::random::<f64>())).min(MAX_WAIT)
                    })
                }
                Ok(response) => {
                    let status = response.status();
                    match response.bytes().await {
                        Ok(body) => {
                            return Ok((status, serde_json::from_slice(&body).unwrap_or_default()))
                        }
                        Err(_) if attempt < MAX_ATTEMPTS => backoff,
                        Err(error) => return Err(self.unreached(error)),
                    }
                }
                Err(error) if attempt < MAX_ATTEMPTS && !error.is_builder() => backoff,
                Err(error) => return Err(self.unreached(error)),
            };
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    async fn send_once(
        &self,
        client: &Client,
        method: Method,
        url: &str,
        sent: Sent<'_>,
    ) -> Result<Response, reqwest::Error> {
        let request = client
            .request(method, url)
            .header(header::AUTHORIZATION, &self.authorization)
            .header(header::ACCEPT, "application/json");
        match sent {
            Sent::Nothing => request,
            Sent::Json(body) => request.json(body),
            Sent::Form(fields) => request.form(fields),
        }
        .send()
        .outside()
        .await
    }

    fn unreached(&self, error: reqwest::Error) -> PhoneNumberError {
        PhoneNumberError::Refused(unanswered(self.name, error))
    }
}

/// Whether the same request may be answered another time.
fn may_pass(status: StatusCode) -> bool {
    status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
}

/// The wait the provider asks for before the next request.
fn asked_wait(response: &Response) -> Option<Duration> {
    let value = response.headers().get(header::RETRY_AFTER)?.to_str().ok()?;
    parse_retry_after(value, Utc::now(), MAX_WAIT).map(|wait| wait.max(MIN_ASKED_WAIT))
}

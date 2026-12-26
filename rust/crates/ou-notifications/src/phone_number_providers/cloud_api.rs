//! Requests to a cloud provider's number API (Node `Utils/ProviderHttpClient.ts`).

use std::time::Duration;

use http::{header, StatusCode};
use ou_http_kit::trusting_process_roots;
use reqwest::{redirect, Client, Method, RequestBuilder};
use serde_json::Value;

use super::PhoneNumberError;
use crate::voice_sms::provider_tries::{Tries, FIRST_WAIT, REQUEST_TIMEOUT};
use crate::voice_sms::{scrubbed_provider_text, unanswered};

/// More than the numbers of a page take.
const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;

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

    /// Gives back the number at `path`. One the provider no longer knows was given back already.
    pub(super) async fn give_back(
        &self,
        path: &str,
        refusal: impl Fn(StatusCode, &Value) -> String,
    ) -> Result<(), PhoneNumberError> {
        let (status, answer) = self.answer_of(Method::DELETE, path, Sent::Nothing).await?;
        if status.is_success() || status == StatusCode::NOT_FOUND {
            Ok(())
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
        let tries = Tries {
            first_wait: self.first_wait,
            begins_within: Duration::MAX,
            repeats_unanswered: true,
        };
        let answer = tries
            .answer(
                || self.request(&client, method.clone(), &url, sent),
                MAX_ANSWER_BYTES,
                true,
            )
            .await
            .map_err(|unanswered| self.unreached(unanswered.error))?;
        match answer.broken_off {
            Some(error) => Err(self.unreached(error)),
            None => Ok((
                answer.status,
                serde_json::from_slice(&answer.body).unwrap_or_default(),
            )),
        }
    }

    fn request(
        &self,
        client: &Client,
        method: Method,
        url: &str,
        sent: Sent<'_>,
    ) -> RequestBuilder {
        let request = client
            .request(method, url)
            .header(header::AUTHORIZATION, &self.authorization)
            .header(header::ACCEPT, "application/json");
        match sent {
            Sent::Nothing => request,
            Sent::Json(body) => request.json(body),
            Sent::Form(fields) => request.form(fields),
        }
    }

    fn unreached(&self, error: reqwest::Error) -> PhoneNumberError {
        PhoneNumberError::Refused(unanswered(self.name, error))
    }
}

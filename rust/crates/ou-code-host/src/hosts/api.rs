//! A JSON API of a Git server - GitLab's v4, Forgejo's and Gitea's v1 - read through a
//! [`CodeHostTransport`], with the rules both clients share (Node's `CodeHostApiClient`):
//!
//! - paths are built by the clients from encoded parts, and a path that could leave the
//!   API (`..` or `//`) is refused before a request;
//! - the server's answer decides the error, in words a person can act on: a refused token
//!   says so and what to do, a token without the scope it needs says which scope, and an
//!   answer that is not JSON says the address is not the server's API;
//! - a server error or no answer is tried again a few times; a 429 is not;
//! - nothing it returns carries the token.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Url;
use serde_json::Value;

use super::address::host_of;
use super::http::{
    back_off_delay, clean, CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpMethod,
    CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport, CODE_HOST_MAX_FAILURE_RETRIES,
    CODE_HOST_REQUEST_TIMEOUT,
};

/// A value of a query: what `String(value)` makes of it.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryValue {
    /// A text.
    Text(String),
    /// A number.
    Number(i64),
    /// A switch.
    Switch(bool),
}

impl QueryValue {
    fn as_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Number(number) => number.to_string(),
            Self::Switch(switch) => switch.to_string(),
        }
    }
}

impl From<&str> for QueryValue {
    fn from(text: &str) -> Self {
        Self::Text(text.to_string())
    }
}

impl From<String> for QueryValue {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<i64> for QueryValue {
    fn from(number: i64) -> Self {
        Self::Number(number)
    }
}

impl From<bool> for QueryValue {
    fn from(switch: bool) -> Self {
        Self::Switch(switch)
    }
}

/// A query, in the order its keys are set; a key with no value is left out.
pub type CodeHostQuery = Vec<(&'static str, Option<QueryValue>)>;

/// An answer of the API (`CodeHostApiAnswer`).
#[derive(Debug, Clone, Default)]
pub struct CodeHostApiAnswer {
    /// The answer read as JSON; `None` for a text answer or an empty one.
    pub json: Option<Value>,
    /// The answer as the server wrote it.
    pub text: String,
    /// Its headers, by lowercased name.
    pub headers: BTreeMap<String, String>,
    /// Its status.
    pub status: u16,
}

/// How long to wait before a retry: the backoff, or a test's.
pub type BackOff = fn(u32) -> Duration;

/// A Git server's API, as one client reads it (`CodeHostApiClientOptions`).
#[derive(Clone)]
pub struct CodeHostApiClient {
    provider_name: String,
    api_base_url: String,
    headers: Vec<(String, String)>,
    secrets: Vec<String>,
    transport: Arc<dyn CodeHostTransport>,
    scope_hint: Option<&'static str>,
    timeout: Duration,
    back_off: BackOff,
}

/// The headers and secrets carry the token: none of them is printed.
impl fmt::Debug for CodeHostApiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeHostApiClient")
            .field("provider_name", &self.provider_name)
            .field("api_base_url", &self.api_base_url)
            .finish_non_exhaustive()
    }
}

/// The characters an API path is made of: encoded parts and slashes (`API_PATH`).
fn is_api_path(path: &str) -> bool {
    path.starts_with('/')
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~%/:@!$&'()*+,;=".contains(&byte))
        && !path.contains("//")
        && !path
            .split('/')
            .any(|segment| segment == ".." || segment == ".")
}

impl CodeHostApiClient {
    /// The API at `api_base_url` of the server `provider_name` names, every request sent
    /// with `headers` through `transport`; `secrets` are cut out of every message.
    pub fn new(
        provider_name: impl Into<String>,
        api_base_url: impl Into<String>,
        headers: Vec<(String, String)>,
        secrets: Vec<String>,
        transport: Arc<dyn CodeHostTransport>,
    ) -> Self {
        Self {
            provider_name: provider_name.into(),
            api_base_url: api_base_url.into(),
            headers,
            secrets,
            transport,
            scope_hint: None,
            timeout: CODE_HOST_REQUEST_TIMEOUT,
            back_off: back_off_delay,
        }
    }

    /// What the token needs, said when the server refuses it a request.
    pub fn with_scope_hint(mut self, scope_hint: &'static str) -> Self {
        self.scope_hint = Some(scope_hint);
        self
    }

    /// Waits between retries as `back_off` says: a test's seam.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_back_off(mut self, back_off: BackOff) -> Self {
        self.back_off = back_off;
        self
    }

    /// The server's name, as messages say it.
    pub fn provider_name(&self) -> &str {
        &self.provider_name
    }

    /// A JSON read.
    pub async fn get_json(
        &self,
        path: &str,
        query: CodeHostQuery,
    ) -> Result<CodeHostApiAnswer, CodeHostHttpError> {
        self.request(CodeHostHttpMethod::Get, path, query, None, false)
            .await
    }

    /// A read of text - a job's log, a pull request's diff - with the same rules.
    pub async fn get_text(&self, path: &str) -> Result<CodeHostApiAnswer, CodeHostHttpError> {
        self.request(CodeHostHttpMethod::Get, path, Vec::new(), None, true)
            .await
    }

    /// A JSON write.
    pub async fn post_json(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<CodeHostApiAnswer, CodeHostHttpError> {
        self.request(
            CodeHostHttpMethod::Post,
            path,
            Vec::new(),
            Some(body),
            false,
        )
        .await
    }

    /// One request to the API, and its answer. Idempotent requests (`GET`, `PUT`, `DELETE`) are
    /// retried up to twice on a server error or missing answer; non-idempotent writes (`POST`,
    /// `PATCH`) are never retried automatically so token minting and PR/comment creation cannot
    /// duplicate or orphan resources (`#16122`). Every error is in words a person can act on.
    pub async fn request(
        &self,
        method: CodeHostHttpMethod,
        path: &str,
        query: CodeHostQuery,
        body: Option<&Value>,
        is_text: bool,
    ) -> Result<CodeHostApiAnswer, CodeHostHttpError> {
        let url = self.build_url(path, query)?;
        let mut headers = vec![(
            "Accept".to_string(),
            if is_text {
                "text/plain"
            } else {
                "application/json"
            }
            .to_string(),
        )];
        if body.is_some() {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        headers.extend(self.headers.iter().cloned());
        let request = CodeHostHttpRequest {
            method,
            url,
            headers,
            body: body.map(Value::to_string),
            timeout: self.timeout,
        };
        let can_retry = method.is_idempotent();
        let mut failure_retries = 0u32;
        loop {
            let response = match self.transport.send(request.clone()).await {
                Ok(response) => response,
                Err(error) => {
                    if can_retry
                        && error.kind == CodeHostHttpErrorKind::Unavailable
                        && failure_retries < CODE_HOST_MAX_FAILURE_RETRIES
                    {
                        tokio::time::sleep((self.back_off)(failure_retries)).await;
                        failure_retries += 1;
                        continue;
                    }
                    return Err(CodeHostHttpError {
                        kind: error.kind,
                        status: error.status,
                        retry_after: error.retry_after,
                        message: self.clean(&error.message),
                    });
                }
            };
            let status = response.status;
            if (200..300).contains(&status) {
                if !is_text && response.body_json.is_none() && status != 204 {
                    return Err(CodeHostHttpError::new(
                        CodeHostHttpErrorKind::BadResponse,
                        format!(
                            "{} did not answer as {}'s API does. Check the server's address.",
                            self.host(),
                            self.provider_name
                        ),
                    )
                    .with_status(status));
                }
                return Ok(CodeHostApiAnswer {
                    json: if is_text { None } else { response.body_json },
                    text: response.body_text,
                    headers: response.headers,
                    status,
                });
            }
            if can_retry && status >= 500 && failure_retries < CODE_HOST_MAX_FAILURE_RETRIES {
                tokio::time::sleep((self.back_off)(failure_retries)).await;
                failure_retries += 1;
                continue;
            }
            return Err(self.to_error(&response));
        }
    }

    /// The error a non-2xx answer means, in the server's own words where useful
    /// (`toError`).
    pub fn to_error(&self, response: &CodeHostHttpResponse) -> CodeHostHttpError {
        let status = response.status;
        let detail = self.error_detail(response);
        let suffix = if detail.is_empty() {
            String::new()
        } else {
            format!(" ({detail})")
        };
        let provider = &self.provider_name;
        let (kind, message) = match status {
            300..=399 => (
                CodeHostHttpErrorKind::Rejected,
                format!(
                    "{} answered with a redirect, which OneUptime does not follow. Use the server's address exactly as its pages show it, with https://.",
                    self.host()
                ),
            ),
            401 => (
                CodeHostHttpErrorKind::Unauthorized,
                format!("{provider} refused the access token. It may have expired or been revoked: create a new token and use it instead."),
            ),
            403 => (
                CodeHostHttpErrorKind::Forbidden,
                format!(
                    "{provider} did not let the access token do this{suffix}.{}",
                    self.scope_hint.map(|hint| format!(" {hint}")).unwrap_or_default()
                ),
            ),
            404 => (
                CodeHostHttpErrorKind::NotFound,
                format!("{provider} found nothing there{suffix}. Check the address, and that the access token can reach the repository."),
            ),
            409 => (
                CodeHostHttpErrorKind::Conflict,
                format!("{provider} says it is there already{suffix}."),
            ),
            429 => (
                CodeHostHttpErrorKind::RateLimited,
                format!("{provider} asked OneUptime to slow down. Try again in a few minutes."),
            ),
            500.. => (
                CodeHostHttpErrorKind::Unavailable,
                format!("{provider} kept failing (HTTP {status}). Try again later."),
            ),
            _ => (
                CodeHostHttpErrorKind::Rejected,
                format!("{provider} refused the request (HTTP {status}){suffix}."),
            ),
        };
        let mut err = CodeHostHttpError::new(kind, message).with_status(status);
        if matches!(status, 429 | 503) {
            if let Some(delay) = parse_retry_after(response.headers.get("retry-after")) {
                err = err.with_retry_after(delay);
            }
        }
        err
    }

    /// The server's own words for a failure: GitLab's `{ message }` (a text, a list, or an
    /// object of field errors) or `{ error, error_description }`, Forgejo's and Gitea's
    /// `{ message }` - cut short, the token cut out (`getErrorDetail`).
    fn error_detail(&self, response: &CodeHostHttpResponse) -> String {
        let Some(Value::Object(record)) = &response.body_json else {
            return String::new();
        };
        let mut detail = match record.get("message") {
            Some(Value::String(message)) => message.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("; "),
            Some(Value::Object(fields)) => fields
                .iter()
                .map(|(field, value)| {
                    let said = match value {
                        Value::Array(values) => values
                            .iter()
                            .map(js_join_part)
                            .collect::<Vec<_>>()
                            .join(", "),
                        other => js_string(other),
                    };
                    format!("{field} {said}")
                })
                .collect::<Vec<_>>()
                .join("; "),
            _ => String::new(),
        };
        if detail.is_empty() {
            if let Some(Value::String(description)) = record.get("error_description") {
                detail = description.clone();
            }
        }
        if detail.is_empty() {
            if let Some(Value::String(error)) = record.get("error") {
                detail = error.clone();
            }
        }
        self.clean(&detail)
    }

    /// `text` with the token cut out, redacted and short.
    pub fn clean(&self, text: &str) -> String {
        let secrets: Vec<&str> = self.secrets.iter().map(String::as_str).collect();
        clean(text, &secrets)
    }

    /// `text` with this connection's secrets cut out, and nothing else changed: for what is read
    /// as a whole, such as a CI job's log, which [`Self::clean`] would make one short line of.
    pub fn without_secrets(&self, text: &str) -> String {
        self.secrets
            .iter()
            .filter(|secret| crate::js::length(secret) >= 4)
            .fold(text.to_string(), |text, secret| {
                text.replace(secret.as_str(), "[REDACTED]")
            })
    }

    /// The API's host, or the server's name.
    fn host(&self) -> String {
        Url::parse(&self.api_base_url)
            .map(|url| host_of(&url))
            .unwrap_or_else(|_| self.provider_name.clone())
    }

    fn build_url(&self, path: &str, query: CodeHostQuery) -> Result<String, CodeHostHttpError> {
        if !is_api_path(path) {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::NotAllowed,
                "A request must stay on the Git server's API.",
            ));
        }
        let base = self
            .api_base_url
            .strip_suffix('/')
            .unwrap_or(&self.api_base_url);
        let mut url = Url::parse(&format!("{base}{path}")).map_err(|_| {
            CodeHostHttpError::new(
                CodeHostHttpErrorKind::NotAllowed,
                "That is not a web address.",
            )
        })?;
        let pairs: Vec<(&str, String)> = query
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key, value.as_text())))
            .collect();
        if !pairs.is_empty() {
            let mut serializer = url.query_pairs_mut();
            for (key, value) in pairs {
                serializer.append_pair(key, &value);
            }
        }
        Ok(url.to_string())
    }
}

/// `String(value)`.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_string(),
        Value::Bool(switch) => switch.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Array(values) => values
            .iter()
            .map(js_join_part)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// A value as `Array.prototype.join` writes it: null as nothing.
fn js_join_part(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        other => js_string(other),
    }
}

/// Parses a `Retry-After` header value (whole seconds or RFC 2822 / RFC 3339 date) into a
/// bounded wait duration (at most 60 seconds).
pub(crate) fn parse_retry_after(raw: Option<&String>) -> Option<Duration> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    const MAX_WAIT: Duration = Duration::from_secs(60);
    if text.bytes().all(|byte| byte.is_ascii_digit()) {
        let secs = text.parse::<u64>().unwrap_or(60);
        return Some(Duration::from_secs(secs).min(MAX_WAIT));
    }
    let parsed = chrono::DateTime::parse_from_rfc2822(text)
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(text))
        .ok()?
        .with_timezone(&chrono::Utc);
    let delta = parsed.signed_duration_since(chrono::Utc::now());
    let secs = u64::try_from(delta.num_seconds()).ok()?;
    Some(Duration::from_secs(secs).min(MAX_WAIT))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::Mutex;

    /// Answers each request with the next of its answers, and keeps the requests.
    #[derive(Debug, Default)]
    struct Scripted {
        answers: Mutex<Vec<Result<CodeHostHttpResponse, CodeHostHttpError>>>,
        asked: Mutex<Vec<CodeHostHttpRequest>>,
    }

    #[async_trait]
    impl CodeHostTransport for Scripted {
        async fn send(
            &self,
            request: CodeHostHttpRequest,
        ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
            if let Ok(mut asked) = self.asked.lock() {
                asked.push(request);
            }
            let next = self
                .answers
                .lock()
                .ok()
                .and_then(|mut answers| (!answers.is_empty()).then(|| answers.remove(0)));
            next.unwrap_or_else(|| {
                Ok(CodeHostHttpResponse::new(
                    500,
                    String::new(),
                    BTreeMap::new(),
                ))
            })
        }
    }

    fn answer(status: u16, body: &str) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        Ok(CodeHostHttpResponse::new(
            status,
            body.to_string(),
            BTreeMap::new(),
        ))
    }

    fn scripted(
        answers: Vec<Result<CodeHostHttpResponse, CodeHostHttpError>>,
    ) -> (Arc<Scripted>, CodeHostApiClient) {
        let transport = Arc::new(Scripted {
            answers: Mutex::new(answers),
            asked: Mutex::default(),
        });
        let client = CodeHostApiClient::new(
            "GitLab",
            "https://gitlab.example.com/api/v4",
            vec![(
                "PRIVATE-TOKEN".to_string(),
                "glpat-secret-token".to_string(),
            )],
            vec!["glpat-secret-token".to_string()],
            transport.clone(),
        )
        .with_scope_hint("The token needs the api scope.")
        .with_back_off(|_| Duration::ZERO);
        (transport, client)
    }

    #[tokio::test]
    async fn a_request_carries_its_query_and_headers() -> Result<(), CodeHostHttpError> {
        let (transport, client) = scripted(vec![answer(200, r#"{"id":1}"#)]);
        let answer = client
            .get_json(
                "/projects",
                vec![
                    ("membership", Some(true.into())),
                    ("search", Some("back end".into())),
                    ("page", Some(2i64.into())),
                    ("skipped", None),
                ],
            )
            .await?;
        assert_eq!(answer.json, Some(json!({"id": 1})));
        let asked = transport
            .asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default();
        assert_eq!(
            asked[0].url,
            "https://gitlab.example.com/api/v4/projects?membership=true&search=back+end&page=2"
        );
        assert!(asked[0].headers.contains(&(
            "PRIVATE-TOKEN".to_string(),
            "glpat-secret-token".to_string()
        )));
        Ok(())
    }

    #[test]
    fn a_log_keeps_its_lines_with_the_token_cut_out_where_a_message_is_one_short_line() {
        let (_, client) = scripted(Vec::new());
        let log = format!(
            "$ npm test\n  using glpat-secret-token\n{}\nFAIL checkout\n",
            "x".repeat(400)
        );
        let kept = client.without_secrets(&log);
        assert_eq!(
            kept,
            format!(
                "$ npm test\n  using [REDACTED]\n{}\nFAIL checkout\n",
                "x".repeat(400)
            )
        );
        let message = client.clean(&log);
        assert!(!message.contains('\n') && !message.contains("glpat-secret-token"));
        assert!(message.ends_with('\u{2026}'), "{message}");
    }

    #[tokio::test]
    async fn a_path_that_could_leave_the_api_is_refused_before_a_request() {
        let (transport, client) = scripted(Vec::new());
        for path in [
            "/projects/../admin",
            "//evil.example.com/x",
            "/a b",
            "projects",
            "/./x",
        ] {
            let refused = client.get_json(path, Vec::new()).await.err();
            assert_eq!(
                refused.map(|error| (error.kind, error.message)),
                Some((
                    CodeHostHttpErrorKind::NotAllowed,
                    "A request must stay on the Git server's API.".to_string()
                )),
                "{path}"
            );
        }
        assert!(transport
            .asked
            .lock()
            .map(|asked| asked.is_empty())
            .unwrap_or(false));
    }

    #[tokio::test]
    async fn a_server_error_is_asked_again_twice_and_then_said() {
        let (transport, client) = scripted(vec![answer(502, ""), answer(503, ""), answer(500, "")]);
        let refused = client.get_json("/user", Vec::new()).await.err();
        assert_eq!(
            refused.map(|error| (error.kind, error.message, error.status)),
            Some((
                CodeHostHttpErrorKind::Unavailable,
                "GitLab kept failing (HTTP 500). Try again later.".to_string(),
                Some(500)
            ))
        );
        assert_eq!(
            transport.asked.lock().map(|asked| asked.len()).unwrap_or(0),
            3
        );

        let (transport, client) = scripted(vec![answer(502, ""), answer(200, "{}")]);
        assert!(client.get_json("/user", Vec::new()).await.is_ok());
        assert_eq!(
            transport.asked.lock().map(|asked| asked.len()).unwrap_or(0),
            2
        );
    }

    #[tokio::test]
    async fn no_answer_is_asked_again_and_its_reason_cleaned_of_the_token() {
        let unreachable = || {
            Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unavailable,
                "gitlab.example.com could not be reached (glpat-secret-token).",
            ))
        };
        let (transport, client) = scripted(vec![unreachable(), unreachable(), unreachable()]);
        let refused = client.get_json("/user", Vec::new()).await.err();
        assert_eq!(
            refused.map(|error| error.message),
            Some("gitlab.example.com could not be reached ([REDACTED]).".to_string())
        );
        assert_eq!(
            transport.asked.lock().map(|asked| asked.len()).unwrap_or(0),
            3
        );

        // A refusal of the guard is not asked again.
        let (transport, client) = scripted(vec![Err(CodeHostHttpError::new(
            CodeHostHttpErrorKind::NotAllowed,
            "Git server host 10.0.0.1 is not allowed: private network address.",
        ))]);
        assert!(client.get_json("/user", Vec::new()).await.is_err());
        assert_eq!(
            transport.asked.lock().map(|asked| asked.len()).unwrap_or(0),
            1
        );
    }

    #[tokio::test]
    async fn each_refusal_says_what_to_do_in_the_servers_words() {
        let cases: Vec<(u16, &str, CodeHostHttpErrorKind, &str)> = vec![
            (401, "{}", CodeHostHttpErrorKind::Unauthorized, "GitLab refused the access token. It may have expired or been revoked: create a new token and use it instead."),
            (403, r#"{"message":"403 Forbidden - glpat-secret-token"}"#, CodeHostHttpErrorKind::Forbidden, "GitLab did not let the access token do this (403 Forbidden - [REDACTED]). The token needs the api scope."),
            (404, r#"{"message":"404 Project Not Found"}"#, CodeHostHttpErrorKind::NotFound, "GitLab found nothing there (404 Project Not Found). Check the address, and that the access token can reach the repository."),
            (409, r#"{"message":["Another open merge request already exists"]}"#, CodeHostHttpErrorKind::Conflict, "GitLab says it is there already (Another open merge request already exists)."),
            (429, "{}", CodeHostHttpErrorKind::RateLimited, "GitLab asked OneUptime to slow down. Try again in a few minutes."),
            (302, "", CodeHostHttpErrorKind::Rejected, "gitlab.example.com answered with a redirect, which OneUptime does not follow. Use the server's address exactly as its pages show it, with https://."),
            (422, r#"{"message":{"base":"x","title":["is too long",null]}}"#, CodeHostHttpErrorKind::Rejected, "GitLab refused the request (HTTP 422) (base x; title is too long,)."),
            (400, r#"{"error":"invalid_token","error_description":"Token was revoked"}"#, CodeHostHttpErrorKind::Rejected, "GitLab refused the request (HTTP 400) (Token was revoked)."),
        ];
        for (status, body, kind, message) in cases {
            let (_, client) = scripted(vec![answer(status, body)]);
            let refused = client.get_json("/user", Vec::new()).await.err();
            assert_eq!(
                refused.map(|error| (error.kind, error.message)),
                Some((kind, message.to_string())),
                "{status}"
            );
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_not_json_is_not_the_servers_api() {
        let (_, client) = scripted(vec![answer(200, "<html>sign in</html>")]);
        let refused = client.get_json("/user", Vec::new()).await.err();
        assert_eq!(
            refused.map(|error| (error.kind, error.message)),
            Some((
                CodeHostHttpErrorKind::BadResponse,
                "gitlab.example.com did not answer as GitLab's API does. Check the server's address.".to_string()
            ))
        );
        // No content is an answer.
        let (_, client) = scripted(vec![answer(204, "")]);
        assert!(client
            .request(
                CodeHostHttpMethod::Delete,
                "/projects/1/access_tokens/2",
                Vec::new(),
                None,
                false
            )
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn non_idempotent_post_never_retries_on_5xx_or_timeout() {
        let body = serde_json::json!({ "name": "oneuptime-run-1" });
        // 502 on POST must fail on attempt 1 (0 retries) so GitLab token minting / comments never duplicate.
        let (transport, client) = scripted(vec![answer(502, ""), answer(200, "{}")]);
        let refused = client
            .post_json("/projects/1/access_tokens", &body)
            .await
            .err();
        assert_eq!(
            refused.map(|e| (e.kind, e.status)),
            Some((CodeHostHttpErrorKind::Unavailable, Some(502)))
        );
        assert_eq!(
            transport.asked.lock().map(|asked| asked.len()).unwrap_or(0),
            1
        );

        // Transport timeout (Unavailable) on POST must also fail on attempt 1 (0 retries).
        let (transport, client) = scripted(vec![
            Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unavailable,
                "gitlab.example.com did not answer in time.",
            )),
            answer(200, "{}"),
        ]);
        let refused = client
            .post_json("/projects/1/merge_requests/5/notes", &body)
            .await
            .err();
        assert_eq!(
            refused.map(|e| e.kind),
            Some(CodeHostHttpErrorKind::Unavailable)
        );
        assert_eq!(
            transport.asked.lock().map(|asked| asked.len()).unwrap_or(0),
            1
        );

        // Idempotent DELETE still retries on 502 and succeeds on attempt 2.
        let (transport, client) = scripted(vec![answer(502, ""), answer(204, "")]);
        assert!(client
            .request(
                CodeHostHttpMethod::Delete,
                "/projects/1/access_tokens/2",
                Vec::new(),
                None,
                false
            )
            .await
            .is_ok());
        assert_eq!(
            transport.asked.lock().map(|asked| asked.len()).unwrap_or(0),
            2
        );
    }
}

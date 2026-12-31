//! What a request is told that is refused: its reason in words, as JSON, under the `error` that
//! the API's reference names.
//!
//! Most routes read their body with the framework's reader. It answers what it cannot read in
//! plain text and in its parser's words, and it takes JSON in UTF-8 and nothing else. Here that
//! answer becomes Node's refusal, and what Node's App read of a body that this reader does not
//! take is handed to the route after all: `{}` where there is none, and a form's fields.

use axum::body::{to_bytes, Body, HttpBody as _};
use axum::extract::Request;
use axum::http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_config::js_json;
use ou_security::http_guards::{is_ingest_request_path, RequestBodyLimit, SameOriginRequest};
use ou_security::request_body::{charset_of, media_type_of, read_body, BodyRefusal};
use serde_json::{json, Map, Value};

/// What the framework's reader says of JSON it cannot parse, and of a body whose `Content-Type`
/// does not say that it is JSON.
const NOT_JSON: [&str; 2] = [
    "Failed to parse the request body as JSON",
    "Expected request with `Content-Type: application/json`",
];

/// What it says before the field it cannot read, in JSON and in a form.
const WRONG_FIELD: [&str; 2] = [
    "Failed to deserialize the JSON body into the target type: ",
    "Failed to deserialize form body: ",
];

/// What it says of a body that a route reads as a form alone, as single sign-on's do.
const NOT_A_FORM: &str =
    "Form requests must have `Content-Type: application/x-www-form-urlencoded`";

/// `router`, each of whose refusals says its reason in words, under `error`.
pub(super) fn are_said_in_words(router: Router) -> Router {
    router.layer(middleware::from_fn(answered_in_words))
}

async fn answered_in_words(request: Request, next: Next) -> Response {
    // Telemetry is refused as its protocols say.
    if is_ingest_request_path(request.uri().path()) {
        return next.run(request).await;
    }
    with_error(read_and_answered(request, next).await).await
}

/// The route's answer to `request`. A body that its reader does not take, and that Node's App
/// read, is handed to it a second time, as JSON.
async fn read_and_answered(request: Request, next: Next) -> Response {
    if matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    // Read already, and held to its limit, by `request_body_limit`.
    let Ok(body) = to_bytes(body, usize::MAX).await else {
        return BodyRefusal::NotJson.into_response();
    };
    let again = is_read_by_node_alone(&parts.headers, &body, parts.uri.path())
        .then(|| (parts.clone(), body.clone(), next.clone()));
    let answer = next.run(Request::from_parts(parts, Body::from(body))).await;
    let said = match unless_unread(answer).await {
        Ok(answer) => return answer,
        Err(said) => said,
    };
    let is_not_json = NOT_JSON.iter().any(|words| said.starts_with(words));
    let Some((mut parts, body, next)) = again.filter(|_| is_not_json) else {
        return refusal(&said);
    };
    let read = match read_body(&parts.headers, &body, RequestBodyLimit::large()) {
        Ok(read) => js_json::stringify(&read),
        Err(refusal) => return refusal.into_response(),
    };
    let headers = &mut parts.headers;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(CONTENT_LENGTH, HeaderValue::from(read.len()));
    let answer = next.run(Request::from_parts(parts, Body::from(read))).await;
    unless_unread(answer)
        .await
        .unwrap_or_else(|said| refusal(&said))
}

/// Whether Node's App reads `body` and the framework's reader does not: none at all, a form, and
/// JSON in another character set, behind a byte order mark, or with JavaScript-valid JSON escapes
/// or numbers (such as lone surrogate escapes or `1e400`) that `serde_json` refuses.
///
/// Cookie-authenticated browser requests on non-exempt JSON API routes are NOT transparently
/// rewritten from `application/x-www-form-urlencoded` to `application/json`, preserving the
/// CORS preflight barrier against simple HTML form CSRF.
fn is_read_by_node_alone(headers: &HeaderMap, body: &[u8], path: &str) -> bool {
    match media_type_of(headers).as_str() {
        _ if body.is_empty() => true,
        "application/x-www-form-urlencoded" => {
            !SameOriginRequest::is_cookie_authenticated_browser_request(headers)
                || SameOriginRequest::is_cross_origin_post_exempt(path)
        }
        "application/json" => {
            let kind = headers
                .get(CONTENT_TYPE)
                .and_then(|kind| kind.to_str().ok());
            let charset = kind.and_then(charset_of);
            body.starts_with(b"\xef\xbb\xbf")
                || charset.is_some_and(|named| named != "utf-8")
                || (std::str::from_utf8(body).is_ok() && js_json::readable(body).is_some())
        }
        _ => false,
    }
}

/// `answer`, or what the framework's reader says in it of a body that it could not read.
async fn unless_unread(answer: Response) -> Result<Response, String> {
    let is_text = answer
        .headers()
        .get(CONTENT_TYPE)
        .is_some_and(|kind| kind == "text/plain; charset=utf-8");
    let is_the_readers = matches!(
        answer.status(),
        StatusCode::BAD_REQUEST
            | StatusCode::UNSUPPORTED_MEDIA_TYPE
            | StatusCode::UNPROCESSABLE_ENTITY
    );
    if !is_text || !is_the_readers || !is_in_memory(&answer) {
        return Ok(answer);
    }
    let (parts, body) = answer.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap_or_default();
    let said = String::from_utf8_lossy(&bytes);
    let mut readers_words = NOT_JSON.iter().chain(&WRONG_FIELD).chain([&NOT_A_FORM]);
    if readers_words.any(|words| said.starts_with(words)) {
        return Err(said.into_owned());
    }
    Ok(Response::from_parts(parts, Body::from(bytes)))
}

/// Whether the body of `answer` is all there, as one of known size is: reading it does not fail.
fn is_in_memory(answer: &Response) -> bool {
    answer.body().size_hint().exact().is_some()
}

/// How a body is refused of which the framework's reader says `said`.
fn refusal(said: &str) -> Response {
    let wrong = WRONG_FIELD
        .iter()
        .find_map(|words| said.strip_prefix(words));
    let reason = match wrong {
        Some(wrong) => what_is_wrong(wrong),
        None if said.starts_with(NOT_A_FORM) => {
            "The request must be a form: send it with the Content-Type application/x-www-form-urlencoded.".to_owned()
        }
        None => return BodyRefusal::NotJson.into_response(),
    };
    (StatusCode::BAD_REQUEST, Json(json!({ "error": reason }))).into_response()
}

/// What `wrong` says of a field, `hosts[0]: missing field `name` at line 1 column 9` say, in
/// words: its place in the body is named where the reader names it.
fn what_is_wrong(wrong: &str) -> String {
    let (place, wrong) = match wrong.split_once(": ") {
        Some((place, wrong)) if !place.contains(' ') => (Some(place), wrong),
        _ => (None, wrong),
    };
    let missing = wrong
        .strip_prefix("missing field `")
        .and_then(|rest| rest.split_once('`'));
    match (place, missing) {
        (None, Some((field, _))) => format!("{field} is required."),
        (Some(place), Some((field, _))) => format!("{place}.{field} is required."),
        (Some(place), None) => format!(
            "{place} in the request body is not what OneUptime reads there. Check it, then send the request again."
        ),
        (None, None) => "Request body must be a JSON object.".to_owned(),
    }
}

/// `answer`, a refusal's reason also under `error` where its route says it under `message` alone:
/// the API's reference promises it there, and who reads `message` goes on finding it.
async fn with_error(answer: Response) -> Response {
    let is_refusal = answer.status().is_client_error() || answer.status().is_server_error();
    let is_packed = answer.headers().contains_key(CONTENT_ENCODING);
    if !is_refusal || is_packed || !is_in_memory(&answer) || !super::is_json_response(&answer) {
        return answer;
    }
    let (mut parts, body) = answer.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap_or_default();
    let mut said: Map<String, Value> = serde_json::from_slice(&bytes).unwrap_or_default();
    let reason = said.get("message").filter(|reason| reason.is_string());
    let body = match reason.cloned() {
        Some(reason) if !said.contains_key("error") => {
            said.insert("error".to_owned(), reason);
            parts.headers.remove(CONTENT_LENGTH);
            Body::from(Value::Object(said).to_string())
        }
        _ => Body::from(bytes),
    };
    Response::from_parts(parts, body)
}

#[cfg(test)]
mod tests {
    use super::super::{wrap, HttpSettings};
    use super::*;
    use axum::extract::Form;
    use axum::http::Request as HttpRequest;
    use axum::routing::post;
    use ou_security::http_guards::{DEFAULT_REQUEST_BODY_BYTES, DEFAULT_REQUEST_BODY_JSON_VALUES};
    use serde::{Deserialize, Serialize};
    use tower::ServiceExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const NOT_JSON_AT_ALL: &str = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Report {
        user_count: u64,
        #[serde(default)]
        hosts: Vec<Host>,
    }

    #[derive(Deserialize, Serialize)]
    struct Host {
        name: String,
    }

    #[derive(Deserialize, Serialize)]
    struct SignIn {
        #[serde(rename = "SAMLResponse")]
        saml_response: String,
    }

    /// A server whose routes answer with what they read.
    fn server() -> Router {
        let refused = |status: StatusCode, said: Value| async move { (status, Json(said)) };
        let routes = Router::new()
            .route("/any", post(|Json(body): Json<Value>| async { Json(body) }))
            .route(
                "/perhaps",
                post(|body: Option<Json<Value>>| async { Json(body.map(|Json(body)| body)) }),
            )
            .route(
                "/fields",
                post(|Json(body): Json<Map<String, Value>>| async { Json(body) }),
            )
            .route(
                "/report",
                post(|Json(body): Json<Report>| async { Json(body) }),
            )
            .route(
                "/sign-in",
                post(|Form(form): Form<SignIn>| async { Json(form) }),
            )
            .route(
                "/bytes",
                post(|body: axum::body::Bytes| async move {
                    (StatusCode::BAD_REQUEST, format!("{} bytes", body.len()))
                }),
            )
            .route(
                "/in-message",
                post(move || {
                    let said = json!({ "message": "Not today.", "refusalCode": "closed" });
                    refused(StatusCode::UNPROCESSABLE_ENTITY, said)
                }),
            )
            .route(
                "/in-both",
                post(move || {
                    let said = json!({ "error": "taken", "message": "The name is taken." });
                    refused(StatusCode::BAD_REQUEST, said)
                }),
            )
            .route(
                "/done",
                post(move || refused(StatusCode::OK, json!({ "message": "Acknowledged." }))),
            );
        let settings = HttpSettings {
            body_limit: DEFAULT_REQUEST_BODY_BYTES,
            body_limit_json_values: DEFAULT_REQUEST_BODY_JSON_VALUES,
            hsts: None,
            host: None,
        };
        wrap(routes, &settings)
    }

    /// What the server answers `body`, sent to `path` as `kind`.
    async fn answer(
        path: &str,
        kind: Option<&str>,
        body: &[u8],
    ) -> Result<(u16, String), Box<dyn std::error::Error>> {
        let mut request = HttpRequest::post(path);
        if let Some(kind) = kind {
            request = request.header(CONTENT_TYPE, kind);
        }
        let answer = server()
            .oneshot(request.body(Body::from(body.to_vec()))?)
            .await?;
        let status = answer.status().as_u16();
        let body = to_bytes(answer.into_body(), usize::MAX).await?;
        Ok((status, String::from_utf8(body.to_vec())?))
    }

    #[tokio::test]
    async fn a_body_that_cannot_be_read_is_refused_in_json_and_in_words() -> TestResult {
        let json = Some("application/json");
        let form = Some("application/x-www-form-urlencoded");
        for (path, kind, body, reason) in [
            ("/any", json, r#"{"startTime": "#, NOT_JSON_AT_ALL),
            ("/perhaps", json, "{", NOT_JSON_AT_ALL),
            ("/report", json, r#"{"userCount": 1"#, NOT_JSON_AT_ALL),
            // JSON, and nothing or something else says so.
            ("/any", None, r#"{"a":1}"#, NOT_JSON_AT_ALL),
            ("/any", Some("text/plain"), r#"{"a":1}"#, NOT_JSON_AT_ALL),
            ("/perhaps", Some("text/plain"), "a", NOT_JSON_AT_ALL),
            ("/fields", json, "[1]", "Request body must be a JSON object."),
            ("/report", json, "{}", "userCount is required."),
            ("/report", None, "", "userCount is required."),
            (
                "/report",
                json,
                r#"{"userCount": 1, "hosts": [{}]}"#,
                "hosts[0].name is required.",
            ),
            (
                "/report",
                json,
                r#"{"userCount": "many"}"#,
                "userCount in the request body is not what OneUptime reads there. Check it, then send the request again.",
            ),
            ("/sign-in", form, "RelayState=1", "SAMLResponse is required."),
            (
                "/sign-in",
                json,
                "{}",
                "The request must be a form: send it with the Content-Type application/x-www-form-urlencoded.",
            ),
        ] {
            assert_eq!(
                answer(path, kind, body.as_bytes()).await?,
                (400, json!({ "error": reason }).to_string()),
                "{path}: {body}"
            );
        }
        Ok(())
    }

    /// Node's App gave a route `{}` of a request without a body, and the fields of a form.
    #[tokio::test]
    async fn a_body_that_node_read_is_read() -> TestResult {
        for (path, kind, body, read) in [
            ("/any", None, b"".as_slice(), "{}"),
            ("/any", Some("application/json"), b"", "{}"),
            ("/fields", None, b"", "{}"),
            ("/perhaps", None, b"", "null"),
            (
                "/any",
                Some("application/x-www-form-urlencoded"),
                b"userId=1&range[days]=7",
                r#"{"range":{"days":"7"},"userId":"1"}"#,
            ),
            (
                "/any",
                Some("application/json"),
                b"\xef\xbb\xbf{\"days\":7}",
                r#"{"days":7}"#,
            ),
            (
                "/any",
                Some("application/json"),
                br#"{"description":"cut \ud83d"}"#,
                "{\"description\":\"cut \u{fffd}\"}",
            ),
            (
                "/any",
                Some("application/json"),
                br#"{"limit":1e400}"#,
                r#"{"limit":null}"#,
            ),
            (
                "/any",
                Some("application/json; charset=iso-8859-1"),
                b"{\"name\":\"Caf\xe9\"}",
                r#"{"name":"Café"}"#,
            ),
        ] {
            assert_eq!(
                answer(path, kind, body).await?,
                (200, read.to_string()),
                "{path}: {kind:?}"
            );
        }
        // What a route says itself is as it says it.
        let said = answer("/bytes", None, b"four").await?;
        assert_eq!(said, (400, "4 bytes".to_string()));
        Ok(())
    }

    #[tokio::test]
    async fn a_refusal_says_its_reason_under_error() -> TestResult {
        for (path, status, said) in [
            (
                "/in-message",
                422,
                r#"{"error":"Not today.","message":"Not today.","refusalCode":"closed"}"#,
            ),
            (
                "/in-both",
                400,
                r#"{"error":"taken","message":"The name is taken."}"#,
            ),
            ("/done", 200, r#"{"message":"Acknowledged."}"#),
        ] {
            assert_eq!(answer(path, None, b"").await?, (status, said.to_string()));
        }
        Ok(())
    }
}

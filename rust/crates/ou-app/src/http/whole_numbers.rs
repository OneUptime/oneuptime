//! The whole numbers of a program's body: every route reads them as whole numbers, however the
//! program's language writes them.

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::Request;
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use ou_security::http_guards::{is_ingest_request_path, is_json_body_content_type};
use ou_wire::{whole_numbers_in_json, HEADER_API_KEY};

/// `router`, handed a program's JSON with every whole number written as one.
pub(super) fn are_read_by(router: Router) -> Router {
    router.layer(middleware::from_fn(whole_numbers_of_a_program))
}

/// Hands a program's JSON to its route with every whole number written as one. A program writes it
/// as its language does, `600 / 60` in Python as `10.0`, which is 10 to Node, and no whole number
/// to `serde_json`. Whatever signs in with an API key is a program. A browser writes none so, and
/// a body somebody else signed (Slack, Stripe) keeps its bytes, for the signature is over them.
async fn whole_numbers_of_a_program(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    let is_a_programs_json =
        headers.contains_key(HEADER_API_KEY) && is_json_body_content_type(content_type);
    if !is_a_programs_json || is_ingest_request_path(request.uri().path()) {
        return next.run(request).await;
    }
    let (mut parts, body) = request.into_parts();
    // Read already, and held to its limit, by `request_body_limit`.
    let Ok(body) = to_bytes(body, usize::MAX).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let body = match whole_numbers_in_json(&body) {
        Some(rewritten) => Bytes::from(rewritten),
        None => body,
    };
    parts
        .headers
        .insert(CONTENT_LENGTH, HeaderValue::from(body.len()));
    next.run(Request::from_parts(parts, Body::from(body))).await
}

#[cfg(test)]
mod tests {
    use super::super::{wrap, HttpSettings};
    use super::*;
    use axum::http::{HeaderMap, Request as HttpRequest};
    use axum::routing::post;
    use ou_security::http_guards::{DEFAULT_REQUEST_BODY_BYTES, DEFAULT_REQUEST_BODY_JSON_VALUES};
    use tower::ServiceExt as _;

    /// A program that signs in with an API key writes a whole number as its language does, and
    /// every route reads it as one. A body somebody else sent, or signed, is as it came.
    #[tokio::test]
    async fn a_programs_whole_numbers_reach_its_route_as_whole_numbers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let echo = |headers: HeaderMap, body: Bytes| async move {
            assert_eq!(headers[CONTENT_LENGTH], body.len().to_string().as_str());
            body
        };
        let settings = HttpSettings {
            body_limit: DEFAULT_REQUEST_BODY_BYTES,
            body_limit_json_values: DEFAULT_REQUEST_BODY_JSON_VALUES,
            hsts: None,
            host: None,
        };
        let app = wrap(Router::new().route("/api/anything", post(echo)), &settings);
        let sent = r#"{"hours": 10.0, "days": 1e1, "share": 10.5, "name": "1.0"}"#;
        let whole = r#"{"hours": 10, "days": 10, "share": 10.5, "name": "1.0"}"#;
        for (content_type, header, read) in [
            ("application/json", ("apikey", "a-key"), whole),
            (
                "application/json; charset=utf-8",
                ("ApiKey", "a-key"),
                whole,
            ),
            ("text/plain", ("apikey", "a-key"), sent),
            ("application/json", ("x-slack-signature", "v0=0"), sent),
        ] {
            let request = HttpRequest::post("/api/anything")
                .header(CONTENT_TYPE, content_type)
                .header(CONTENT_LENGTH, sent.len())
                .header(header.0, header.1)
                .body(Body::from(sent))?;
            let answer = app.clone().oneshot(request).await?;
            assert_eq!(answer.status(), StatusCode::OK);
            let answered = to_bytes(answer.into_body(), usize::MAX).await?;
            assert_eq!(answered, read.as_bytes(), "{header:?}");
        }
        Ok(())
    }
}

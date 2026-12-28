//! What a request's body holds, beside the text it was read from.

use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Request};
use axum::response::{IntoResponse, Response};

/// What `T` reads of a request's body, and that body's text: a `serde_json::Value` holds the keys
/// of an object by name, so the order a request names them in is only in the text
/// ([`ou_wire::keys_as_written`]). What `T` refuses is refused in its words.
#[derive(Debug, Clone, Default)]
pub struct WithText<T>(pub T, pub Bytes);

impl<S, T> FromRequest<S> for WithText<T>
where
    S: Send + Sync,
    T: FromRequest<S>,
{
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (head, body) = request.into_parts();
        let sent = Request::from_parts(head.clone(), body);
        let text = Bytes::from_request(sent, state)
            .await
            .map_err(IntoResponse::into_response)?;
        let again = Request::from_parts(head, Body::from(text.clone()));
        let read = T::from_request(again, state)
            .await
            .map_err(IntoResponse::into_response)?;
        Ok(Self(read, text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::DefaultBodyLimit;
    use axum::routing::post;
    use axum::{Json, Router};
    use http_body_util::BodyExt as _;
    use serde_json::Value;
    use tower::ServiceExt as _;

    type Answered = Result<(u16, String), Box<dyn std::error::Error>>;

    /// The status and the text that `path` answers to `body`, sent as `content_type`.
    async fn answered(app: &Router, path: &str, content_type: &str, body: &str) -> Answered {
        let mut request = Request::post(path);
        if !content_type.is_empty() {
            request = request.header("content-type", content_type);
        }
        let request = request.body(Body::from(body.to_string()))?;
        let answer = app.clone().oneshot(request).await?;
        let status = answer.status().as_u16();
        let text = answer.into_body().collect().await?.to_bytes();
        Ok((status, String::from_utf8(text.to_vec())?))
    }

    #[tokio::test]
    async fn a_body_is_read_and_refused_as_it_is_without_its_text(
    ) -> Result<(), Box<dyn std::error::Error>> {
        type Read = Option<Json<Value>>;
        let app = Router::new()
            .route(
                "/read",
                post(|read: Read| async move { format!("{read:?}") }),
            )
            .route(
                "/with-text",
                post(|WithText(read, _): WithText<Read>| async move { format!("{read:?}") }),
            )
            .layer(DefaultBodyLimit::max(40));

        let too_long = format!("[{}]", "1,".repeat(40));
        for (content_type, body, status) in [
            ("application/json", r#"{"b":1,"a":2}"#, 200),
            ("application/json; charset=utf-8", "[]", 200),
            ("", r#"{"b":1}"#, 200),
            ("application/json", r#"{"b":"#, 400),
            ("application/json", "", 400),
            ("text/plain", "{}", 415),
            ("application/json", too_long.as_str(), 413),
        ] {
            let read = answered(&app, "/read", content_type, body).await?;
            let with_text = answered(&app, "/with-text", content_type, body).await?;
            assert_eq!(with_text, read, "{content_type}: {body}");
            assert_eq!(with_text.0, status, "{content_type}: {body}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_text_is_the_body_as_it_was_sent() -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/",
            post(|WithText(_, text): WithText<Json<Value>>| async move { text }),
        );
        let sent = r#"{ "b": 1, "a": 2 }"#;
        let answer = answered(&app, "/", "application/json", sent).await?;
        assert_eq!(answer, (200, sent.to_string()));
        Ok(())
    }
}

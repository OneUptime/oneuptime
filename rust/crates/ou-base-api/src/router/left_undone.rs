//! What a save left undone beside its record, said on the answer.

use axum::http::{HeaderName, HeaderValue};
use axum::response::{IntoResponse, Response};
use ou_db_pg::left_undone::heard;
use ou_wire::{sanitize_write_warning, HEADER_WRITE_WARNING};
use std::future::Future;

/// Runs `save`. What its hooks left undone is the answer's write warning, after the one that the
/// answer has already.
pub(super) async fn saying_what_is_left_undone<A: IntoResponse>(
    save: impl Future<Output = A>,
) -> Response {
    let (answer, left_undone) = heard(save).await;
    let mut answer = answer.into_response();
    if left_undone.is_empty() {
        return answer;
    }
    let headers = answer.headers_mut();
    let warned = headers
        .get(HEADER_WRITE_WARNING)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let warnings: Vec<String> = warned.into_iter().chain(left_undone).collect();
    let name = HeaderName::try_from(HEADER_WRITE_WARNING).ok();
    let value = sanitize_write_warning(&warnings.join(" "))
        .and_then(|text| HeaderValue::from_str(&text).ok());
    if let (Some(name), Some(value)) = (name, value) {
        headers.insert(name, value);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use ou_db_pg::left_undone::tell;

    fn warning(answer: &Response) -> Option<&str> {
        answer
            .headers()
            .get(HEADER_WRITE_WARNING)
            .and_then(|value| value.to_str().ok())
    }

    #[tokio::test]
    async fn the_answer_warns_of_what_is_left_undone() {
        let answer = saying_what_is_left_undone(async {
            tell("The check \u{201c}Orders\u{201d} is saved, but nobody is told.");
            StatusCode::OK
        })
        .await;
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(
            warning(&answer),
            Some("The check Orders is saved, but nobody is told.")
        );

        let answer = saying_what_is_left_undone(async { StatusCode::OK }).await;
        assert_eq!(warning(&answer), None);
    }

    #[tokio::test]
    async fn a_warning_that_the_answer_has_stays_first() {
        let answer = saying_what_is_left_undone(async {
            tell("Second.");
            ([(HEADER_WRITE_WARNING, "First.")], "")
        })
        .await;
        assert_eq!(warning(&answer), Some("First. Second."));
    }
}

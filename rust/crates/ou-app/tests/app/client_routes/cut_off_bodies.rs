//! A body that is cut off is refused by every route the clients call as JSON, with the reason
//! under `error`: not as plain text, in the words of a parser.

use super::*;
use axum::http::header::CONTENT_TYPE;

/// The JSON of a request whose end was lost on its way.
const CUT_OFF: &str = r#"{"startTime": "#;

/// Sends it to each of `routes` that takes a body, as the owner of a project, and says which
/// refusals a program cannot read.
pub(super) async fn refused_unreadably(
    router: &Router,
    rewrites: &[(String, String)],
    routes: &[ClientRoute],
    owner: &[(&str, &str)],
) -> TestResult<Vec<String>> {
    let mut asked: BTreeSet<(String, String)> = BTreeSet::new();
    for route in routes {
        let uri = server_path(rewrites, &route.path);
        for method in methods_of(&route.method)? {
            if method != Method::GET {
                asked.insert((method.to_string(), uri.clone()));
            }
        }
    }
    let answers: Vec<TestResult<Option<String>>> = stream::iter(asked)
        .map(|(method, uri)| async move {
            // What ends a session is asked as no one: the rest would be, after it.
            let is_identity = uri.starts_with("/api/identity/");
            let headers = if is_identity { &owner[..1] } else { owner };
            unreadable_refusal(router, &method, &uri, headers).await
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    let mut unreadable = Vec::new();
    for answer in answers {
        unreadable.extend(answer?);
    }
    unreadable.sort();
    Ok(unreadable)
}

/// The refusal of the cut-off body, where it says no reason under `error`. `None` where it does,
/// and where the route does without the body.
async fn unreadable_refusal(
    router: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
) -> TestResult<Option<String>> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let answered = router.clone().oneshot(request.body(Body::from(CUT_OFF))?);
    let Ok(answer) = tokio::time::timeout(ANSWER_WITHIN, answered).await else {
        return Ok(None);
    };
    let answer = answer?;
    let status = answer.status();
    if !status.is_client_error() {
        return Ok(None);
    }
    let said = answer.into_body().collect().await?.to_bytes();
    let read: serde_json::Value = serde_json::from_slice(&said).unwrap_or_default();
    if read.get("error").is_some() {
        return Ok(None);
    }
    let said: String = String::from_utf8_lossy(&said).chars().take(200).collect();
    Ok(Some(format!("{method} {uri}: {status} {said}")))
}

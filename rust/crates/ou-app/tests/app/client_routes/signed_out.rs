//! A page that was left open for a while asks as no one: the browser has let go of the token
//! whose time ran out, or still sends it. Each route a signed-in page calls answers both with
//! 401, on which the page renews its session and asks again. Any other refusal is shown to the
//! person as an error, though they are signed in.

use super::*;
use axum::http::header::CONTENT_TYPE;

/// The clients whose routes these are: what they ask, they ask as somebody signed in.
const SIGNED_IN_CLIENTS: &[&str] = &[
    "packages/App/FeatureSet/Dashboard/",
    "packages/App/FeatureSet/AdminDashboard/",
    "packages/MobileApp/",
];

/// What nobody signs in for (or does not refresh a session on), by the start of its path, and who
/// asks it instead.
const ASKED_BY_OTHERS: &[(&str, &str)] = &[
    ("/api/identity/", "whoever is signing in"),
    (
        "/api/github/auth/callback",
        "GitHub returning from OAuth, with its state token",
    ),
    (
        "/api/status-page/badge/",
        "a page elsewhere, with its token",
    ),
    (
        "/api/data-observability/data-products/",
        "a badge elsewhere",
    ),
    (
        "/api/on-call-calendar/user/",
        "a calendar, by its secret address",
    ),
    ("/api/microsoft-teams/app-manifest-zip", "a link to a file"),
    ("/api/matrix/appservice/", "a Matrix server, with its token"),
    (
        "/api/security-case-evidence/file/",
        "a download opened in a tab after refreshing the session, whose 404 hides whether an evidence id exists",
    ),
];

/// What stands in these paths in the place of the sample id: a word, or the project's own id.
const IN_PATHS: &[(&str, Option<&str>)] = &[
    ("/api/video-call-oauth/", Some("zoom")),
    ("/api/project/", None),
    ("/api/security-case-evidence/file/", None),
];

/// A body that holds what a route may ask for before it asks who sent it.
fn body() -> String {
    serde_json::json!({
        "data": { "name": "Checkout" },
        "recordIds": [SAMPLE_ID],
        "serviceNames": ["checkout"],
        "componentId": "log",
        "kind": "Pod",
        "name": "checkout",
    })
    .to_string()
}

/// `uri` as a page of `project` calls it.
fn as_called(uri: &str, project: &str) -> String {
    for (starts, word) in IN_PATHS {
        if let Some(rest) = uri.strip_prefix(&format!("{starts}{SAMPLE_ID}")) {
            return format!("{starts}{}{rest}", word.unwrap_or(project));
        }
    }
    uri.to_string()
}

/// Asks each of `routes` that a signed-in page calls without a session, and with one whose time
/// ran out, and says which of them answer that with anything other than 401.
pub(super) async fn refused_for_good(
    router: &Router,
    rewrites: &[(String, String)],
    routes: &[ClientRoute],
    project: &str,
) -> TestResult<Vec<String>> {
    let is_signed_in = |caller: &String| {
        let mut clients = SIGNED_IN_CLIENTS.iter();
        clients.any(|client| caller.starts_with(client))
    };
    let mut asked: BTreeSet<(String, String)> = BTreeSet::new();
    for route in routes.iter().filter(|r| r.callers.iter().any(is_signed_in)) {
        let uri = as_called(&server_path(rewrites, &route.path), project);
        for method in methods_of(&route.method)? {
            asked.insert((method.to_string(), uri.clone()));
        }
    }
    let mut others: BTreeSet<&str> = ASKED_BY_OTHERS.iter().map(|(starts, _)| *starts).collect();
    let run_out = "user-token=eyJhbGciOiJIUzI1NiJ9.e30.x";
    let answers: Vec<TestResult<Vec<(String, String)>>> = stream::iter(asked)
        .map(|(method, uri)| async move {
            let mut refusals = Vec::new();
            for (how, cookie) in [("no session", None), ("one run out", Some(run_out))] {
                if let Some(said) = refusal(router, &method, &uri, project, cookie).await? {
                    refusals.push((uri.clone(), format!("{method} {uri} ({how}): {said}")));
                }
            }
            Ok(refusals)
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    let mut refused = Vec::new();
    for answer in answers {
        for (uri, said) in answer? {
            match ASKED_BY_OTHERS.iter().find(|(p, _)| uri.starts_with(p)) {
                Some((starts, _)) => {
                    others.remove(starts);
                }
                None => refused.push(said),
            }
        }
    }
    let not_there = others.into_iter();
    refused.extend(not_there.map(|starts| format!("{starts} needs no place in ASKED_BY_OTHERS")));
    refused.sort();
    Ok(refused)
}

/// Any answer to `method uri` that is not 401. `None` where it is 401 or where no route takes it.
async fn refusal(
    router: &Router,
    method: &str,
    uri: &str,
    project: &str,
    cookie: Option<&str>,
) -> TestResult<Option<String>> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", HOST)
        .header(HEADER_TENANT_ID, project);
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    let has_body = ["POST", "PUT", "PATCH"].contains(&method);
    let request = if has_body {
        let request = request.header(CONTENT_TYPE, "application/json");
        request.body(Body::from(body()))?
    } else {
        request.body(Body::empty())?
    };
    let answered = router.clone().oneshot(request);
    let Ok(answer) = tokio::time::timeout(ANSWER_WITHIN, answered).await else {
        return Ok(None);
    };
    let answer = answer?;
    let status = answer.status();
    if status == StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    let body = answer.into_body().collect().await?.to_bytes();
    let body = String::from_utf8_lossy(&body).into_owned();
    if is_unrouted(&Answer {
        status,
        body: body.clone(),
    }) {
        return Ok(None);
    }
    let said: String = body.chars().take(160).collect();
    Ok(Some(format!("{status} {said}")))
}

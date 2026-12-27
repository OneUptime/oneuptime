//! The routes behind the check of the installation's cluster key: which of a router's routes
//! they are, found by asking all of them, and what each answers with the key and without.
//! The composed server's tests use it, and the Enterprise module's of its own routes.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt::Debug;
use std::net::Ipv6Addr;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use futures::stream::{self, StreamExt, TryStreamExt};
use http_body_util::BodyExt;
use ou_security::WrongClusterKeyLimit;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

type Failure = Box<dyn Error + Send + Sync>;

/// What the check refuses a request with.
const NO_KEY: &str =
    r#"Cluster key not found. OneUptime's services send it in the "clusterkey" request header."#;
const ANOTHER_KEY: &str = "Invalid cluster key provided";
const SHIPPED_KEY: &str = r#"This cluster key is a value the OneUptime repository ships ("secret", or a "please-change-this-to-random-value" placeholder), so OneUptime does not accept it. Set ONEUPTIME_SECRET to the same long random value on the OneUptime app and on this service."#;
const KEY_IN_ADDRESS: &str = r#"OneUptime takes the cluster key only in the "clusterkey" request header, never in the URL, which proxies and access logs keep. Send it in the header, and if it was sent in a URL, change ONEUPTIME_SECRET on the OneUptime app and on every service that uses it."#;
const REFUSALS: [&str; 5] = [
    NO_KEY,
    ANOTHER_KEY,
    SHIPPED_KEY,
    KEY_IN_ADDRESS,
    WrongClusterKeyLimit::REFUSAL_MESSAGE,
];

/// How many routes are asked at once.
const AT_ONCE: usize = 16;

/// How long an answer may take. The check answers at once: what is still at work after this
/// is the route itself.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// What the parts of a path that name a record are filled with: the id of none.
const NO_RECORD: &str = "7b0e3a52-5c3f-4d6e-9f1a-2b3c4d5e6f70";

/// The check's refusal of a request, or `None` for one that came through to its route.
struct Refusal {
    status: StatusCode,
    headers: HeaderMap,
    message: String,
}

/// A client's address no other test names, so that nobody's wrong keys are counted for it.
fn an_address() -> String {
    let random = Uuid::new_v4().as_u128() >> 32;
    Ipv6Addr::from((0x2001_0db8_u128 << 96) | random).to_string()
}

/// `path`, with an id for each part of it a client fills.
fn filled(path: &str) -> String {
    let mut filled = String::new();
    let mut rest = path;
    while let Some((before, part)) = rest.split_once('{') {
        filled.push_str(before);
        filled.push_str(NO_RECORD);
        rest = part.split_once('}').map_or("", |(_, after)| after);
    }
    filled + rest
}

/// What the check says to a request of `client`, to `route` ("POST /email/send") with `query`
/// after its path.
async fn refusal(
    router: &Router,
    client: &str,
    route: &str,
    query: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<Option<Refusal>, Failure> {
    let (method, path) = route
        .split_once(' ')
        .ok_or("a route is a method and a path")?;
    let mut request = Request::builder()
        .method(method)
        .uri(filled(path) + query)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", client);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let answer = router
        .clone()
        .oneshot(request.body(Body::from(body.to_string()))?);
    let Ok(answer) = tokio::time::timeout(ANSWER_WITHIN, answer).await else {
        return Ok(None);
    };
    let (parts, body) = answer?.into_parts();
    if !parts.status.is_client_error() {
        return Ok(None);
    }
    let body = body.collect().await?.to_bytes();
    let message = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|body| Some(body.get("message")?.as_str()?.to_string()));
    Ok(message
        .filter(|message| REFUSALS.contains(&message.as_str()))
        .map(|message| Refusal {
            status: parts.status,
            headers: parts.headers,
            message,
        }))
}

/// The routes of `path`: its `Allow`, as it answers a method none of them takes, or every
/// method where it does not say.
async fn routes_of(router: &Router, path: &str) -> Result<Vec<String>, Failure> {
    let request = Request::builder()
        .method(Method::TRACE)
        .uri(filled(path))
        .body(Body::empty())?;
    let answer = router.clone().oneshot(request).await?;
    let allowed = answer
        .headers()
        .get(header::ALLOW)
        .and_then(|allowed| allowed.to_str().ok())
        .filter(|allowed| !allowed.is_empty())
        .unwrap_or("GET,POST,PUT,PATCH,DELETE");
    Ok(allowed
        .split(',')
        .map(str::trim)
        .filter(|method| !["HEAD", "OPTIONS"].contains(method))
        .map(|method| format!("{method} {path}"))
        .collect())
}

/// The routes among all that `served` prints that `router` keeps behind the check. (A
/// router's `Debug` names each path it has, and axum has no other way to ask.)
pub async fn internal_routes(router: &Router, served: &impl Debug) -> Result<Vec<String>, Failure> {
    let served = format!("{served:?}");
    let paths: BTreeSet<&str> = served
        .split("RouteId(")
        .filter_map(|entry| entry.split_once("): \"")?.1.split_once('"'))
        .map(|(path, _)| path)
        .collect();
    let client = an_address();
    let client = client.as_str();
    let found: Vec<Vec<String>> = stream::iter(paths)
        .map(|path| async move {
            let mut internal = Vec::new();
            for route in routes_of(router, path).await? {
                let refused = refusal(router, client, &route, "", &[], "{}").await?;
                if refused.is_some_and(|refused| refused.message == NO_KEY) {
                    internal.push(route);
                }
            }
            Ok::<_, Failure>(internal)
        })
        .buffer_unordered(AT_ONCE)
        .try_collect()
        .await?;
    let mut found = found.concat();
    found.sort();
    Ok(found)
}

/// What `routes` answer other than they should. Each takes `key`, the installation's own, in
/// either header, and refuses `another`, one the repository ships, none, and the key anywhere
/// but in its header.
pub async fn answered_amiss(
    router: &Router,
    routes: &[&str],
    key: &str,
    another: &str,
) -> Result<Vec<String>, Failure> {
    let in_address = format!("?clusterkey={key}");
    let in_body = json!({ "clusterkey": key }).to_string();
    let requests = [
        ("the key", "", vec![("clusterkey", key)], "{}", None),
        (
            "the key as x-clusterkey",
            "",
            vec![("x-clusterkey", key)],
            "{}",
            None,
        ),
        ("no key", "", vec![], "{}", Some(NO_KEY)),
        (
            "another key",
            "",
            vec![("clusterkey", another)],
            "{}",
            Some(ANOTHER_KEY),
        ),
        (
            "another key and the key",
            "",
            vec![("clusterkey", another), ("x-clusterkey", key)],
            "{}",
            Some(ANOTHER_KEY),
        ),
        (
            "a shipped key",
            "",
            vec![("clusterkey", "secret")],
            "{}",
            Some(SHIPPED_KEY),
        ),
        (
            "the key in the address",
            &in_address,
            vec![],
            "{}",
            Some(KEY_IN_ADDRESS),
        ),
        (
            "the key in the address and its header",
            &in_address,
            vec![("clusterkey", key)],
            "{}",
            Some(KEY_IN_ADDRESS),
        ),
        ("the key in the body", "", vec![], &in_body, Some(NO_KEY)),
    ];
    let requests = &requests;
    let amiss: Vec<Vec<String>> = stream::iter(routes)
        .map(|route| async move {
            let client = an_address();
            let mut amiss = Vec::new();
            for (what, query, headers, body, expected) in requests {
                let refused = refusal(router, &client, route, query, headers, body).await?;
                let said = refused
                    .as_ref()
                    .map(|refused| (refused.status, refused.message.as_str()));
                if said != expected.map(|expected| (StatusCode::BAD_REQUEST, expected)) {
                    amiss.push(format!("{route}, {what}: {said:?}"));
                }
            }
            Ok::<_, Failure>(amiss)
        })
        .buffer_unordered(AT_ONCE)
        .try_collect()
        .await?;
    Ok(amiss.concat())
}

/// `routes` count the wrong keys of one address together: after ten different ones, sent to
/// one route after the other, each refuses that address for the rest of the quarter of an
/// hour, whatever key it names.
pub async fn wrong_keys_are_counted_together(
    router: &Router,
    routes: &[&str],
    key: &str,
) -> Result<(), Failure> {
    let client = an_address();
    for (n, route) in routes.iter().cycle().take(10).enumerate() {
        let wrong = format!("wrong-key-{n}");
        let refused = refusal(router, &client, route, "", &[("clusterkey", &wrong)], "{}").await?;
        let message = refused.map(|refused| refused.message);
        assert_eq!(message.as_deref(), Some(ANOTHER_KEY), "{route} {wrong}");
    }
    for presented in ["one-wrong-key-more", key] {
        for route in routes {
            let headers = [("clusterkey", presented)];
            let refused = refusal(router, &client, route, "", &headers, "{}")
                .await?
                .ok_or_else(|| format!("{route} took {presented}"))?;
            assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{route}");
            assert_eq!(refused.message, WrongClusterKeyLimit::REFUSAL_MESSAGE);
            let wait = refused.headers.get(header::RETRY_AFTER);
            let wait: u64 = wait.ok_or("no Retry-After")?.to_str()?.parse()?;
            assert!((1..=15 * 60).contains(&wait), "{route}: {wait}");
        }
    }
    Ok(())
}

//! The tables of `rum/session-replay-troubleshooting.md` that say what a recorder is refused
//! with, held to what the recorder's routes answer: the guide names each status and code a
//! request gets, and none that no request gets (#20397).

use crate::replay_routes::chunk;
use axum::body::Body;
use axum::http::{Method, Request};
use http_body_util::BodyExt;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_ingest::auth::{InMemoryTelemetryKeyStore, KeyType, MemoryIngestBuffer, TelemetryKeyPolicy};
use ou_ingest::replay_policy::{
    new_application_view, RumApplicationRow, SessionReplayPolicyRefusal as Refusal,
};
use ou_ingest::session_replay::{
    self, SessionReplayChunkStorage, SessionReplaySettings, SessionReplayState,
    MAX_SESSION_REPLAY_CHUNK_BYTES, MAX_SESSION_REPLAY_CHUNK_OFFSET_MS,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GUIDE: &str = include_str!(
    "../../../../../packages/App/FeatureSet/Docs/Content/en/rum/session-replay-troubleshooting.md"
);
/// What the recorder prints when an answer stops it: the guide says so beside the codes.
const PRINTED: [&str; 2] = ["server-directive", "recorder-stopped-by-server"];

const PROJECT: &str = "20397000-1111-4111-8111-111111111111";
const SERVER: &str = concat!("replay-guide-", "server-", "key");
const BROWSER: &str = concat!("replay-guide-", "browser-", "key");
const PINNED: &str = concat!("replay-guide-", "pinned-", "key");
const OFF: &str = concat!("replay-guide-", "off-", "key");
const MOBILE: &str = concat!("replay-guide-", "mobile-", "key");
const SHOP: &str = "https://shop.example.com";

/// Headers of a request, by name and value.
type Headers<'a> = Vec<(&'a str, &'a str)>;

/// The first and the second cell of each row under `heading`.
fn rows(heading: &str) -> Vec<(&'static str, &'static str)> {
    GUIDE
        .lines()
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .filter_map(|line| line.strip_prefix("| `").map(|_| &line[2..]))
        .filter_map(|line| line.split_once(" | "))
        .collect()
}

/// The codes in `text`: what stands in backticks, in small letters with hyphens.
fn codes(text: &str) -> impl Iterator<Item = &str> {
    text.split('`').skip(1).step_by(2).filter(|piece| {
        piece.contains('-')
            && piece.chars().all(|c| c == '-' || c.is_ascii_lowercase())
            && !PRINTED.contains(piece)
    })
}

/// What the table under `heading` says is refused with one of `statuses`, by status and code: a
/// 403's code stands beside it, any other's in the text of its row.
fn documented(heading: &str, statuses: &[u16]) -> BTreeSet<(u16, String)> {
    let mut said = BTreeSet::new();
    for (first, second) in rows(heading) {
        let status = first
            .trim_matches('`')
            .get(..3)
            .and_then(|n| n.parse().ok());
        let Some(status) = status.filter(|status| statuses.contains(status)) else {
            continue;
        };
        let text = if status == 403 { first } else { second };
        said.extend(codes(text).map(|code| (status, code.to_string())));
    }
    said
}

/// The recorder's routes of an instance that offers replays, over a server key, a Browser key of
/// the shop's origin, one that is also pinned to `web`, one that is switched off, and a Mobile
/// key; `web` and `shop` are recorded from any origin, `web` without its events, and `fenced`
/// from another origin than the shop's.
fn routes() -> Result<axum::Router, Box<dyn std::error::Error>> {
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server("k-server", PROJECT, SERVER));
    let browser = |id: &str, secret: &str| TelemetryKeyPolicy {
        allowed_origins: vec![SHOP.to_string()],
        ..TelemetryKeyPolicy::browser(id, PROJECT, secret)
    };
    keys.upsert_key(browser("k-browser", BROWSER));
    keys.upsert_key(TelemetryKeyPolicy {
        pinned_service_name: Some("web".to_string()),
        ..browser("k-pinned", PINNED)
    });
    keys.upsert_key(TelemetryKeyPolicy {
        enabled: false,
        ..browser("k-off", OFF)
    });
    keys.upsert_key(TelemetryKeyPolicy {
        key_type: KeyType::Mobile,
        pinned_service_name: Some("com.example.shop".to_string()),
        ..TelemetryKeyPolicy::server("k-mobile", PROJECT, MOBILE)
    });
    let storage = SessionReplayChunkStorage::new(
        BlobStore::from_config(&BlobBackendConfig::Memory)?,
        Arc::new(MemoryIngestBuffer::new()),
        false,
    );
    let (state, policies, _) = SessionReplayState::in_memory(keys, storage);
    let state = SessionReplayState {
        settings: Arc::new(SessionReplaySettings {
            enabled_by_default: true,
            ..SessionReplaySettings::default()
        }),
        ..state
    };
    policies.put_project(PROJECT, true);
    for (name, column, value) in [
        ("web", "isProductAnalyticsEnabled", json!(false)),
        ("shop", "isProductAnalyticsEnabled", json!(true)),
        (
            "fenced",
            "sessionReplayAllowedOrigins",
            json!(["https://other.example.com"]),
        ),
    ] {
        let mut view = new_application_view();
        view.insert(column.to_string(), value);
        policies.put_application(
            PROJECT,
            name,
            RumApplicationRow {
                id: format!("a-{name}"),
                updated_at_ms: Some(1),
                view,
            },
        );
    }
    Ok(session_replay::router(state))
}

/// The status of the answer, its code when it has one, and whether it stops the recorder.
async fn ask(
    app: &axum::Router,
    (method, uri): (Method, &str),
    headers: &Headers<'_>,
    body: Vec<u8>,
) -> Result<(u16, Option<String>, bool), Box<dyn std::error::Error>> {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let answer = app.clone().oneshot(request.body(Body::from(body))?).await?;
    let status = answer.status().as_u16();
    let bytes = answer.into_body().collect().await?.to_bytes();
    let said: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let code = said.get("error").or_else(|| said.get("reason"));
    Ok((
        status,
        code.and_then(Value::as_str).map(str::to_string),
        said["directive"] == "stop",
    ))
}

const CHUNK: (Method, &str) = (Method::POST, "/session-replay/v1/chunk");
const CONFIG: (Method, &str) = (Method::GET, "/session-replay/v1/config");
const EVENTS: (Method, &str) = (Method::POST, "/session-replay/v1/events");

/// The headers of a request with the key `token` for the application `app`, and `more`.
fn from<'a>(token: &'a str, app: &'a str, more: &[(&'a str, &'a str)]) -> Headers<'a> {
    let mut headers = vec![
        ("x-oneuptime-token", token),
        ("x-oneuptime-app-identifier", app),
    ];
    headers.extend_from_slice(more);
    headers
}

/// What a key is refused with, whatever it asks for: each code of a 403.
fn refused_keys() -> [(&'static str, Headers<'static>); 4] {
    let shop = [("origin", SHOP)];
    let elsewhere = [("origin", "https://elsewhere.example.com")];
    [
        ("origin-not-allowed", from(BROWSER, "web", &elsewhere)),
        ("key-disabled", from(OFF, "web", &shop)),
        ("key-pinned-to-another-app", from(PINNED, "fenced", &shop)),
        ("mobile-key-not-allowed-here", from(MOBILE, "web", &shop)),
    ]
}

#[tokio::test]
async fn the_guide_names_each_refusal_of_a_chunk_and_no_other() -> TestResult {
    let app = routes()?;
    let web = |more: &[(&'static str, &'static str)]| from(SERVER, "web", more);
    let mobile = ("x-oneuptime-replay-recorder-kind", "rn-view-tree");
    let of = |extra: Value| chunk("web", "s", 0, extra);
    let past_any_session = MAX_SESSION_REPLAY_CHUNK_OFFSET_MS + 1;
    let too_long = (MAX_SESSION_REPLAY_CHUNK_BYTES + 1).to_string();
    let mut unnamed = web(&[]);
    unnamed.pop();
    let mut too_large = from(SERVER, "web", &[]);
    too_large.push(("content-length", &too_long));

    let mut requests: Vec<(u16, &str, Headers<'_>, Vec<u8>)> = vec![
        (400, "empty-body", web(&[]), Vec::new()),
        (400, "missing-envelope", web(&[]), b"{}".to_vec()),
        (400, "envelope-too-large", web(&[]), vec![b' '; 9 * 1024]),
        (400, "malformed-envelope", web(&[]), b"[]\n".to_vec()),
        (
            400,
            "unsupported-wire-version",
            web(&[]),
            of(json!({ "v": 99 })),
        ),
        (
            400,
            "truncated-payload",
            web(&[]),
            of(json!({ "payloadBytes": 9 })),
        ),
        (400, "too-many-frames", web(&[]), of(json!({})).repeat(9)),
        (
            400,
            "chunk-index-malformed",
            web(&[]),
            of(json!({ "chunkIndex": -1 })),
        ),
        (
            400,
            "app-identifier-mismatch",
            web(&[]),
            of(json!({ "appIdentifier": "b" })),
        ),
        (
            400,
            "recorder-kind-mismatch",
            web(&[]),
            of(json!({ "recorderKind": mobile.1 })),
        ),
        (400, "missing-app-identifier", unnamed, of(json!({}))),
        (
            400,
            "invalid-mobile-app-identifier",
            web(&[mobile]),
            of(json!({})),
        ),
        (
            400,
            "unsupported-recorder-kind",
            web(&[("x-oneuptime-replay-recorder-kind", "canvas")]),
            of(json!({})),
        ),
        (413, "payload-too-large", too_large, Vec::new()),
        (
            422,
            "snapshot-too-large",
            web(&[]),
            of(json!({ "payloadBytes": MAX_SESSION_REPLAY_CHUNK_BYTES + 1 })),
        ),
        (
            422,
            "chunk-offset-out-of-bounds",
            web(&[]),
            of(json!({ "chunkEndOffsetMs": past_any_session })),
        ),
        // The application's own list of origins, not the key's.
        (
            403,
            "origin-not-allowed",
            from(BROWSER, "fenced", &[("origin", SHOP)]),
            chunk("fenced", "s", 0, json!({})),
        ),
    ];
    for (code, headers) in refused_keys() {
        requests.push((403, code, headers, of(json!({}))));
    }

    let mut answered = BTreeSet::new();
    for (status, code, headers, body) in requests {
        // One chunk's fault drops that chunk; every other ends the recording.
        let stops = matches!(status, 400 | 403);
        assert_eq!(
            ask(&app, CHUNK, &headers, body).await?,
            (status, Some(code.to_string()), stops),
            "{code}"
        );
        answered.insert((status, code.to_string()));
    }
    assert_eq!(
        documented("#### chunk POST statuses", &[400, 403, 413, 422]),
        answered
    );
    Ok(())
}

#[tokio::test]
async fn the_guide_names_each_refusal_of_the_configuration() -> TestResult {
    let app = routes()?;
    let mut answered = BTreeSet::new();
    for (code, headers) in refused_keys() {
        assert_eq!(
            ask(&app, CONFIG, &headers, Vec::new()).await?,
            (403, Some(code.to_string()), true)
        );
        answered.insert((403, code.to_string()));
    }
    let table = "#### config fetch statuses";
    assert_eq!(documented(table, &[403]), answered);

    let origin = ("origin", SHOP);
    for (status, headers) in [
        (400, vec![("x-oneuptime-token", SERVER)]),
        (401, vec![("x-oneuptime-app-identifier", "web"), origin]),
    ] {
        let (answered, _, _) = ask(&app, CONFIG, &headers, Vec::new()).await?;
        assert_eq!(answered, status);
        let row = format!("`{status}`");
        assert!(rows(table).iter().any(|(first, _)| *first == row), "{row}");
    }
    Ok(())
}

/// What a session is not recorded for, though its key may send: the guide says of each switch, and
/// of the project's plan (#20436), what it is. The plan ends the recording of an open page too.
#[test]
fn the_guide_says_what_keeps_an_application_from_being_recorded() -> TestResult {
    let row = |heading: &str, start: &str| {
        let mut rows = rows(heading).into_iter();
        rows.find(|(first, _)| *first == start)
            .map(|(_, text)| text)
    };
    let details = row("#### disabledReason", "`not-enabled-for-application`");
    let details = details.ok_or("no row of the switches")?;
    for refusal in [
        Refusal::ApplicationNotEnabled,
        Refusal::ProjectNotAllowed,
        Refusal::ApplicationUnknown,
        Refusal::ProjectKilled,
        Refusal::PlanNotIncluded,
    ] {
        let code = format!("`{}`", refusal.as_str());
        assert!(details.contains(&code), "{code}");
    }
    let unstored = row("#### chunk POST statuses", "`204`").ok_or("no row of a 204")?;
    assert!(unstored.contains(Refusal::PlanNotIncluded.as_str()));
    Ok(())
}

/// The lines the recorder prints when it ends on an answer: the guide says of each status it can
/// be what it means.
#[tokio::test]
async fn the_guide_explains_each_status_a_recorder_ends_on() -> TestResult {
    let app = routes()?;
    let nobody = vec![("x-oneuptime-app-identifier", "web"), ("origin", SHOP)];
    let row = |record: &str| {
        let start = format!("| `{record}` |");
        GUIDE.lines().find(|line| line.starts_with(&start))
    };

    let printed = row("chunk-rejected-terminal").ok_or("no row of the chunks")?;
    for (status, headers) in [(401, nobody.clone()), (403, from(OFF, "web", &[]))] {
        let (answered, _, _) = ask(&app, CHUNK, &headers, Vec::new()).await?;
        assert_eq!(answered, status);
        assert!(
            printed.contains(&format!("`status: {status}` is")),
            "{status}"
        );
    }

    let printed = row("analytics-stopped").ok_or("no row of the events")?;
    for (status, headers, body) in [
        (204, from(SERVER, "web", &[]), json!({ "events": [] })),
        (400, from(SERVER, "shop", &[]), json!([])),
        (401, nobody, json!({})),
        (403, from(OFF, "web", &[]), json!({})),
    ] {
        let sent = body.to_string().into_bytes();
        let (answered, _, _) = ask(&app, EVENTS, &headers, sent).await?;
        assert_eq!(answered, status);
        assert!(printed.contains(&format!(" {status} ")), "{status}");
    }
    Ok(())
}

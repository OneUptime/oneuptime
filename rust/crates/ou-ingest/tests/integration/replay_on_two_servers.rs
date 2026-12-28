//! A recording whose pieces are taken by more than one server, or by one that is started again in
//! between: what was typed is hidden, the visit is known, and all of it is kept until the same day,
//! as if one server had taken them all (#17814, #18711).

use crate::replay_and_sourcemaps::{log_scrub_rule, make_replay_frame, send};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_cache::testing::{each_server_cache, ValkeyAway};
use ou_cache::{LocalCacheBackend, ServerCache};
use ou_ingest::auth::{InMemoryTelemetryKeyStore, MemoryIngestBuffer, TelemetryKeyPolicy};
use ou_ingest::replay_policy::{new_application_view, RumApplicationRow};
use ou_ingest::replay_valkey::{drop_counter_key, InMemoryReplayValkey};
use ou_ingest::session_replay::{
    self, SessionReplayChunkStorage, SessionReplaySettings, SessionReplayState,
};
use ou_telemetry::pipelines::{InMemoryScrubRuleStore, ScrubPatternType};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

/// A server of an installation whose project hides what stands under the name of a secret.
struct Server {
    router: axum::Router,
    rows: Arc<MemoryIngestBuffer>,
    counts: Arc<InMemoryReplayValkey>,
}

/// The two rows that a server writes of a piece.
struct Kept {
    chunk: Value,
    session: Value,
}

impl Kept {
    /// The events, as they were kept.
    fn events(&self) -> Result<Value, Error> {
        let payload = self.chunk["payload"].as_str().ok_or("a payload")?;
        Ok(serde_json::from_str(payload)?)
    }
}

impl Server {
    fn start(project: &str, cache: Arc<dyn ServerCache>) -> Result<Self, Error> {
        Self::start_in_mode(project, cache, "MaskSensitiveInputsOnly")
    }

    /// One whose application has a masking mode of its own.
    fn start_in_mode(
        project: &str,
        cache: Arc<dyn ServerCache>,
        masking_mode: &str,
    ) -> Result<Self, Error> {
        let mode = ("sessionReplayMaskingMode", json!(masking_mode));
        Self::start_with(project, cache, mode)
    }

    /// One whose application keeps its recordings for so many days.
    fn start_keeping(project: &str, cache: Arc<dyn ServerCache>, days: i64) -> Result<Self, Error> {
        let retention = ("sessionReplayRetentionInDays", json!(days));
        Self::start_with(project, cache, retention)
    }

    /// One whose application has a setting of its own.
    fn start_with(
        project: &str,
        cache: Arc<dyn ServerCache>,
        (setting, value): (&str, Value),
    ) -> Result<Self, Error> {
        let rows = Arc::new(MemoryIngestBuffer::new());
        let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
        let storage = SessionReplayChunkStorage::new(blob, rows.clone(), false).with_cache(cache);
        let keys = Arc::new(InMemoryTelemetryKeyStore::new());
        keys.upsert_key(TelemetryKeyPolicy::server("key", project, "shop-key"));
        let rules = Arc::new(InMemoryScrubRuleStore::new());
        let secrets = log_scrub_rule("secrets", ScrubPatternType::SensitiveKeys, None, &[]);
        rules.set_log_rules(project, vec![secrets]);
        let (state, policies, _) = SessionReplayState::in_memory(keys, storage);
        policies.put_project(project, true);
        let mut view = new_application_view();
        view.insert(setting.to_string(), value);
        let application = RumApplicationRow {
            id: "shop-id".to_string(),
            updated_at_ms: Some(1),
            view,
        };
        policies.put_application(project, "shop", application);
        let settings = SessionReplaySettings {
            enabled_by_default: true,
            ..SessionReplaySettings::default()
        };
        let counts = Arc::new(InMemoryReplayValkey::default());
        let state = SessionReplayState {
            settings: Arc::new(settings),
            valkey: Some(counts.clone()),
            ..state
        };
        let router = session_replay::router(state.with_scrub_rules(rules));
        Ok(Self {
            router,
            rows,
            counts,
        })
    }

    /// Accepts piece `index` of the visit: its `events`, and what `more` its envelope says.
    async fn accept(&self, index: u32, events: &Value, more: Value) -> TestResult {
        let payload = events.to_string();
        let mut envelope = json!({
            "v": 1, "appIdentifier": "shop", "sessionId": "visit", "tabId": "page",
            "chunkIndex": index, "payloadEncoding": "identity", "payloadBytes": payload.len(),
            "consentState": "Granted", "eventCount": 2,
        });
        for (key, value) in more.as_object().ok_or("an object")? {
            envelope[key] = value.clone();
        }
        let request = Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "shop-key")
            .header("x-oneuptime-app-identifier", "shop")
            .body(Body::from(make_replay_frame(envelope, payload.as_bytes())))?;
        let (status, _, body) = send(&self.router, request).await?;
        let answer = String::from_utf8_lossy(&body);
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        Ok(())
    }

    /// Accepts piece `index` of the visit, and answers with what it kept of it.
    async fn take(&self, index: u32, events: &Value, more: Value) -> Result<Kept, Error> {
        self.accept(index, events, more).await?;
        let last = |table| self.rows.rows_for_table(table).pop().ok_or(table);
        let (chunk, session) = (last("RumSessionChunkV1")?, last("RumSessionV1")?);
        assert_eq!(chunk["chunkIndex"], index);
        Ok(Kept { chunk, session })
    }
}

/// A project of its own: the tests share a Valkey.
fn a_project() -> String {
    format!("project-{}", Uuid::new_v4())
}

/// The page as it is when the recording begins. The project's rule hides the first field by its
/// name, and the server the second by its own; the third holds no secret.
fn page() -> Value {
    let field = |id: u32, name: &str| json!({ "type": 2, "id": id, "tagName": "input", "attributes": { "name": name } });
    json!([{ "type": 2, "data": { "node": { "type": 0, "id": 1, "childNodes": [
        field(11, "access-key"), field(12, "pin"), field(13, "city")
    ] } } }])
}

/// What a visitor types into each of the three fields: it names them by their ids alone.
fn typed() -> Value {
    let input =
        |id: u32, text: &str| json!({ "type": 3, "data": { "source": 5, "id": id, "text": text } });
    json!([
        input(11, "zq81-opaque"),
        input(12, "4711"),
        input(13, "Springfield")
    ])
}

/// The same, as a page that sets its fields' values itself changes them.
fn set() -> Value {
    let value = |id: u32, value: &str| json!({ "id": id, "attributes": { "value": value } });
    json!([{ "type": 3, "data": { "source": 0, "attributes": [
        value(11, "zq81-opaque"), value(12, "4711"), value(13, "Springfield")
    ] } }])
}

/// What `server` keeps of the text typed into each of the fields, in piece `index`.
async fn kept_of_typed(server: &Server, index: u32) -> Result<[Value; 3], Error> {
    let events = server.take(index, &typed(), json!({})).await?.events()?;
    Ok([0, 1, 2].map(|at| events[at]["data"]["text"].clone()))
}

/// What is hidden for its field's name is hidden by every server of an installation, and by one
/// that was started again: by the project's rule, by the server's own, typed or set by the page.
/// The text of other fields is kept.
#[tokio::test]
async fn a_field_is_hidden_by_its_name_whichever_server_takes_what_is_typed() -> TestResult {
    let hidden = ["[REDACTED]", "•••", "Springfield"].map(Value::from);
    for cache in each_server_cache().await? {
        let project = a_project();
        let first = Server::start(&project, cache.clone())?;
        first.take(0, &page(), json!({})).await?;

        let second = Server::start(&project, cache.clone())?;
        assert_eq!(kept_of_typed(&second, 1).await?, hidden, "{cache:?}");
        let changed = second.take(2, &set(), json!({})).await?.events()?;
        let changed = &changed[0]["data"]["attributes"];
        let changed = [0, 1, 2].map(|at| changed[at]["attributes"]["value"].clone());
        assert_eq!(changed, hidden, "{cache:?}");

        // A field that the second server saw first is known to the first one.
        let added = json!([{ "type": 3, "data": { "source": 0, "adds": [
            { "parentId": 1, "node": { "type": 2, "id": 14, "tagName": "input", "attributes": { "name": "access-key" } } }
        ] } }]);
        second.take(3, &added, json!({})).await?;
        let typed =
            json!([{ "type": 3, "data": { "source": 5, "id": 14, "text": "zq82-opaque" } }]);
        let events = first.take(4, &typed, json!({})).await?.events()?;
        assert_eq!(events[0]["data"]["text"], "[REDACTED]", "{cache:?}");
        assert_eq!(kept_of_typed(&first, 5).await?, hidden, "{cache:?}");
    }
    Ok(())
}

/// In the mode "Mask inputs only" a server hides what every field holds, though the recorder let
/// it through: what the page has in it at first, what the page changes it to and what is typed.
/// What stands on a button is a text of the page, and is kept.
#[tokio::test]
async fn what_people_type_is_hidden_in_the_mode_that_masks_inputs() -> TestResult {
    let field = |id: u32, attributes: Value| json!({ "type": 2, "id": id, "tagName": "input", "attributes": attributes });
    let page = json!([{ "type": 2, "data": { "node": { "type": 0, "id": 1, "childNodes": [
        field(13, json!({ "name": "city", "value": "Springfield" })),
        field(14, json!({ "type": "submit", "value": "Order now" })),
    ] } } }]);
    let changed = json!([{ "type": 3, "data": { "source": 0, "attributes": [
        { "id": 13, "attributes": { "value": "Springfield" } },
        { "id": 14, "attributes": { "value": "Ordering" } },
    ] } }]);
    let typed = json!([{ "type": 3, "data": { "source": 5, "id": 13, "text": "Springfield" } }]);
    for cache in each_server_cache().await? {
        for (mode, city) in [
            ("MaskInputsOnly", "•••"),
            ("MaskSensitiveInputsOnly", "Springfield"),
        ] {
            let project = a_project();
            let first = Server::start_in_mode(&project, cache.clone(), mode)?;
            let events = first.take(0, &page, json!({})).await?.events()?;
            let fields = &events[0]["data"]["node"]["childNodes"];
            assert_eq!(fields[0]["attributes"]["value"], city, "{mode}");
            assert_eq!(fields[1]["attributes"]["value"], "Order now", "{mode}");

            let second = Server::start_in_mode(&project, cache.clone(), mode)?;
            let events = second.take(1, &changed, json!({})).await?.events()?;
            let fields = &events[0]["data"]["attributes"];
            assert_eq!(fields[0]["attributes"]["value"], city, "{mode}");
            assert_eq!(fields[1]["attributes"]["value"], "Ordering", "{mode}");
            let events = second.take(2, &typed, json!({})).await?.events()?;
            assert_eq!(events[0]["data"]["text"], city, "{mode}");
        }
    }
    Ok(())
}

/// Under "Mask all text" a page shows its own words with the class `oneuptime-unmask`, and the
/// recorder hides the others. The server keeps the words of such a piece, and hides every text of
/// one that was recorded in another mode or does not say in which.
#[tokio::test]
async fn the_words_that_a_page_shows_are_kept_under_mask_all_text() -> TestResult {
    let page = json!([{ "type": 2, "data": { "node": { "type": 0, "id": 1, "childNodes": [
        { "type": 2, "id": 2, "tagName": "h1", "attributes": { "class": "oneuptime-unmask" },
          "childNodes": [{ "type": 3, "id": 3, "textContent": "Orders" }] },
        { "type": 2, "id": 4, "tagName": "p", "attributes": {},
          "childNodes": [{ "type": 3, "id": 5, "textContent": "••••" }] }
    ] } } }]);
    let changed = json!([{ "type": 3, "data": { "source": 0,
        "adds": [{ "parentId": 2, "node": { "type": 3, "id": 6, "textContent": "Invoices" } }],
        "texts": [{ "id": 3, "value": "Returns" }]
    } }]);
    for (said, is_shown) in [
        (json!({ "maskingMode": "MaskAllText" }), true),
        (json!({ "maskingMode": "MaskSensitiveInputsOnly" }), false),
        (json!({}), false),
    ] {
        let cache = Arc::new(LocalCacheBackend::new(100));
        let server = Server::start_in_mode(&a_project(), cache, "MaskAllText")?;
        let events = server.take(0, &page, said.clone()).await?.events()?;
        let nodes = &events[0]["data"]["node"]["childNodes"];
        let kept = |word: &'static str| if is_shown { word } else { "••••" };
        assert_eq!(
            nodes[0]["childNodes"][0]["textContent"],
            kept("Orders"),
            "{said}"
        );
        assert_eq!(nodes[1]["childNodes"][0]["textContent"], "••••", "{said}");
        let events = server.take(1, &changed, said.clone()).await?.events()?;
        let change = &events[0]["data"];
        assert_eq!(
            change["adds"][0]["node"]["textContent"],
            kept("Invoices"),
            "{said}"
        );
        assert_eq!(change["texts"][0]["value"], kept("Returns"), "{said}");
    }
    Ok(())
}

/// A server that does not know the fields of a page keeps nothing that is typed into them, until
/// the page is recorded whole again.
#[tokio::test]
async fn what_is_typed_into_an_unknown_field_is_not_kept() -> TestResult {
    let project = a_project();
    let server = Server::start(&project, Arc::new(LocalCacheBackend::new(100)))?;
    let hidden = ["•••"; 3].map(Value::from);
    assert_eq!(kept_of_typed(&server, 1).await?, hidden);

    server.take(2, &page(), json!({})).await?;
    let known = ["[REDACTED]", "•••", "Springfield"].map(Value::from);
    assert_eq!(kept_of_typed(&server, 3).await?, known);
    Ok(())
}

/// While the cache does not answer, a server goes on with what it has seen itself: of the page's
/// fields, and of the visit.
#[tokio::test]
async fn a_server_knows_what_it_has_seen_while_the_cache_is_away() -> TestResult {
    let server = Server::start(&a_project(), Arc::new(ValkeyAway))?;
    let said = json!({ "meta": { "browserName": "Firefox" } });
    server.take(0, &page(), said).await?;
    let known = ["[REDACTED]", "•••", "Springfield"].map(Value::from);
    assert_eq!(kept_of_typed(&server, 1).await?, known);

    let session = server.take(2, &typed(), json!({})).await?.session;
    assert_eq!(session["browserName"], "Firefox");
    assert_eq!(session["chunkCount"], 3);
    Ok(())
}

/// The first piece alone says who the visitor is, and its arrival is the start of a session whose
/// clock is wrong. The rows that another server writes of a later piece say the same.
#[tokio::test]
async fn a_visit_is_known_by_its_first_piece_whichever_server_takes_the_next() -> TestResult {
    for cache in each_server_cache().await? {
        let project = a_project();
        let of = |start_ms: u32, end_ms: u32| {
            json!({
                "sessionStartUnixMs": 4_102_444_800_000_i64,
                "chunkStartOffsetMs": start_ms, "chunkEndOffsetMs": end_ms,
                "url": format!("https://shop.example.com/{end_ms}"),
                "signals": { "clickCount": 2 },
            })
        };
        let mut said = of(0, 1_000);
        said["hasFullSnapshot"] = json!(true);
        said["meta"] = json!({
            "entryUrl": "https://shop.example.com/welcome",
            "browserName": "Firefox", "osName": "Linux", "deviceType": "desktop",
            "viewportWidth": 1280, "viewportHeight": 720, "appVersion": "1.2.3",
            "identifiedUserRef": "visitor-7", "identifiedUserTraits": { "plan": "team" },
            "tags": { "region": "north", "access-key": "zq81-opaque" },
        });
        let first = Server::start(&project, cache.clone())?;
        let opened = first.take(0, &page(), said).await?;

        // Another moment, which would be another start.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let second = Server::start(&project, cache.clone())?;
        let went_on = second.take(1, &typed(), of(1_000, 3_000)).await?;

        for fact in [
            "startTime",
            "entryUrl",
            "browserName",
            "osName",
            "deviceType",
            "viewportWidth",
            "viewportHeight",
            "appVersion",
            "identifiedUserKey",
            "identifiedUserLabel",
            "identifiedUserTraits",
            "tags",
            "fullSnapshotChunkIndexes",
        ] {
            assert_eq!(went_on.session[fact], opened.session[fact], "{fact}");
        }
        assert_eq!(went_on.session["identifiedUserLabel"], "visitor-7");
        assert_eq!(went_on.session["browserName"], "Firefox");
        assert_eq!(
            went_on.session["tags"],
            json!({ "region": "north", "access-key": "[REDACTED]" })
        );
        for (counted, both) in [
            ("chunkCount", 2),
            ("maxChunkIndex", 1),
            ("eventCount", 4),
            ("clickCount", 4),
            ("durationMs", 3_000),
        ] {
            assert_eq!(went_on.session[counted], both, "{counted}");
        }
        // The first piece arrives again, at the server that has not seen it, and a page that was
        // opened beside this one numbers its own pieces from 0.
        let again = second.take(0, &page(), of(0, 1_000)).await?.session;
        assert_eq!(
            (&again["chunkCount"], &again["clickCount"]),
            (&json!(2), &json!(4))
        );
        assert_eq!(again["exitUrl"], went_on.session["exitUrl"]);
        let mut beside = of(3_000, 4_000);
        beside["tabId"] = json!("another page");
        let beside = first.take(0, &page(), beside).await?.session;
        assert_eq!(
            (&beside["chunkCount"], &beside["clickCount"]),
            (&json!(3), &json!(6))
        );

        let start = &opened.chunk["sessionStartTime"];
        assert_eq!(&went_on.chunk["sessionStartTime"], start, "{cache:?}");
        // The second piece begins where the first one ends.
        assert_eq!(
            went_on.chunk["chunkStartTime"],
            opened.chunk["chunkEndTime"]
        );
    }
    Ok(())
}

/// What a recorder says of the piece from `start_ms` to fifteen seconds later, of a visit that
/// began at `began`, when it sends it at `sent`.
fn piece_at(began: DateTime<Utc>, start_ms: i64, sent: DateTime<Utc>) -> Value {
    json!({
        "sessionStartUnixMs": began.timestamp_millis(),
        "clientSendUnixMs": sent.timestamp_millis(),
        "chunkStartOffsetMs": start_ms, "chunkEndOffsetMs": start_ms + 15_000,
    })
}

fn days_after(began: DateTime<Utc>, days: i64) -> String {
    let expiry = began + ChronoDuration::days(days);
    expiry.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// A visit goes as a whole: every piece of it and each header say the same expiry, whichever
/// server takes the piece, after a restart too, and when the retention is changed meanwhile. It is
/// the retention that the application had when the visit began, counted from then.
#[tokio::test]
async fn a_visit_expires_as_a_whole_whichever_server_takes_its_pieces() -> TestResult {
    for cache in each_server_cache().await? {
        for clock_is_behind in [ChronoDuration::zero(), ChronoDuration::days(2)] {
            let project = a_project();
            let sent = Utc::now() - clock_is_behind;
            let began = sent - ChronoDuration::minutes(30);
            let one = Server::start_keeping(&project, cache.clone(), 7)?;
            let another = Server::start_keeping(&project, cache.clone(), 30)?;
            let taken = [
                one.take(0, &page(), piece_at(began, 0, sent)).await?,
                another
                    .take(1, &typed(), piece_at(began, 15_000, sent))
                    .await?,
                Server::start_keeping(&project, cache.clone(), 90)?
                    .take(2, &typed(), piece_at(began, 30_000, sent))
                    .await?,
                one.take(3, &typed(), piece_at(began, 45_000, sent)).await?,
            ];
            let first = taken[0].chunk["retentionDate"].as_str().ok_or("a date")?;
            for kept in &taken {
                assert_eq!(kept.chunk["retentionDate"], first, "{cache:?}");
                assert_eq!(kept.session["retentionDate"], first, "{cache:?}");
                assert_eq!(kept.session["startTime"], taken[0].session["startTime"]);
            }
            // A clock that is days behind takes no more than the length of a session from it.
            let least = Utc::now() - ChronoDuration::hours(5);
            let is_right = if clock_is_behind.is_zero() {
                first == days_after(began, 7)
            } else {
                first > days_after(least, 7).as_str()
            };
            assert!(is_right, "{first} {clock_is_behind}");
        }
    }
    Ok(())
}

/// A recording that was made without a connection is kept as long as one that was sent at once,
/// and not some days longer. Of one whose retention is over by then nothing is stored, and the
/// recording health of its application says so.
#[tokio::test]
async fn a_recording_sent_days_later_is_kept_from_when_it_was_made() -> TestResult {
    let made = Utc::now() - ChronoDuration::days(2);
    let late = || piece_at(made, 0, Utc::now());
    let project = a_project();
    let cache = || Arc::new(LocalCacheBackend::new(100));

    let week = Server::start_keeping(&project, cache(), 7)?;
    let kept = week.take(0, &page(), late()).await?;
    assert_eq!(kept.chunk["retentionDate"], days_after(made, 7));
    assert_eq!(kept.session["retentionDate"], days_after(made, 7));

    let day = Server::start_keeping(&project, cache(), 1)?;
    day.accept(0, &page(), late()).await?;
    for table in ["RumSessionChunkV1", "RumSessionV1"] {
        assert!(day.rows.rows_for_table(table).is_empty(), "{table}");
    }
    let health = drop_counter_key(&project, "shop", Utc::now());
    let dropped = day.counts.hash_entries(&health);
    assert_eq!(dropped.get("past-retention"), Some(&1), "{dropped:?}");
    Ok(())
}

//! A request of many small records. Each takes more in memory than it is long, so what they take
//! is counted before they are read, whichever protocol they come by.

use crate::logged::Logged;
use crate::shared_texts::{
    answer, answer_of, sent, Sent, TestResult, JSON, KEY, KEY_ID, PROJECT, PROTOBUF,
    SECURITY_EVENTS,
};
use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_runtime::testing::OtherWork;
use serde_json::json;
use std::io::Write as _;
use std::time::Duration;

/// How many records a request has: objects of a JSON list, lines of text, or protobuf messages.
pub(crate) struct Records {
    pub(crate) objects: usize,
    pub(crate) lines: usize,
    pub(crate) messages: usize,
}

impl Records {
    /// A list of objects without a field.
    pub(crate) fn list(&self) -> String {
        format!("[{{}}{}]", ",{}".repeat(self.objects - 1))
    }

    fn lines(&self, line: &str) -> String {
        format!("{line}\n").repeat(self.lines)
    }

    /// Messages without a field, each the field `number` of the one that holds them.
    fn messages(&self, number: u8) -> Vec<u8> {
        [number << 3 | 2, 0].repeat(self.messages)
    }
}

fn metrics(records: &Records) -> [Sent; 6] {
    let list = records.list();
    let json = |uri: &str, body: String| sent(uri, JSON, body.into_bytes(), "MetricItemV3");
    let protobuf = |uri: &str, content_type, number| {
        sent(uri, content_type, records.messages(number), "MetricItemV3")
    };
    let version_2 = "application/x-protobuf;proto=io.prometheus.write.v2.Request";
    [
        protobuf("/prometheus/api/v1/write", PROTOBUF, 1),
        protobuf("/prometheus/api/v1/write", version_2, 5),
        json("/datadog/api/v1/series", format!(r#"{{"series":{list}}}"#)),
        protobuf("/datadog/api/v2/series", PROTOBUF, 1),
        protobuf("/datadog/api/beta/sketches", PROTOBUF, 1),
        json("/datadog/api/v1/check_run", list),
    ]
}

fn traces(records: &Records) -> [Sent; 4] {
    let json = |traces: String| {
        sent(
            "/datadog/v0.3/traces",
            JSON,
            traces.into_bytes(),
            "SpanItemV3",
        )
    };
    // A tag holds a list as text. What is in its one entry is never looked at.
    let in_a_tag = |name: &str| {
        let list = format!(r#"[{{"x":{}}}]"#, records.list());
        let span = json!({ "trace_id": 1, "span_id": 2, "name": "web", "meta": { name: list } });
        json(json!([[span]]).to_string())
    };
    let of_the_agent = records.messages(5);
    [
        json(format!("[{}]", records.list())),
        in_a_tag("events"),
        in_a_tag("_dd.span_links"),
        sent(
            "/datadog/api/v0.2/traces",
            PROTOBUF,
            of_the_agent,
            "SpanItemV3",
        ),
    ]
}

fn logs(records: &Records) -> Vec<Sent> {
    let list = records.list();
    let json = |uri: &str, body: String| sent(uri, JSON, body.into_bytes(), "LogItemV3");
    let lines = |uri: &str, content_type, line: &str| {
        sent(uri, content_type, records.lines(line).into(), "LogItemV3")
    };
    let envelope = format!("{{}}\n{{\"type\":\"log\"}}\n{{\"items\":{list}}}\n");
    vec![
        json("/loki/api/v1/push", format!(r#"{{"streams":{list}}}"#)),
        sent(
            "/loki/api/v1/push",
            PROTOBUF,
            records.messages(1),
            "LogItemV3",
        ),
        json("/datadog/api/v2/logs", list.clone()),
        json("/services/collector", "{}".repeat(records.objects)),
        lines("/services/collector/raw", "text/plain", "a"),
        json(
            "/sentry/api/1/store/",
            format!(r#"{{"breadcrumbs":{list}}}"#),
        ),
        sent(
            "/sentry/api/1/envelope/",
            "application/x-sentry-envelope",
            envelope.into_bytes(),
            "LogItemV3",
        ),
        json("/fluentd/v1/logs", list.clone()),
        lines("/fluentd/v1/logs", "application/x-ndjson", r#"{"a":1}"#),
        lines("/fluentd/v1/logs", "text/plain", "a"),
        json("/syslog/v1/logs", format!(r#"{{"messages":{list}}}"#)),
        lines("/syslog/v1/logs", "text/plain", "a"),
        json("/vercel/v1/logs", list),
        lines("/vercel/v1/logs", "application/x-ndjson", "{}"),
    ]
}

/// The records Firehose delivers are packed each for itself.
fn firehose(records: &Records) -> std::io::Result<Vec<Sent>> {
    let list = records.list();
    let events = format!(r#"{{"messageType":"DATA_MESSAGE","logEvents":{list}}}"#);
    let lines = records.lines("a");
    // An export of one resource without a field, after its length.
    let frames = [2, 1 << 3 | 2, 0].repeat(records.messages);
    [
        ("logs", events.as_bytes()),
        ("logs", lines.as_bytes()),
        ("metrics", frames.as_slice()),
    ]
    .into_iter()
    .map(|(signal, record)| {
        let mut packed = GzEncoder::new(Vec::new(), Compression::default());
        packed.write_all(record)?;
        let data = BASE64_STD.encode(packed.finish()?);
        let delivery = json!({ "requestId": "delivery-1", "records": [{ "data": data }] });
        let uri = format!("/aws-firehose/v1/{signal}");
        Ok(sent(
            &uri,
            JSON,
            delivery.to_string().into_bytes(),
            "LogItemV3",
        ))
    })
    .collect()
}

fn profiles(records: &Records) -> [Sent; 4] {
    let push = "/pyroscope/push.v1.PusherService/Push";
    let ingest = "/pyroscope/ingest?name=shop";
    let profile = |uri: &str, content_type, body| sent(uri, content_type, body, "ProfileItemV3");
    [
        profile(
            push,
            JSON,
            format!(r#"{{"series":{}}}"#, records.list()).into_bytes(),
        ),
        profile(push, "application/proto", records.messages(1)),
        // The samples of a profile, and the same as lines of text.
        profile(ingest, "application/octet-stream", records.messages(2)),
        profile(
            ingest,
            "text/plain",
            "a 1\n".repeat(records.messages).into_bytes(),
        ),
    ]
}

/// What other services send of themselves, all of it JSON but the lines of a security device.
fn feeds(records: &Records) -> Vec<Sent> {
    let list = records.list();
    let holding = |name: &str| format!(r#"{{"hostName":"phone","{name}":{list}}}"#);
    let fivetran = format!("/fivetran/v1/webhook/{KEY_ID}");
    let airbyte = format!("/airbyte/v1/webhook/{KEY}");
    let lines = records.lines("CEF:0|Acme|Door|1|7|opened|3|");
    let feeds = [
        ("/change-events/v1/ingest", list.clone()),
        ("/openlineage/api/v1/lineage", list.clone()),
        ("/dbt/v1/artifacts", holding("results")),
        ("/kubernetes-cost/ingest", holding("allocations")),
        (fivetran.as_str(), holding("data")),
        (airbyte.as_str(), holding("data")),
        ("/dsyms/v1/upload", holding("symbolFiles")),
        ("/android-agent/v1/log-sessions", holding("sessions")),
        ("/security-events/v1/ingest", list.clone()),
        ("/security-events/v1/ingest", lines),
    ];
    feeds
        .into_iter()
        .map(|(uri, body)| sent(uri, JSON, body.into_bytes(), SECURITY_EVENTS))
        .collect()
}

pub(crate) fn requests(records: &Records) -> std::io::Result<Vec<Sent>> {
    let mut requests = logs(records);
    requests.extend(metrics(records));
    requests.extend(traces(records));
    requests.extend(firehose(records)?);
    requests.extend(profiles(records));
    requests.extend(feeds(records));
    Ok(requests)
}

/// More records than a request may have.
const MANY: Records = Records {
    objects: 1_100_000,
    lines: 270_000,
    messages: 2_200_000,
};

#[tokio::test]
async fn a_request_of_many_small_records_is_held_to_a_limit() -> TestResult {
    let few = Records {
        objects: 3,
        lines: 3,
        messages: 3,
    };
    // Every protocol that has it wrong is named.
    let mut wrong = Vec::new();
    for (records, are_too_many) in [(&few, false), (&MANY, true)] {
        for request in requests(records)? {
            let (uri, content_type) = (request.uri.clone(), request.content_type);
            let (status, answer, rows) = answer(request).await?;
            let said = " MB once its records are unpacked, more than is accepted at once";
            let is_refused = status == StatusCode::PAYLOAD_TOO_LARGE;
            let is_right = if are_too_many {
                is_refused && answer.contains(said) && rows == 0
            } else {
                !is_refused && !status.is_server_error()
            };
            if !is_right {
                let answer: String = answer.chars().take(200).collect();
                wrong.push(format!(
                    "{uri} as {content_type}, too many: {are_too_many}: {status}, {rows} rows stored, {answer}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A delivery of Firehose's is counted before it is read, whatever its records hold: its id may be
/// any JSON, and a record may say nothing. One of thousands of lines is no more than usual.
#[tokio::test]
async fn a_firehose_delivery_is_held_to_a_limit_before_it_is_read() -> TestResult {
    let many = MANY.list();
    let line = json!({ "data": BASE64_STD.encode("order 7 is paid") });
    let usual = json!({
        "requestId": "delivery-1",
        "timestamp": 1_766_500_000_000_u64,
        "records": vec![line; 10_000],
    });
    for (delivery, expected) in [
        (usual.to_string(), (StatusCode::OK, 10_000)),
        (
            format!(r#"{{"requestId":{many},"records":[]}}"#),
            (StatusCode::PAYLOAD_TOO_LARGE, 0),
        ),
        (
            format!(r#"{{"requestId":"delivery-1","records":{many}}}"#),
            (StatusCode::PAYLOAD_TOO_LARGE, 0),
        ),
    ] {
        let begin: String = delivery.chars().take(40).collect();
        let uri = "/aws-firehose/v1/logs";
        let request = sent(uri, JSON, delivery.into_bytes(), "LogItemV3");
        let (status, answer, rows) = answer(request).await?;
        assert_eq!((status, rows), expected, "{begin}: {answer}");
        let is_told = answer.contains(" MB once its records are unpacked");
        assert_eq!(is_told, !status.is_success(), "{begin}: {answer}");
    }
    Ok(())
}

/// A record or a profile that breaks off is left out, but it was unpacked until there. That counts
/// toward what its request may come to, or a small one could hold thousands of them.
#[tokio::test]
async fn packed_parts_that_break_off_count_too() -> TestResult {
    let broken = |mebibytes: usize| -> std::io::Result<String> {
        let mut packed = GzEncoder::new(Vec::new(), Compression::default());
        packed.write_all(&vec![0; mebibytes * 1024 * 1024])?;
        let packed = packed.finish()?;
        // Without the checksum at its end.
        Ok(BASE64_STD.encode(&packed[..packed.len() - 8]))
    };
    let delivery = |parts: &[&str]| {
        let records: Vec<_> = parts.iter().map(|part| json!({ "data": part })).collect();
        let body = json!({ "requestId": "delivery-1", "records": records }).to_string();
        sent("/aws-firehose/v1/logs", JSON, body.into(), "LogItemV3")
    };
    let push = |parts: &[&str]| {
        let samples: Vec<_> = parts
            .iter()
            .map(|part| json!({ "rawProfile": part }))
            .collect();
        let body = json!({ "series": [{ "labels": [], "samples": samples }] }).to_string();
        let uri = "/pyroscope/push.v1.PusherService/Push";
        sent(uri, JSON, body.into(), "ProfileItemV3")
    };
    let whole = BASE64_STD.encode("main;handle 5");
    let (record, profile) = (broken(7)?, broken(30)?);
    let mut answers = Vec::new();
    for request in [
        delivery(&[&record, &whole]),
        push(&[&profile, &whole]),
        delivery(&[&record, &record, &record, &record, &record, &whole]),
        push(&[&profile, &profile, &profile, &whole]),
    ] {
        let (status, _, rows) = answer(request).await?;
        answers.push((status, rows > 0));
    }
    let stored = (StatusCode::OK, true);
    let refused = (StatusCode::PAYLOAD_TOO_LARGE, false);
    assert_eq!(answers, [stored, stored, refused, refused]);
    Ok(())
}

/// A sender that goes on with such requests is one line in the log: whose it is, where it sends
/// them and what it was told. A cloud's stream is of a project too, as a key is.
#[tokio::test]
async fn a_project_whose_requests_are_refused_for_their_size_is_logged_once() -> TestResult {
    let (logged, _guard) = Logged::start();
    let requests = firehose(&MANY)?.into_iter().chain(logs(&MANY));
    for request in requests.take(4) {
        let uri = request.uri.clone();
        let (status, answer, _) = answer(request).await?;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{uri}: {answer}");
    }
    let lines = logged.with("refused for its size");
    assert_eq!(lines.len(), 1, "{lines:?}");
    for part in [
        PROJECT,
        "/aws-firehose/v1/logs",
        "Send fewer records in a request",
    ] {
        assert!(lines[0].contains(part), "{part} is not in {}", lines[0]);
    }
    Ok(())
}

/// So many records that a request of them is too long to be read in place, in each protocol.
const SEVERAL: Records = Records {
    objects: 22_000,
    lines: 33_000,
    messages: 33_000,
};

/// To read and store such a request takes seconds in a debug build. Others have their turn after a
/// hundredth of one, or go on meanwhile where a step has no parts.
const LONGEST_WAIT: Duration = Duration::from_millis(250);

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn others_go_on_while_a_request_of_several_records_is_read_and_stored(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let posts = async {
        let others = OtherWork::begin();
        let mut waits = Vec::new();
        for request in requests(&SEVERAL)? {
            let name = format!("{} as {}", request.uri, request.content_type);
            tokio::task::yield_now().await;
            others.longest_wait();
            let answered = answer_of(request, true).await;
            let answered = answered.map_err(|error| format!("{name}: {error}"))?;
            tokio::task::yield_now().await;
            assert!(
                !answered.status.is_server_error(),
                "{name}: {}",
                answered.text
            );
            waits.push((others.longest_wait(), name));
        }
        // Every protocol that has it wrong is named.
        waits.retain(|(wait, _)| *wait > LONGEST_WAIT);
        assert!(waits.is_empty(), "{waits:#?}");
        Ok(())
    };
    tokio::spawn(posts).await?
}

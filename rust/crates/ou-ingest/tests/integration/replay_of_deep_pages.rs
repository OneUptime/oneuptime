//! Recordings of pages whose elements stand deep inside one another, and pieces of a recording
//! that cannot be read by themselves.

use crate::replay_and_sourcemaps::{log_scrub_rule, make_replay_frame};
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_ingest::auth::MemoryIngestBuffer;
use ou_ingest::replay_policy::{new_application_view, policy_of, RumApplicationRow};
use ou_ingest::session_replay::{
    FrameOutcome, SessionReplayChunkStorage, SessionReplayEnvelopeParser,
};
use ou_telemetry::pipelines::{compile_scrub_rules, ScrubPatternType};
use ou_testkit::block_on_a_server_thread;
use serde_json::json;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The most elements inside one another of a page that is kept.
const DEEPEST: usize = 254;

/// A page whose `elements` stand inside one another, the innermost a field for a password.
fn page(elements: usize, title: &str, value: &str) -> String {
    let field = format!(
        r#"{{"attributes":{{"title":"{title}","type":"password","value":"{value}"}},"id":2,"tagName":"input","type":2}}"#
    );
    let around = elements - 1;
    let opened = r#"{"attributes":{},"childNodes":["#.repeat(around);
    let closed = r#"],"id":3,"tagName":"div","type":2}"#.repeat(around);
    format!(
        r#"[{{"data":{{"node":{{"childNodes":[{opened}{field}{closed}],"id":1,"type":0}}}},"type":2}}]"#
    )
}

/// What a server keeps of a piece of a recording, or why it keeps nothing. `parts`: how many the
/// recorder cut it into. `has_rule`: whether the project hides email addresses.
async fn keep(
    payload: String,
    parts: u8,
    has_rule: bool,
) -> Result<Result<String, &'static str>, String> {
    let envelope = json!({
        "v": 1, "appIdentifier": "shop", "sessionId": "visit", "tabId": "page", "chunkIndex": 0,
        "payloadEncoding": "identity", "payloadBytes": payload.len(), "consentState": "Granted",
        "snapshotPart": { "index": 0, "total": parts },
    });
    let sent = make_replay_frame(envelope, payload.as_bytes());
    let parsed =
        SessionReplayEnvelopeParser::parse(&sent, "shop").map_err(|refusal| refusal.message)?;
    let frame = parsed.frames.first().ok_or("a frame")?;
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory).map_err(|err| err.to_string())?;
    let rows = Arc::new(MemoryIngestBuffer::new());
    let storage = SessionReplayChunkStorage::new(blob, rows.clone(), false);
    let application = RumApplicationRow {
        id: "shop-id".to_string(),
        updated_at_ms: Some(1),
        view: new_application_view(),
    };
    let policy = policy_of("project", &application);
    let rules = if has_rule {
        compile_scrub_rules(vec![log_scrub_rule(
            "email",
            ScrubPatternType::Email,
            None,
            &[],
        )])
    } else {
        Vec::new()
    };
    let outcome = storage
        .store_frame_scrubbed("project", &policy, "secret", "", &Arc::new(rules), frame)
        .await?;
    let written = rows.rows_for_table("RumSessionChunkV1");
    if let FrameOutcome::Dropped(reason) = outcome {
        assert!(written.is_empty(), "{reason}");
        return Ok(Err(reason));
    }
    let kept = written.first().and_then(|row| row["payload"].as_str());
    Ok(Ok(kept.ok_or("a payload")?.to_string()))
}

/// The value of the field is hidden by the server and its title by the project's rule, and the
/// page is kept whole, however many elements stand around the field.
#[test]
fn a_page_is_masked_however_deep_its_elements_stand() -> TestResult {
    for elements in [1, 60, 61, 62, 63, 100, DEEPEST] {
        for (has_rule, title) in [(false, "ana@example.com"), (true, "[REDACTED]")] {
            let sent = page(elements, "ana@example.com", "4711");
            let kept = block_on_a_server_thread(move || keep(sent, 0, has_rule))??;
            let is_masked = kept.as_ref() == Ok(&page(elements, title, "•••"));
            assert!(is_masked, "{elements} {has_rule} {:?}", kept.err());
        }
    }
    Ok(())
}

/// What cannot be read cannot be masked, by the server or by a project's rules, so nothing of it
/// is kept, and the recording health of the application says why.
#[test]
fn a_piece_that_cannot_be_read_is_not_kept() -> TestResult {
    let page = |elements| page(elements, "ana@example.com", "4711");
    let mut cut = page(2);
    cut.pop();
    for (sent, parts, reason) in [
        (page(DEEPEST + 1), 0, "scrub-incomplete"),
        (cut, 0, "payload-undecodable"),
        (r#"{"type":2}"#.to_string(), 0, "payload-not-an-event-array"),
        (page(2), 2, "snapshot-fragment-unsupported"),
    ] {
        for has_rule in [false, true] {
            let sent = sent.clone();
            let kept = block_on_a_server_thread(move || keep(sent, parts, has_rule))??;
            assert_eq!(kept, Err(reason), "{has_rule}");
        }
    }
    Ok(())
}

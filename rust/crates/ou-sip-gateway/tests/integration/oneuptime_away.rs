//! Calls that come in, are handed on or end while OneUptime does not answer: the gateway asks it
//! again while the caller holds the line, and tells it later of what it missed.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_runtime::testing::port_of_its_own;
use serde_json::json;
use tokio::time::{sleep, Instant};

use crate::common::calls::{
    inbound_config, ring, Caller, People, Voice, ANSWERS, BUSY, ON_CALL_NUMBER, SECRET,
};
use crate::common::{eventually, HttpRecorder, TestResult};
use ou_sip_gateway::inbound::SipInboundServer;
use ou_sip_gateway::verify_gateway_signature;
use ou_sip_gateway::webhook::Patience;

const HANG_UP: &str = r#"[{"action":"hangup"}]"#;
const HOLD_THE_LINE: &str = "en: Please hold the line.";
const NOT_PUT_THROUGH: &str =
    "en: Your call cannot be put through right now. Please try again later.";

/// A patience that runs out within a test.
fn soon() -> Patience {
    Patience {
        asks_for: Duration::from_secs(2),
        pause: Duration::from_millis(100),
        quiet_for: Duration::from_millis(500),
        says_again_after: Duration::from_millis(500),
        reports_every: Duration::from_millis(100),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_holds_the_line_until_oneuptime_is_back_and_the_first_person_s_phone_rings(
) -> TestResult {
    let (people, voice) = (People::on_call().await?, Voice::new("de_DE")?);
    let port = port_of_its_own()?;
    let webhook = format!("http://127.0.0.1:{port}/voice");
    let gateway = SipInboundServer::new(inbound_config(webhook, &people, &voice));
    let (sip_port, _) = gateway.start().await?;

    let (caller, answer) = Caller::call(sip_port, "comes-back@pbx.example").await?;
    assert_eq!(answer.code(), 200);
    assert!(!caller.is_hung_up_on(Duration::from_secs(10)).await?);
    assert!(people.rung.get().is_empty());

    let oneuptime = HttpRecorder::start_on(("127.0.0.1", port)).await?;
    let status_url = format!("{}/dial-status/first", oneuptime.base_url);
    oneuptime.respond_with(move |path, _| match path {
        "/voice" => ring("Willkommen.", "de-DE", ANSWERS, &status_url).to_string(),
        _ => HANG_UP.to_string(),
    });
    assert!(eventually(Duration::from_secs(5), || people.rung.get() == [ANSWERS]).await);
    people.hang_up.notify_one();
    assert!(caller.is_hung_up_on(Duration::from_secs(5)).await?);

    // They were asked to hold the line at once and again, in the language of the gateway's voice.
    let said = voice.said();
    let hold = "de: Bitte bleiben Sie am Apparat.";
    assert_eq!(said.last().map(String::as_str), Some("de: Willkommen."));
    assert!((1..=3).contains(&(said.len() - 1)), "{said:?}");
    assert!(said.iter().rev().skip(1).all(|words| words == hold));
    // One call, asked about once by an OneUptime that answers.
    let asked: Vec<String> = oneuptime.recorded().into_iter().map(|r| r.path).collect();
    assert_eq!(asked, ["/voice", "/dial-status/first"]);
    gateway.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_hears_that_they_cannot_be_put_through_and_oneuptime_hears_of_it_once_it_is_back(
) -> TestResult {
    let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
    let port = port_of_its_own()?;
    let webhook = format!("http://127.0.0.1:{port}/voice");
    let config = inbound_config(webhook, &people, &voice);
    let gateway = Arc::new(SipInboundServer::with_patience(config, soon()));
    let (sip_port, _) = gateway.start().await?;

    let came_in = Utc::now();
    let (caller, _) = Caller::call(sip_port, "stays-away@pbx.example").await?;
    assert!(caller.is_hung_up_on(Duration::from_secs(10)).await?);
    let given_up = Utc::now();
    let said = voice.said();
    assert_eq!(said.last().map(String::as_str), Some(NOT_PUT_THROUGH));
    assert!(said.len() >= 3, "{said:?}");
    assert!(said
        .iter()
        .rev()
        .skip(1)
        .all(|words| words == HOLD_THE_LINE));

    // The call is over, and a gateway that is stopped now still waits to tell of it.
    let finishing = {
        let gateway = Arc::clone(&gateway);
        tokio::spawn(async move { gateway.finish(Duration::from_secs(60)).await })
    };
    sleep(Duration::from_millis(500)).await;
    assert!(!finishing.is_finished());

    // A OneUptime that is only half back is told until it takes it.
    let oneuptime = HttpRecorder::start_on(("127.0.0.1", port)).await?;
    let times = AtomicUsize::new(0);
    oneuptime.answer_with(move |_, _| match times.fetch_add(1, Ordering::SeqCst) {
        0 => (503, "starting".to_string()),
        _ => (200, HANG_UP.to_string()),
    });
    tokio::time::timeout(Duration::from_secs(10), finishing).await??;
    let told = oneuptime.recorded();
    assert_eq!(told.len(), 2, "{told:?}");
    for report in &told {
        assert_eq!(report.path, "/voice");
        assert!(verify_gateway_signature(
            &report.raw_body,
            report.signature.as_deref(),
            Some(SECRET)
        ));
        assert_eq!(report.json["callId"], "stays-away@pbx.example");
        assert_eq!(report.json["from"], "+19998887777");
        assert_eq!(report.json["to"], ON_CALL_NUMBER);
        let missed_at = report.json["missedAt"].as_str().unwrap_or_default();
        // When it came in, not when it was given up.
        let missed_at = DateTime::parse_from_rfc3339(missed_at)?.with_timezone(&Utc);
        assert!(missed_at >= came_in - chrono::Duration::milliseconds(1));
        assert!(missed_at <= given_up - chrono::Duration::seconds(1));
    }
    assert!(people.rung.get().is_empty());
    Ok(())
}

/// Row by row what is no answer: an error, a proxy's page, an answer without an end. A call that
/// is handed on is asked about again just the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_says_nothing_is_asked_for_again_and_the_next_person_s_phone_rings() -> TestResult {
    let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
    let oneuptime = HttpRecorder::start().await?;
    let base = oneuptime.base_url.clone();
    let times = AtomicUsize::new(0);
    oneuptime.answer_with(move |path, _| {
        let time = times.fetch_add(1, Ordering::SeqCst);
        match (path, time) {
            (_, 0) => (500, "Internal Server Error".to_string()),
            (_, 1) => (429, String::new()),
            (_, 2) => (404, "404 page not found".to_string()),
            (_, 3) => (200, "<html>Back in a minute</html>".to_string()),
            (_, 4) => (200, String::new()),
            ("/voice", _) => {
                let status_url = format!("{base}/dial-status/first");
                (
                    200,
                    ring("Welcome.", "en-US", BUSY, &status_url).to_string(),
                )
            }
            (_, 6) => (502, "Bad Gateway".to_string()),
            ("/dial-status/first", _) => {
                let status_url = format!("{base}/dial-status/second");
                (
                    200,
                    ring("Next.", "fr-FR", ANSWERS, &status_url).to_string(),
                )
            }
            _ => (200, HANG_UP.to_string()),
        }
    });
    let config = inbound_config(format!("{}/voice", oneuptime.base_url), &people, &voice);
    let patience = Patience {
        asks_for: Duration::from_secs(20),
        ..soon()
    };
    let gateway = SipInboundServer::with_patience(config, patience);
    let (sip_port, _) = gateway.start().await?;

    let (caller, _) = Caller::call(sip_port, "says-nothing@pbx.example").await?;
    assert!(
        eventually(Duration::from_secs(10), || people.rung.get()
            == [BUSY, ANSWERS])
        .await
    );
    people.hang_up.notify_one();
    assert!(caller.is_hung_up_on(Duration::from_secs(5)).await?);

    let asked: Vec<String> = oneuptime.recorded().into_iter().map(|r| r.path).collect();
    let mut expected = vec!["/voice"; 6];
    expected.extend(["/dial-status/first"; 2]);
    expected.push("/dial-status/second");
    assert_eq!(asked, expected);
    let said = voice.said();
    assert_eq!(said.last().map(String::as_str), Some("fr: Next."));
    assert!(said.iter().any(|words| words == HOLD_THE_LINE), "{said:?}");
    gateway.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refusal_is_not_asked_for_again_and_the_caller_hears_that_they_cannot_be_put_through(
) -> TestResult {
    for (status, words) in [(403, "Forbidden"), (404, "Policy not found"), (301, "")] {
        let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
        let oneuptime = HttpRecorder::start().await?;
        oneuptime.answer_with(move |_, _| (status, words.to_string()));
        let config = inbound_config(format!("{}/voice", oneuptime.base_url), &people, &voice);
        let gateway = SipInboundServer::new(config);
        let (sip_port, _) = gateway.start().await?;

        let (caller, _) = Caller::call(sip_port, "refused@pbx.example").await?;
        assert!(caller.is_hung_up_on(Duration::from_secs(5)).await?);
        assert_eq!(voice.said(), [NOT_PUT_THROUGH], "{status}");
        sleep(Duration::from_millis(300)).await;
        assert_eq!(oneuptime.recorded().len(), 1, "{status}");
        gateway.stop().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_who_gives_up_while_oneuptime_is_away_is_reported() -> TestResult {
    let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
    let port = port_of_its_own()?;
    let webhook = format!("http://127.0.0.1:{port}/voice");
    let patience = Patience {
        asks_for: Duration::from_secs(60),
        ..soon()
    };
    let gateway =
        SipInboundServer::with_patience(inbound_config(webhook, &people, &voice), patience);
    let (sip_port, _) = gateway.start().await?;

    let (caller, _) = Caller::call(sip_port, "gives-up@pbx.example").await?;
    let held = || voice.said().contains(&HOLD_THE_LINE.to_string());
    assert!(eventually(Duration::from_secs(5), held).await);
    caller.hang_up().await?;

    let oneuptime = HttpRecorder::start_on(("127.0.0.1", port)).await?;
    oneuptime.respond_with(|_, _| HANG_UP.to_string());
    let told = oneuptime
        .wait_for("/voice", Duration::from_secs(5))
        .await
        .ok_or("OneUptime was not told of the call")?;
    assert_eq!(told.json["callId"], "gives-up@pbx.example");
    assert!(told.json["missedAt"].is_string(), "{}", told.raw_body);
    assert!(!voice.said().contains(&NOT_PUT_THROUGH.to_string()));
    sleep(Duration::from_millis(300)).await;
    assert_eq!(oneuptime.recorded().len(), 1);
    gateway.stop().await;
    Ok(())
}

/// Whoever has spoken with the person on call does not hold the line for a OneUptime that is
/// away: they are hung up on, and it hears later that the call was answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_of_a_call_is_told_once_oneuptime_is_back() -> TestResult {
    let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
    let oneuptime = HttpRecorder::start().await?;
    let is_away = Arc::new(AtomicBool::new(false));
    let (status_url, away) = (
        format!("{}/dial-status/first", oneuptime.base_url),
        Arc::clone(&is_away),
    );
    oneuptime.answer_with(move |path, _| match (path, away.load(Ordering::SeqCst)) {
        ("/voice", _) => (
            200,
            ring("Hello.", "en-US", ANSWERS, &status_url).to_string(),
        ),
        (_, true) => (503, String::new()),
        _ => (200, HANG_UP.to_string()),
    });
    let config = inbound_config(format!("{}/voice", oneuptime.base_url), &people, &voice);
    let gateway = SipInboundServer::with_patience(config, soon());
    let (sip_port, _) = gateway.start().await?;

    let (caller, _) = Caller::call(sip_port, "was-answered@pbx.example").await?;
    assert!(eventually(Duration::from_secs(5), || people.rung.get() == [ANSWERS]).await);
    is_away.store(true, Ordering::SeqCst);
    people.hang_up.notify_one();
    let hung_up = Instant::now();
    assert!(caller.is_hung_up_on(Duration::from_secs(5)).await?);
    assert!(hung_up.elapsed() < Duration::from_secs(2));
    assert_eq!(voice.said(), ["en: Hello."]);

    is_away.store(false, Ordering::SeqCst);
    let answered = oneuptime.recorded().len();
    assert!(
        eventually(Duration::from_secs(5), || oneuptime.recorded().len()
            > answered)
        .await
    );
    let told = oneuptime.recorded().pop().ok_or("nothing was told")?;
    assert_eq!(told.path, "/dial-status/first");
    assert_eq!(told.json["status"], "completed");
    assert_eq!(told.json["callerHungUp"], json!(false));
    assert_eq!(told.json.get("missedAt"), None);
    assert!(told.json["endedAt"].is_string(), "{}", told.raw_body);
    sleep(Duration::from_millis(500)).await;
    let last = oneuptime.recorded().len();
    sleep(Duration::from_millis(500)).await;
    assert_eq!(oneuptime.recorded().len(), last, "it was told again");
    gateway.stop().await;
    Ok(())
}

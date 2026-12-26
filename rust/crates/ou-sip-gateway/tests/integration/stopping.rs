//! A gateway that is stopped, as in an update: it takes no new call, and lets those in progress
//! come to their end.
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::time::{sleep, timeout};

use crate::common::calls::{
    inbound_config, ring, Caller, People, Voice, ANSWERS, ON_CALL_NUMBER, SECRET,
};
use crate::common::{eventually, post_json, HttpRecorder, Shared, TestError, TestResult};
use ou_sip_gateway::inbound::SipInboundServer;
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::tts::{TtsBackendKind, TtsPreference};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_in_progress_comes_to_its_end_and_no_new_one_is_taken() -> TestResult {
    let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
    let oneuptime = HttpRecorder::start().await?;
    let status_url = format!("{}/dial-status/first", oneuptime.base_url);
    oneuptime.respond_with(move |path, _| match path {
        "/voice" => ring("Hello.", "en-US", ANSWERS, &status_url).to_string(),
        _ => json!([{"action": "hangup"}]).to_string(),
    });
    let config = inbound_config(format!("{}/voice", oneuptime.base_url), &people, &voice);
    let gateway = Arc::new(SipInboundServer::new(config));
    let (sip_port, _) = gateway.start().await?;
    let (caller, _) = Caller::call(sip_port, "in-progress@pbx.example").await?;
    assert!(eventually(Duration::from_secs(5), || people.rung.get() == [ANSWERS]).await);

    let finishing = {
        let gateway = Arc::clone(&gateway);
        tokio::spawn(async move { gateway.finish(Duration::from_secs(60)).await })
    };
    sleep(Duration::from_millis(200)).await;
    let (_, refused) = Caller::call(sip_port, "too-late@pbx.example").await?;
    assert_eq!(refused.code(), 503);
    // The PBX may ask a gateway that is started now at once.
    assert_eq!(refused.header("retry-after"), None);
    assert_eq!(Caller::asks_for_options(sip_port).await?.code(), 503);
    // The INVITE of the call in progress, sent again: no answer, and the call goes on.
    caller.send_invite().await?;
    assert!(caller.hears(Duration::from_millis(500)).await?.is_none());
    assert!(!finishing.is_finished());

    people.hang_up.notify_one();
    assert!(caller.is_hung_up_on(Duration::from_secs(5)).await?);
    timeout(Duration::from_secs(5), finishing).await??;
    let told = oneuptime
        .find("/dial-status/first")
        .ok_or("OneUptime was not told how the call ended")?;
    assert_eq!(told.json["status"], "completed");
    assert_eq!(oneuptime.recorded().len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_caller_who_is_still_there_when_the_time_is_over_is_hung_up_on() -> TestResult {
    let (people, voice) = (People::on_call().await?, Voice::new("en_US")?);
    let oneuptime = HttpRecorder::start().await?;
    let status_url = format!("{}/dial-status/first", oneuptime.base_url);
    oneuptime.respond_with(move |_, _| ring("Hello.", "en-US", ANSWERS, &status_url).to_string());
    let config = inbound_config(format!("{}/voice", oneuptime.base_url), &people, &voice);
    let gateway = SipInboundServer::new(config);
    let (sip_port, _) = gateway.start().await?;
    let (caller, _) = Caller::call(sip_port, "talks-on@pbx.example").await?;
    assert!(eventually(Duration::from_secs(5), || people.rung.get() == [ANSWERS]).await);

    timeout(
        Duration::from_secs(5),
        gateway.finish(Duration::from_millis(500)),
    )
    .await?;
    assert!(caller.is_hung_up_on(Duration::from_secs(1)).await?);
    Ok(())
}

/// A page that is being read out to a person is read to its end; one that comes now is refused,
/// so that OneUptime sends it another way or again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_the_gateway_placed_comes_to_its_end_and_no_new_one_is_placed() -> TestResult {
    let people = People::on_call().await?;
    let oneuptime = HttpRecorder::start().await?;
    let (gateway, url) = gateway_for_pages().await?;
    let page = |id: &str| page(id, &oneuptime, &people);
    let (status, answer) = post_json(&url, &page("page-1"), Some(SECRET)).await?;
    assert_eq!(status, 202, "{answer}");
    assert!(eventually(Duration::from_secs(5), || people.rung.get() == [ANSWERS]).await);

    let finishing = {
        let gateway = Arc::clone(&gateway);
        tokio::spawn(async move { gateway.finish(Duration::from_secs(60)).await })
    };
    sleep(Duration::from_millis(200)).await;
    let (status, answer) = post_json(&url, &page("page-2"), Some(SECRET)).await?;
    assert_eq!(status, 503, "{answer}");
    assert_eq!(answer["ok"], false);
    assert!(!finishing.is_finished());
    assert!(oneuptime.find("/status/page-1").is_none());

    timeout(Duration::from_secs(20), finishing).await??;
    let told = oneuptime
        .find("/status/page-1")
        .ok_or("OneUptime was not told how the page went")?;
    assert_eq!(told.json["status"], "answered", "{}", told.raw_body);
    assert_eq!(people.rung.get(), [ANSWERS]);
    assert!(oneuptime.find("/status/page-2").is_none());
    Ok(())
}

/// The person acknowledged, and OneUptime does not take it at first: they would be called again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_that_was_pressed_is_reported_before_the_gateway_stops() -> TestResult {
    let people = People::on_call().await?;
    let oneuptime = HttpRecorder::start().await?;
    oneuptime.answer_with(|_, _| (503, "{}".to_string()));
    let (gateway, url) = gateway_for_pages().await?;
    let page = page("page-1", &oneuptime, &people);
    let (status, answer) = post_json(&url, &page, Some(SECRET)).await?;
    assert_eq!(status, 202, "{answer}");
    assert!(eventually(Duration::from_secs(5), || people.rung.get() == [ANSWERS]).await);
    people.press.notify_one();
    let pressed = oneuptime.wait_for("/pressed-1", Duration::from_secs(5));
    assert!(pressed.await.is_some());

    let finishing = {
        let gateway = Arc::clone(&gateway);
        tokio::spawn(async move { gateway.finish(Duration::from_secs(60)).await })
    };
    sleep(Duration::from_millis(500)).await;
    assert!(!finishing.is_finished());
    let taken = Shared::new(Vec::new());
    let takes = Arc::clone(&taken);
    oneuptime.answer_with(move |path, _| {
        takes.update(|taken| taken.push(path.to_string()));
        (200, "{}".to_string())
    });
    timeout(Duration::from_secs(20), finishing).await??;
    let mut taken = taken.get();
    taken.sort();
    assert_eq!(taken, ["/pressed-1", "/status/page-1"]);
    Ok(())
}

/// A gateway that places calls, and where it is asked to.
async fn gateway_for_pages() -> Result<(Arc<SipVoiceGatewayServer>, String), TestError> {
    let gateway = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: Some(SECRET.to_string()),
        tts_engine: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..GatewayServerConfig::default()
    });
    let port = gateway.start().await?;
    Ok((Arc::new(gateway), format!("http://127.0.0.1:{port}/call")))
}

/// The page `id` to the person who picks up.
fn page(id: &str, oneuptime: &HttpRecorder, people: &People) -> Value {
    let oneuptime = &oneuptime.base_url;
    json!({
        "callId": id,
        "to": ANSWERS,
        "from": ON_CALL_NUMBER,
        "message": "The checkout is down.",
        "repeatCount": 1,
        "dtmfTimeoutMs": 1500,
        "actions": {"1": format!("{oneuptime}/pressed-1")},
        "statusCallbackUrl": format!("{oneuptime}/status/{id}"),
        "sip": {"pbxHost": "127.0.0.1", "pbxPort": people.port, "transport": "udp"},
    })
}

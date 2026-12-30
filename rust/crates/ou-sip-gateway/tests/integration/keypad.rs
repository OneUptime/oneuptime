//! What a page's call says to each key, and what OneUptime is told of the keys. A stand-in for
//! OneUptime answers them as the server does.
use std::time::Duration;

use serde_json::{json, Value};

use super::speech::Engines;
use crate::common::calls::SECRET;
use crate::common::telephone_system::{Phone, TelephoneSystem, Way};
use crate::common::{eventually, post_json, HttpRecorder, TestError, TestResult};
use ou_sip_gateway::server::SipVoiceGatewayServer;
use ou_sip_gateway::sign_gateway_body;

const PAGE: &str = "Checkout is down. Press 1 to acknowledge.";
const NO_KEY: &str = "You did not press a key.";
const NOTHING: &str = "That key does nothing. Press 1 to acknowledge.";
const DONE: &str = "You have acknowledged it.";

/// Somebody who is paged by a call, and OneUptime, which paged them.
struct Paged {
    system: TelephoneSystem,
    engines: Engines,
    oneuptime: HttpRecorder,
    gateway: SipVoiceGatewayServer,
}

impl Paged {
    /// The phone is picked up. 1 acknowledges the page, and any other key does nothing.
    async fn by(call: impl Fn(&str) -> Value) -> Result<Self, TestError> {
        let system = TelephoneSystem::over_udp(Phone::PicksUp).await?;
        let engines = Engines::with_voices(&["en_US", "de_DE"])?;
        let oneuptime = HttpRecorder::start().await?;
        let base = oneuptime.base_url.clone();
        let again = keypad(&format!("{base}/again"), 1, 20_000);
        oneuptime.respond_with(move |_, told| {
            let answer = if told["digit"] == "1" {
                json!({ "say": DONE })
            } else {
                json!({ "say": NOTHING, "language": "en", "keypad": again })
            };
            answer.to_string()
        });
        let (gateway, url) = engines.gateway(&system, Some(SECRET)).await?;
        let mut call = call(&base);
        call["callId"] = json!("call-1");
        call["to"] = json!("+14155550100");
        call["statusCallbackUrl"] = json!(format!("{base}/status"));
        let (status, _) = post_json(&format!("{url}/call"), &call, Some(SECRET)).await?;
        assert_eq!(status, 202);
        Ok(Self {
            system,
            engines,
            oneuptime,
            gateway,
        })
    }

    /// The person presses `key`, once the call says something.
    async fn press(&self, key: &str) -> TestResult {
        let phone = self.system.telephone();
        assert!(eventually(Duration::from_secs(5), || phone.has_heard_something()).await);
        phone
            .presses(key, &self.system.gateway_hears_at(None)?)
            .await
    }

    /// The keys that OneUptime is told of by then, with the path each is brought to.
    async fn keys(&self, times: usize) -> Result<Vec<(String, Value)>, TestError> {
        let told = || {
            let told = self.oneuptime.recorded().into_iter();
            told.filter(|told| told.path != "/status")
                .collect::<Vec<_>>()
        };
        assert!(eventually(Duration::from_secs(5), || told().len() >= times).await);
        for key in told() {
            assert_eq!(key.json["callId"], "call-1");
            let signature = sign_gateway_body(&key.raw_body, SECRET);
            assert_eq!(key.signature.as_deref(), Some(signature.as_str()));
        }
        let keys = told().into_iter();
        Ok(keys
            .map(|key| (key.path, key.json["digit"].clone()))
            .collect())
    }

    /// What OneUptime is told once the call is over: the last key, and whether the call said
    /// what came of it. And what the call said.
    async fn end(self) -> Result<(Value, Value, Vec<String>), TestError> {
        let told = self.oneuptime.wait_for("/status", Duration::from_secs(10));
        let told = told.await.ok_or("OneUptime was not told of the end")?.json;
        assert_eq!(told["status"], "answered", "{told}");
        self.gateway.stop().await;
        let said = self.engines.said();
        Ok((
            told["dtmfDigit"].clone(),
            told["keyIsAnswered"].clone(),
            said,
        ))
    }
}

/// The keys go to `url`.
fn keypad(url: &str, times: u32, wait_ms: u32) -> Value {
    json!({ "url": url, "times": times, "waitMs": wait_ms, "noKey": NO_KEY })
}

fn page(base: &str) -> Value {
    json!({ "message": PAGE, "language": "en", "keypad": keypad(&format!("{base}/keys"), 2, 20_000) })
}

fn in_english(said: &[&str]) -> Vec<String> {
    let by_piper = said
        .iter()
        .map(|text| format!("piper en_US-test.onnx: {text}"));
    by_piper.collect()
}

/// A key that does nothing is said to do nothing, and the call asks again. Then it says what
/// came of the key that counts, and hangs up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_says_what_came_of_each_key() -> TestResult {
    let paged = Paged::by(page).await?;
    // The telephone system tells of one press twice.
    paged.press("7").await?;
    paged.press("7").await?;
    assert_eq!(paged.keys(1).await?, [("/keys".to_string(), json!("7"))]);
    paged.press("1").await?;
    let brought = paged.keys(2).await?;
    assert_eq!(brought[1..], [("/again".to_string(), json!("1"))]);

    paged.system.hears(1, "BYE").await?;
    let (key, is_answered, said) = paged.end().await?;
    assert_eq!((key, is_answered), (json!("1"), json!(true)));
    assert_eq!(said, in_english(&[PAGE, NOTHING, DONE]));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_says_all_of_it_twice_while_nobody_presses_a_key() -> TestResult {
    let page =
        |base: &str| json!({ "message": PAGE, "keypad": keypad(&format!("{base}/keys"), 2, 50) });
    let paged = Paged::by(page).await?;
    paged.system.hears(1, "BYE").await?;
    // Each of its texts is five packets long.
    assert_eq!(paged.system.telephone().packets(), 15);
    assert!(paged.keys(0).await?.is_empty());
    let (key, is_answered, said) = paged.end().await?;
    assert_eq!((key, is_answered), (Value::Null, Value::Null));
    assert_eq!(said, in_english(&[PAGE, NO_KEY]));
    Ok(())
}

/// Whoever presses a key and hangs up at once has answered the page.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_counts_also_when_its_person_hangs_up_at_once() -> TestResult {
    let paged = Paged::by(page).await?;
    paged.press("1").await?;
    assert!(paged.system.hang_up().await);
    let (key, is_answered, _) = paged.end().await?;
    assert_eq!((key, is_answered), (json!("1"), json!(true)));
    Ok(())
}

/// The sound and the end of a call come different ways: a key that was on its way when the call
/// ended counts as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_that_comes_in_after_the_end_of_its_call_counts() -> TestResult {
    let paged = Paged::by(page).await?;
    let phone = paged.system.telephone();
    assert!(eventually(Duration::from_secs(5), || phone.has_heard_something()).await);
    assert!(paged.system.hang_up().await);
    paged.press("1").await?;
    assert_eq!(paged.keys(1).await?, [("/keys".to_string(), json!("1"))]);
    let (key, is_answered, _) = paged.end().await?;
    assert_eq!((key, is_answered), (json!("1"), json!(true)));
    Ok(())
}

/// The call says so in its own language, and its status tells of the key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_that_oneuptime_does_not_answer_is_told_with_the_end_of_the_call() -> TestResult {
    let page = |base: &str| {
        let address = base.replace("http:", "https:");
        let keys = keypad(&format!("{address}/keys"), 2, 20_000);
        json!({ "message": "Der Checkout ist ausgefallen.", "language": "de", "keypad": keys })
    };
    let paged = Paged::by(page).await?;
    paged.press("1").await?;
    let (key, is_answered, said) = paged.end().await?;
    assert_eq!((key, is_answered), (json!("1"), Value::Null));
    assert_eq!(said, [
        "piper de_DE-test.onnx: Der Checkout ist ausgefallen.",
        "piper de_DE-test.onnx: Es ist noch nicht bekannt, ob Ihre Eingabe angekommen ist. Bitte sehen Sie im Dashboard nach. Auf Wiederhören.",
    ]);
    Ok(())
}

/// The gateway has no voice for Japanese, and the answers to the keys are in English too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_that_is_said_in_english_is_answered_in_english() -> TestResult {
    let page = |base: &str| {
        json!({
            "message": "チェックアウトが停止しています。", "language": "ja",
            "keypad": keypad(&format!("{base}/keys"), 2, 20_000),
            "english": page(&format!("{base}/english")),
        })
    };
    let paged = Paged::by(page).await?;
    paged.press("1").await?;
    let brought = paged.keys(1).await?;
    assert_eq!(brought, [("/english/keys".to_string(), json!("1"))]);
    let (_, _, said) = paged.end().await?;
    assert_eq!(said, in_english(&[PAGE, DONE]));
    Ok(())
}

/// An older OneUptime names no address for a key: the first one ends the call, whose status tells
/// of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_ends_the_call_of_an_older_oneuptime() -> TestResult {
    let paged = Paged::by(|_| json!({ "message": PAGE, "language": "en" })).await?;
    paged.press("7").await?;
    assert_eq!(paged.system.seen(Way::ToGateway, "BYE").len(), 0);
    paged.system.hears(1, "BYE").await?;
    assert!(paged.keys(0).await?.is_empty());
    let (key, is_answered, said) = paged.end().await?;
    assert_eq!((key, is_answered), (json!("7"), Value::Null));
    assert_eq!(said, in_english(&[PAGE]));
    Ok(())
}

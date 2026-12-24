//! By which voice Twilio reads a page out (#17546): the one of the account that calls, from the
//! page to what Twilio is asked for.

use chrono::Utc;
use ou_domain_incidents::call_keypad::{read_keypad_token, KEYPAD_TOKEN_PARAM};
use ou_notifications::saved_telephony::save_server_telephony;
use serde_json::{json, Map, Value};
use url::Url;

use crate::blocked_project_pages_pg::{written, TestResult};
use crate::page_keys_pg::{World, SIGNING_KEY};

const OF_THE_SERVER: &str = "Polly.Joanna-Neural";
const OF_THE_PROJECT: &str = "Polly.Matthew-Neural";
const OF_THE_ACCOUNT: &str = "Polly.Amy-Neural";

/// The voice that reads a page out, and the one that says what a pressed key did. None is the
/// account's own.
fn voices(call: &Value) -> TestResult<[Option<String>; 2]> {
    let script = call["Twiml"].as_str().ok_or("Twilio is told nothing")?;
    let within = |name: &str| {
        let (_, rest) = script.split_once(&format!(r#"{name}=""#))?;
        let (value, _) = rest.split_once('"')?;
        Some(value.replace("&amp;", "&"))
    };
    let keys_go_to = Url::parse(&within("action").ok_or("nobody takes the keys")?)?;
    let page = keys_go_to.path().rsplit('/').next().unwrap_or_default();
    let token = keys_go_to
        .query_pairs()
        .find_map(|(name, value)| (name == KEYPAD_TOKEN_PARAM).then_some(value))
        .ok_or("the keys are not vouched for")?;
    let claims: Map<String, Value> = ou_crypto::verify_hs256_jwt(&token, SIGNING_KEY)?;
    let keypad = read_keypad_token(&claims, page, None, None, Utc::now())
        .map_err(|refusal| format!("{refusal:?}"))?;
    let answers = keypad.voice.map(|voice| voice.value.to_owned());
    Ok([within("voice"), answers])
}

#[tokio::test]
async fn a_page_is_read_out_by_the_voice_of_the_account_that_calls() -> TestResult {
    let world = ou_testkit::or_skip!(World::paging_by(&["UserCall"]).await?);
    sqlx::query(r#"UPDATE "Project" SET "callVoice" = $1"#)
        .bind(OF_THE_PROJECT)
        .execute(&world.pool)
        .await?;
    // `own` is the voice of the project's own account, where it has one.
    for (name, own, may_choose, expected) in [
        (
            "its own account has a voice",
            Some(Some(OF_THE_ACCOUNT)),
            true,
            Some(OF_THE_ACCOUNT),
        ),
        ("its own account has none", Some(None), true, None),
        ("it may choose one", None, true, Some(OF_THE_PROJECT)),
        ("it may not choose one", None, false, Some(OF_THE_SERVER)),
    ] {
        let settings = json!({
            "twilioAccountSID": "AC1", "twilioAuthToken": "token-1",
            "twilioPrimaryPhoneNumber": "+15550001111",
            "twilioCallVoice": OF_THE_SERVER, "letProjectsChooseCallVoice": may_choose,
        });
        save_server_telephony(&world.pool, &settings).await?;
        sqlx::query(r#"DELETE FROM "ProjectCallSMSConfig""#)
            .execute(&world.pool)
            .await?;
        if let Some(voice) = own {
            let account = json!({
                "projectId": world.project, "name": "Twilio", "slug": "twilio",
                "providerType": "Twilio", "usedFor": "Calls and SMS",
                "isProjectDefaultForCalls": true,
                "twilioAccountSID": "AC2", "twilioAuthToken": "token-2",
                "twilioPrimaryPhoneNumber": "+15550002222", "twilioCallVoice": voice,
            });
            written(&world.pool, "ProjectCallSMSConfig", account).await?;
        }
        let (_, call) = world.page(name).await?;
        let heard = voices(&call)?;
        let expected = expected.map(str::to_owned);
        assert_eq!(heard, [expected.clone(), expected], "{name}: {call}");
    }
    Ok(())
}

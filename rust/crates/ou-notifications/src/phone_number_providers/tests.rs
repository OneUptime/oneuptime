//! What the providers are asked, and what is made of their answers.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::Router;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::*;

type TestResult = Result<(), Box<dyn Error>>;

const VOICE: &str = "https://oneuptime.example/notification/incoming-call/voice";
const ENDED: &str = "https://oneuptime.example/notification/incoming-call/ended";

fn webhooks() -> CallWebhooks {
    CallWebhooks {
        voice: VOICE.to_owned(),
        ended: ENDED.to_owned(),
    }
}

/// One request a [`FakeApi`] was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asked {
    /// Its method and its path, query included.
    pub(crate) request: String,
    pub(crate) authorization: String,
    pub(crate) body: String,
}

/// A provider on `127.0.0.1` that gives its answers in turn, and its last one again after that.
pub(crate) struct FakeApi {
    pub(crate) base_url: String,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl FakeApi {
    pub(crate) async fn answering(answers: Vec<(u16, Value)>) -> Result<Self, std::io::Error> {
        let asked: Arc<Mutex<Vec<Asked>>> = Arc::default();
        let kept = Arc::clone(&asked);
        let app = Router::new().fallback(move |request: Request| {
            let kept = Arc::clone(&kept);
            let answers = answers.clone();
            async move {
                let (parts, body) = request.into_parts();
                let body = to_bytes(body, usize::MAX).await.unwrap_or_default();
                let mut kept = kept.lock();
                let (status, answer) = answers
                    .get(kept.len())
                    .or(answers.last())
                    .cloned()
                    .unwrap_or((200, Value::Null));
                kept.push(Asked {
                    request: format!("{} {}", parts.method, parts.uri),
                    authorization: parts
                        .headers
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                    body: String::from_utf8_lossy(&body).into_owned(),
                });
                let status = StatusCode::from_u16(status).unwrap_or_default();
                (status, answer.to_string())
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { base_url, asked })
    }

    /// Everything it was asked, in order.
    pub(crate) fn asked(&self) -> Vec<Asked> {
        self.asked.lock().clone()
    }

    pub(crate) fn requests(&self) -> Vec<String> {
        self.asked()
            .into_iter()
            .map(|asked| asked.request)
            .collect()
    }
}

/// A configuration of `provider_type` with these settings and secrets.
fn account(provider_type: &str, settings: &Value, secrets: &Value) -> NumberAccount {
    NumberAccount {
        record: ProjectCallSmsConfigRecord {
            provider_type: Some(provider_type.to_owned()),
            provider_config: Some(settings.clone()),
            provider_secrets: Some(secrets.to_string()),
            ..ProjectCallSmsConfigRecord::default()
        },
    }
}

fn telnyx_account() -> NumberAccount {
    account(
        "Telnyx",
        &json!({ "fromNumber": "+14155550100", "texmlApplicationId": "app/1", "connectionId": "conn-1" }),
        &json!({ "apiKey": "KEY0123456789" }),
    )
}

fn vonage_account() -> NumberAccount {
    account(
        "Vonage",
        &json!({ "apiKey": "abcd1234", "fromNumber": "14155550100", "applicationId": "vonage-app" }),
        &json!({ "apiSecret": "vonage-secret", "privateKey": "-----BEGIN PRIVATE KEY-----" }),
    )
}

fn plivo_account(app_id: Option<&str>) -> NumberAccount {
    account(
        "Plivo",
        &json!({ "authId": "MAUSER", "fromNumber": "+14155550100", "appId": app_id }),
        &json!({ "authToken": "plivo-token" }),
    )
}

/// The provider of `account` at `base_url`, that asks again without the wait a real one is given.
fn provider(
    account: &NumberAccount,
    base_url: Option<&str>,
) -> Result<NumberProvider, Box<dyn Error>> {
    let mut provider = NumberProvider::of(account, base_url)
        .map_err(|error| format!("{error:?}"))?
        .ok_or("the account takes no calls")?;
    let api = match &mut provider.0 {
        Kind::Telnyx(telnyx) => &mut telnyx.api,
        Kind::Vonage(vonage) => &mut vonage.api,
        Kind::Plivo(plivo) => &mut plivo.api,
        Kind::Twilio(_) | Kind::Sip(_) => return Ok(provider),
    };
    api.first_wait = Duration::from_millis(1);
    Ok(provider)
}

fn refusal<T>(answer: Result<T, PhoneNumberError>) -> String {
    match answer {
        Ok(_) => "nothing was refused".to_owned(),
        Err(PhoneNumberError::Refused(sentence)) => sentence,
        Err(PhoneNumberError::Unexplained(error)) => format!("unexplained: {error}"),
    }
}

const fn search_of<'a>(
    area_code: Option<&'a str>,
    contains: Option<&'a str>,
) -> AvailableNumberSearch<'a> {
    AvailableNumberSearch {
        country_code: "US",
        area_code,
        contains,
        limit: 10,
    }
}

fn number(sid: &str, phone_number: &str) -> PurchasedPhoneNumber {
    PurchasedPhoneNumber {
        sid: sid.to_owned(),
        phone_number: phone_number.to_owned(),
    }
}

#[test]
fn a_provider_is_made_of_its_own_configuration_or_refused() {
    let refused = |account: &NumberAccount| refusal(NumberProvider::of(account, None));
    let cases = [
        (
            account("Telnyx", &json!({}), &json!({})),
            "Telnyx: API Key is required.",
        ),
        (
            account("Telnyx", &json!({}), &json!({ "apiKey": "KEY" })),
            "Telnyx: From Phone Number is required for voice calls.",
        ),
        (
            account(
                "Telnyx",
                &json!({ "fromNumber": "+1" }),
                &json!({ "apiKey": "KEY" }),
            ),
            "Telnyx: TeXML Application ID (or Connection ID) is required for voice calls.",
        ),
        (
            account("Vonage", &json!({ "applicationId": "app" }), &json!({})),
            "Vonage: Application ID and Private Key are required for voice calls.",
        ),
        (
            account(
                "Vonage",
                &json!({ "applicationId": "app" }),
                &json!({ "privateKey": "key" }),
            ),
            "Vonage: From Phone Number is required for voice calls.",
        ),
        (
            account(
                "Vonage",
                &json!({ "applicationId": "app", "fromNumber": "1", "apiKey": "key" }),
                &json!({ "privateKey": "key" }),
            ),
            "Vonage: API Key and API Secret are required for phone number management.",
        ),
        (
            account("Plivo", &json!({}), &json!({})),
            "Plivo: Auth ID is required.",
        ),
        (
            account("Plivo", &json!({ "authId": "MA" }), &json!({})),
            "Plivo: Auth Token is required.",
        ),
        (
            account(
                "Plivo",
                &json!({ "authId": "MA" }),
                &json!({ "authToken": "token" }),
            ),
            "Plivo: From Phone Number is required for voice calls.",
        ),
        (
            account("SipVoiceGateway", &json!({}), &json!({})),
            "SIP Voice Gateway: Gateway URL is required.",
        ),
        (
            account(
                "SipVoiceGateway",
                &json!({ "gatewayUrl": "sip:gateway" }),
                &json!({}),
            ),
            "SIP Voice Gateway: Gateway URL must be a valid http:// or https:// URL.",
        ),
        (
            account(
                "SipVoiceGateway",
                &json!({ "gatewayUrl": "http://gateway:3500", "sipPbxPort": 70000 }),
                &json!({}),
            ),
            "SIP Voice Gateway: SIP PBX Port must be an integer between 1 and 65535.",
        ),
        (
            account("Sinch", &json!({}), &json!({})),
            "Incoming call provider \"Sinch\" is not registered.",
        ),
    ];
    for (account, sentence) in cases {
        assert_eq!(refused(&account), sentence);
    }

    let mut twilio = account("Twilio", &json!({}), &json!({}));
    let mut lacking = vec![refused(&twilio)];
    twilio.record.twilio_account_sid = Some("AC1".to_owned());
    lacking.push(refused(&twilio));
    twilio.record.twilio_primary_phone_number = Some("+14155550100".to_owned());
    lacking.push(refused(&twilio));
    assert_eq!(
        lacking,
        [
            "Project Call and SMS Config twilio account SID is not set",
            "Project Call and SMS Config twilio phone number is not set",
            "Project Call and SMS Config twilio auth token is not set",
        ]
    );
    // A configuration that names no provider, or one that is none, is a Twilio one.
    for provider_type in [None, Some("Carrier pigeon")] {
        twilio.record.provider_type = provider_type.map(str::to_owned);
        assert_eq!(refused(&twilio), lacking[2]);
    }
}

/// The Dashboard's form saves the key of a Vonage application under a name of its own.
#[test]
fn a_vonage_key_is_found_under_the_name_the_dashboard_saves_it_as() {
    for name in ["privateKey", "privateKeyPem"] {
        let mut account = vonage_account();
        let secrets = json!({ "apiSecret": "vonage-secret", name: "-----BEGIN PRIVATE KEY-----" });
        account.record.provider_secrets = Some(secrets.to_string());
        let provider = NumberProvider::of(&account, None);
        assert!(
            matches!(provider, Ok(Some(NumberProvider(Kind::Vonage(_))))),
            "{name}"
        );
    }
}

#[test]
fn an_account_that_takes_no_calls_has_no_numbers() {
    for provider_type in ["AmazonSns", "SMPP", "SNPP"] {
        let account = account(provider_type, &json!({}), &json!({}));
        assert!(matches!(NumberProvider::of(&account, None), Ok(None)));
    }
    // Whatever its provider, and whatever it lacks.
    for provider_type in ["Twilio", "Telnyx", "SipVoiceGateway"] {
        let mut account = account(provider_type, &json!({}), &json!({}));
        account.record.used_for = Some("SMS only".to_owned());
        assert!(matches!(NumberProvider::of(&account, None), Ok(None)));
    }
}

#[tokio::test]
async fn telnyx_numbers_are_found_and_listed() -> TestResult {
    let api = FakeApi::answering(vec![
        (
            200,
            json!({ "data": [
                {
                    "phone_number": "+14155550123",
                    "region_information": [
                        { "region_type": "country_code", "region_name": "US" },
                        { "region_type": "state", "region_name": "CA" },
                    ],
                },
                { "phone_number": "+14155550124" },
            ] }),
        ),
        (
            200,
            json!({ "data": [
                { "id": "id-1", "phone_number": "+14155550123", "connection_name": "Calls" },
                { "id": "id-2", "phone_number": "+14155550124", "connection_name": "" },
            ] }),
        ),
    ])
    .await?;
    let telnyx = provider(&telnyx_account(), Some(&api.base_url))?;

    let found = telnyx.search(&search_of(Some("415"), Some("55#"))).await;
    let found_number = |phone_number: &str, region: Option<&str>| AvailablePhoneNumber {
        phone_number: phone_number.to_owned(),
        friendly_name: phone_number.to_owned(),
        iso_country: "US".to_owned(),
        locality: None,
        region: region.map(str::to_owned),
    };
    assert_eq!(
        found,
        Ok(vec![
            found_number("+14155550123", Some("CA")),
            found_number("+14155550124", None),
        ])
    );
    let owned_number = |sid: &str, phone_number: &str, name: &str| OwnedPhoneNumber {
        sid: sid.to_owned(),
        phone_number: phone_number.to_owned(),
        friendly_name: name.to_owned(),
        voice_url: None,
    };
    assert_eq!(
        telnyx.owned().await,
        Ok(vec![
            owned_number("id-1", "+14155550123", "+14155550123 (Calls)"),
            owned_number("id-2", "+14155550124", "+14155550124"),
        ])
    );
    let asked = api.asked();
    assert_eq!(asked[0].request, "GET /v2/available_phone_numbers?filter[country_code]=US&filter[features][]=voice&filter[limit]=10&filter[national_destination_code]=415&filter[phone_number][contains]=55%23");
    assert_eq!(asked[1].request, "GET /v2/phone_numbers?page[size]=100");
    assert!(asked
        .iter()
        .all(|asked| asked.authorization == "Bearer KEY0123456789"));
    Ok(())
}

#[tokio::test]
async fn telnyx_numbers_are_bought_assigned_and_released() -> TestResult {
    let api = FakeApi::answering(vec![
        (
            200,
            json!({ "data": { "id": "order-1", "phone_numbers": [{ "id": "id-1" }] } }),
        ),
        (200, json!({})),
        (200, json!({})),
        (200, json!({})),
        (200, json!({ "data": { "phone_number": "+14155550124" } })),
        (204, Value::Null),
    ])
    .await?;
    let telnyx = provider(&telnyx_account(), Some(&api.base_url))?;

    assert_eq!(
        telnyx.purchase("+14155550123", &webhooks()).await,
        Ok(number("id-1", "+14155550123"))
    );
    assert_eq!(
        telnyx.assign("id/2", &webhooks()).await,
        Ok(number("id/2", "+14155550124"))
    );
    assert_eq!(telnyx.release("id-1").await, Ok(()));

    let asked = api.asked();
    let requests: Vec<&str> = asked.iter().map(|asked| asked.request.as_str()).collect();
    assert_eq!(
        requests,
        [
            "POST /v2/number_orders",
            "PUT /v2/texml_applications/app%2F1",
            "PUT /v2/phone_numbers/id%2F2",
            "PUT /v2/texml_applications/app%2F1",
            "GET /v2/phone_numbers/id%2F2",
            "DELETE /v2/phone_numbers/id-1",
        ]
    );
    let sent: Vec<Value> = asked[..3]
        .iter()
        .map(|asked| serde_json::from_str(&asked.body))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        sent,
        [
            json!({
                "phone_numbers": [{ "phone_number": "+14155550123" }],
                "connection_id": "app/1",
            }),
            json!({
                "voice_url": VOICE,
                "voice_method": "POST",
                "status_callback": ENDED,
                "status_callback_method": "POST",
            }),
            json!({ "connection_id": "app/1" }),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn vonage_numbers_are_found_and_listed() -> TestResult {
    let api = FakeApi::answering(vec![
        (
            200,
            json!({ "count": 2, "numbers": [
                { "country": "US", "msisdn": "14155550123" },
                { "msisdn": "14155550124" },
            ] }),
        ),
        (200, json!({})),
        (
            200,
            json!({ "numbers": [
                { "country": "GB", "msisdn": "442079460018", "voiceCallbackValue": "vonage-app" },
                { "msisdn": "14155550124" },
            ] }),
        ),
    ])
    .await?;
    let vonage = provider(&vonage_account(), Some(&api.base_url))?;

    let found = vonage.search(&search_of(Some("415"), None)).await;
    let found: Vec<(String, String)> = found
        .map_err(|error| format!("{error:?}"))?
        .into_iter()
        .map(|number| (number.phone_number, number.iso_country))
        .collect();
    assert_eq!(
        found,
        [
            ("+14155550123".to_owned(), "US".to_owned()),
            ("+14155550124".to_owned(), "US".to_owned()),
        ]
    );
    // None is found, which is no error.
    assert_eq!(
        vonage.search(&search_of(None, Some("99"))).await,
        Ok(Vec::new())
    );
    assert_eq!(
        vonage.owned().await,
        Ok(vec![
            OwnedPhoneNumber {
                sid: "GB:442079460018".to_owned(),
                phone_number: "+442079460018".to_owned(),
                friendly_name: "+442079460018".to_owned(),
                voice_url: Some("vonage-app".to_owned()),
            },
            OwnedPhoneNumber {
                sid: "US:14155550124".to_owned(),
                phone_number: "+14155550124".to_owned(),
                friendly_name: "+14155550124".to_owned(),
                voice_url: None,
            },
        ])
    );
    let asked = api.asked();
    assert_eq!(
        api.requests(),
        [
            "GET /number/search?country=US&features=VOICE&size=10&pattern=415&search_pattern=0",
            "GET /number/search?country=US&features=VOICE&size=10&pattern=99&search_pattern=1",
            "GET /account/numbers?size=100",
        ]
    );
    // The API key and its secret, as HTTP Basic credentials.
    assert_eq!(
        asked[0].authorization,
        "Basic YWJjZDEyMzQ6dm9uYWdlLXNlY3JldA=="
    );
    Ok(())
}

#[tokio::test]
async fn vonage_numbers_are_bought_assigned_and_released() -> TestResult {
    let api = FakeApi::answering(vec![(200, json!({ "error-code": "200" }))]).await?;
    let vonage = provider(&vonage_account(), Some(&api.base_url))?;

    assert_eq!(
        vonage.purchase("+14155550123", &webhooks()).await,
        Ok(number("US:14155550123", "+14155550123"))
    );
    assert_eq!(
        vonage.assign("GB:442079460018", &webhooks()).await,
        Ok(number("GB:442079460018", "+442079460018"))
    );
    assert_eq!(vonage.release("GB:442079460018").await, Ok(()));
    let sent: Vec<(String, String)> = api
        .asked()
        .into_iter()
        .map(|asked| (asked.request, asked.body))
        .collect();
    let update = |country: &str, digits: &str| {
        (
            "POST /number/update".to_owned(),
            format!("country={country}&msisdn={digits}&voiceCallbackType=app&voiceCallbackValue=vonage-app&voiceStatusCallback=https%3A%2F%2Foneuptime.example%2Fnotification%2Fincoming-call%2Fended"),
        )
    };
    assert_eq!(
        sent,
        [
            (
                "POST /number/buy".to_owned(),
                "country=US&msisdn=14155550123".to_owned()
            ),
            update("US", "14155550123"),
            update("GB", "442079460018"),
            (
                "POST /number/cancel".to_owned(),
                "country=GB&msisdn=442079460018".to_owned()
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn plivo_numbers_are_found_listed_bought_assigned_and_released() -> TestResult {
    let api = FakeApi::answering(vec![
        (
            200,
            json!({ "objects": [
                { "number": "14155550123", "city": "San Francisco", "region": "California" },
            ] }),
        ),
        (
            200,
            json!({ "objects": [
                { "number": "14155550123", "alias": "Support" },
                { "number": 14155550124_u64 },
            ] }),
        ),
        (200, json!({})),
    ])
    .await?;
    let plivo = provider(&plivo_account(Some("app-1")), Some(&api.base_url))?;

    assert_eq!(
        plivo.search(&search_of(None, Some("555"))).await,
        Ok(vec![AvailablePhoneNumber {
            phone_number: "+14155550123".to_owned(),
            friendly_name: "+14155550123".to_owned(),
            iso_country: "US".to_owned(),
            locality: Some("San Francisco".to_owned()),
            region: Some("California".to_owned()),
        }])
    );
    let owned_number = |digits: &str, name: &str| OwnedPhoneNumber {
        sid: digits.to_owned(),
        phone_number: format!("+{digits}"),
        friendly_name: name.to_owned(),
        voice_url: None,
    };
    assert_eq!(
        plivo.owned().await,
        Ok(vec![
            owned_number("14155550123", "+14155550123 (Support)"),
            owned_number("14155550124", "+14155550124"),
        ])
    );
    assert_eq!(
        plivo.purchase("+14155550123", &webhooks()).await,
        Ok(number("14155550123", "+14155550123"))
    );
    assert_eq!(
        plivo.assign("+14155550124", &webhooks()).await,
        Ok(number("14155550124", "+14155550124"))
    );
    assert_eq!(plivo.release("14155550123").await, Ok(()));
    let asked = api.asked();
    assert_eq!(
        api.requests(),
        [
            "GET /v1/Account/MAUSER/PhoneNumber/?country_iso=US&services=voice&limit=10&pattern=555",
            "GET /v1/Account/MAUSER/Number/?limit=100",
            "POST /v1/Account/MAUSER/PhoneNumber/14155550123/",
            "POST /v1/Account/MAUSER/Application/app-1/",
            "POST /v1/Account/MAUSER/Number/14155550124/",
            "POST /v1/Account/MAUSER/Application/app-1/",
            "DELETE /v1/Account/MAUSER/Number/14155550123/",
        ]
    );
    let sent: Vec<Value> = asked[2..5]
        .iter()
        .map(|asked| serde_json::from_str(&asked.body))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        sent,
        [
            json!({ "app_id": "app-1" }),
            json!({
                "answer_url": VOICE,
                "answer_method": "POST",
                "hangup_url": ENDED,
                "hangup_method": "POST",
            }),
            json!({ "app_id": "app-1" }),
        ]
    );

    // A number of no application is named, and nothing else can be said of it.
    let api = FakeApi::answering(vec![(200, json!({}))]).await?;
    let plivo = provider(&plivo_account(None), Some(&api.base_url))?;
    assert_eq!(
        plivo.assign("14155550124", &webhooks()).await,
        Ok(number("14155550124", "+14155550124"))
    );
    let asked = api.asked();
    assert_eq!(
        (
            asked[0].request.as_str(),
            asked[0].body.as_str(),
            asked.len()
        ),
        (
            "POST /v1/Account/MAUSER/Number/14155550124/",
            r#"{"alias":"OneUptime Incoming Call"}"#,
            1
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_gateways_numbers_are_the_ones_its_settings_list() -> TestResult {
    let settings = json!({
        "gatewayUrl": "http://gateway:3500//",
        "sipPbxPort": 5060,
        "callerId": "+14155550100",
        "inboundPhoneNumbers": " +14155550123, 1001\n1001\n,",
    });
    let listed = provider(&account("SipVoiceGateway", &settings, &json!({})), None)?;
    let owned = |number: &str| OwnedPhoneNumber {
        sid: format!("sip:{number}"),
        phone_number: number.to_owned(),
        friendly_name: format!("{number} (On-Prem SIP)"),
        voice_url: Some("http://gateway:3500".to_owned()),
    };
    assert_eq!(
        listed.owned().await,
        Ok(vec![owned("+14155550123"), owned("1001")])
    );
    // None is listed: the number its calls go out from.
    let settings = json!({ "gatewayUrl": "http://gateway:3500", "callerId": "+14155550100" });
    let sip = provider(&account("SipVoiceGateway", &settings, &json!({})), None)?;
    assert_eq!(sip.owned().await, Ok(vec![owned("+14155550100")]));

    assert_eq!(
        sip.assign("sip: 1001 ", &webhooks()).await,
        Ok(number("sip:1001", "1001"))
    );
    assert_eq!(
        refusal(sip.assign("sip: ", &webhooks()).await),
        "SIP Voice Gateway: phone number is required."
    );
    assert_eq!(sip.release("sip:1001").await, Ok(()));
    assert!(refusal(sip.search(&search_of(None, None)).await)
        .starts_with("SIP Voice Gateway uses on-premises DIDs provisioned on your SIP PBX"));
    assert_eq!(
        refusal(sip.purchase("1001", &webhooks()).await),
        "SIP Voice Gateway does not purchase cloud phone numbers. Provision the DID on your SIP PBX and assign it as an existing number."
    );
    Ok(())
}

#[tokio::test]
async fn a_providers_refusal_is_told_without_its_answer_or_a_secret() -> TestResult {
    let cases = [
        (
            telnyx_account(),
            json!({
                "errors": [{ "code": "10015", "title": "Bad Request", "detail": "KEY0123456789 may not" }],
                "trace": "internal-host-7",
            }),
            "Telnyx returned HTTP 422: 10015 - Bad Request - [redacted] may not.",
        ),
        (
            telnyx_account(),
            json!({ "message": "internal-host-7" }),
            "Telnyx returned HTTP 422.",
        ),
        (
            vonage_account(),
            json!({ "error-code": "420", "error-code-label": "method failed" }),
            "Vonage Numbers API returned HTTP 422 (method failed).",
        ),
        (
            vonage_account(),
            json!("internal-host-7"),
            "Vonage Numbers API returned HTTP 422.",
        ),
        (
            plivo_account(None),
            json!({ "api_id": "internal-host-7", "error": "insufficient balance" }),
            "Plivo returned HTTP 422 (insufficient balance).",
        ),
        (
            plivo_account(None),
            json!({ "error": { "error": "not found" } }),
            "Plivo returned HTTP 422 (not found).",
        ),
        (
            plivo_account(None),
            json!(["internal-host-7"]),
            "Plivo returned HTTP 422.",
        ),
    ];
    for (account, answer, sentence) in cases {
        let api = FakeApi::answering(vec![(422, answer)]).await?;
        let refusing = provider(&account, Some(&api.base_url))?;
        assert_eq!(refusal(refusing.owned().await), sentence);
        assert_eq!(api.asked().len(), 1, "a refusal is no reason to ask again");
    }
    Ok(())
}

#[tokio::test]
async fn a_number_its_provider_no_longer_knows_counts_as_given_back() -> TestResult {
    for account in [telnyx_account(), plivo_account(None)] {
        let answers = vec![(404, json!({ "error": "not found" })), (403, json!({}))];
        let api = FakeApi::answering(answers).await?;
        let releasing = provider(&account, Some(&api.base_url))?;
        assert_eq!(releasing.release("14155550123").await, Ok(()));
        // Any other refusal is one.
        let refused = refusal(releasing.release("14155550123").await);
        assert!(refused.ends_with("returned HTTP 403."), "{refused}");
    }
    Ok(())
}

#[tokio::test]
async fn a_busy_or_failing_provider_is_asked_three_times() -> TestResult {
    let api = FakeApi::answering(vec![
        (503, json!({})),
        (429, json!({})),
        (200, json!({ "data": [] })),
    ])
    .await?;
    let telnyx = provider(&telnyx_account(), Some(&api.base_url))?;
    assert_eq!(telnyx.owned().await, Ok(Vec::new()));
    assert_eq!(api.asked().len(), 3);

    let api = FakeApi::answering(vec![(500, json!({}))]).await?;
    let telnyx = provider(&telnyx_account(), Some(&api.base_url))?;
    assert_eq!(refusal(telnyx.owned().await), "Telnyx returned HTTP 500.");
    assert_eq!(api.asked().len(), 3);

    // One nobody listens at: neither its address nor what the network said is told.
    let unused = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let telnyx = provider(&telnyx_account(), Some(&format!("http://{unused}")))?;
    assert_eq!(
        refusal(telnyx.owned().await),
        "Telnyx: request failed (the connection was refused)."
    );
    Ok(())
}

#[tokio::test]
async fn a_providers_redirect_is_not_followed() -> TestResult {
    let elsewhere = FakeApi::answering(vec![(200, json!({ "data": [] }))]).await?;
    let location = elsewhere.base_url.clone();
    let app = Router::new().fallback(move || {
        let location = location.clone();
        async move {
            (
                StatusCode::TEMPORARY_REDIRECT,
                [(header::LOCATION, location)],
            )
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let telnyx = provider(&telnyx_account(), Some(&base_url))?;
    assert_eq!(refusal(telnyx.owned().await), "Telnyx returned HTTP 307.");
    assert!(
        elsewhere.asked().is_empty(),
        "the API key was sent where the answer pointed"
    );
    Ok(())
}

#[tokio::test]
async fn a_bought_number_whose_calls_cannot_be_set_up_is_released() -> TestResult {
    let cases = [
        (
            telnyx_account(),
            json!({ "data": { "id": "id-1" } }),
            [
                "POST /v2/number_orders",
                "PUT /v2/texml_applications/app%2F1",
                "DELETE /v2/phone_numbers/id-1",
            ],
            "Telnyx returned HTTP 400.",
        ),
        (
            vonage_account(),
            json!({}),
            [
                "POST /number/buy",
                "POST /number/update",
                "POST /number/cancel",
            ],
            "Vonage Numbers API returned HTTP 400.",
        ),
        (
            plivo_account(Some("app-1")),
            json!({}),
            [
                "POST /v1/Account/MAUSER/PhoneNumber/14155550123/",
                "POST /v1/Account/MAUSER/Application/app-1/",
                "DELETE /v1/Account/MAUSER/Number/14155550123/",
            ],
            "Plivo returned HTTP 400.",
        ),
    ];
    for (account, bought, requests, sentence) in cases {
        let answers = vec![(200, bought), (400, json!({})), (200, json!({}))];
        let api = FakeApi::answering(answers).await?;
        let failing = provider(&account, Some(&api.base_url))?;
        assert_eq!(
            refusal(failing.purchase("+14155550123", &webhooks()).await),
            sentence
        );
        assert_eq!(api.requests(), requests);
    }
    Ok(())
}

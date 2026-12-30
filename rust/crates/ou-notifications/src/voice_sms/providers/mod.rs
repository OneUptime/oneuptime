//! Sends an SMS or a call through the providers that are asked over HTTP (Node `Providers/*`).
//! Each module knows what one provider is asked, and how it says that it did not do it.

mod asker;
mod aws;
pub(crate) mod azure;
mod http_template;
mod kept_calls;
pub(crate) mod plivo;
mod sinch;
pub(crate) mod sip;
mod telnyx;
mod vonage;

use std::time::Duration;

use http::{HeaderMap, Method, StatusCode};
use ou_db_pg::typed_values::phone;
use serde_json::Value;
use url::Url;

pub(crate) use asker::Asker;
use asker::{Answer, Purpose, Question, Server};

use super::alternative_providers::provider_message_id;
use super::provider_words::{provider_name, refusal, Refused};
use super::{
    AlternativeCallGather, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    ProviderDispatchResult, TelephonyError, TelephonyProviderKind,
};
use crate::tries::REQUEST_TIMEOUT;

/// The language of a call that says none.
const DEFAULT_LANGUAGE: &str = "en-US";
const SHORTEST_TIMEOUT: Duration = Duration::from_secs(1);
const LONGEST_TIMEOUT: Duration = Duration::from_secs(120);

/// An SMS or a call to one person, and the settings it goes out on.
pub(super) struct Message<'a> {
    config: &'a AlternativeProviderConfig,
    to: &'a str,
    /// What it says, no longer than it may be.
    text: &'a str,
    /// The question a call asks after that, when it waits for a key.
    keypad: Option<AlternativeCallGather>,
    is_call: bool,
}

/// `text` without the spaces around it, or nothing when it is empty.
fn filled(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// What somebody hears on a call, and what it asks them.
pub(crate) struct CallScript<'a> {
    pub(crate) said: &'a str,
    /// Without one, the call ends there.
    pub(crate) question: Option<&'a AlternativeCallGather>,
    pub(crate) voice: Option<&'a str>,
    /// English when it names none.
    pub(crate) language: Option<&'a str>,
}

impl CallScript<'_> {
    fn language(&self) -> &str {
        filled(self.language).unwrap_or(DEFAULT_LANGUAGE)
    }

    /// All of it in one text, up to where the call listens for a key.
    fn words(&self) -> String {
        let question = self
            .question
            .and_then(|question| question.intro_message.as_deref());
        [filled(Some(self.said)), filled(question)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The type and the text of the answer that has a provider go on with this. Nothing for one
    /// that asks no server what to say.
    pub(crate) fn answer_to(
        &self,
        provider: TelephonyProviderKind,
    ) -> Option<(&'static str, String)> {
        use TelephonyProviderKind as Kind;

        const XML: &str = "application/xml; charset=utf-8";
        const JSON: &str = "application/json; charset=utf-8";
        Some(match provider {
            Kind::Telnyx => (XML, telnyx::texml(self)),
            Kind::Plivo => (XML, plivo::xml(self)),
            Kind::Vonage => (JSON, vonage::ncco(self).to_string()),
            Kind::Sinch => (JSON, sinch::svaml(self).to_string()),
            Kind::SipVoiceGateway => (JSON, sip::goes_on(self).to_string()),
            _ => return None,
        })
    }
}

/// A setting is missing, or not one the provider knows.
fn missing(sentence: &str) -> TelephonyError {
    TelephonyError::Validation(sentence.to_owned())
}

impl AlternativeProviderConfig {
    /// The server these settings name, for a provider that is somebody's own.
    fn named_server(&self) -> Server<'_> {
        let ca_pem = self.custom_ca_pem.as_deref();
        Server::Named {
            ca_pem: ca_pem.filter(|pem| !pem.trim().is_empty()),
            takes_any_certificate: self.reject_unauthorized == Some(false),
        }
    }

    /// How long that server is waited for.
    fn timeout(&self) -> Duration {
        self.timeout_ms
            .map_or(REQUEST_TIMEOUT, Duration::from_millis)
            .clamp(SHORTEST_TIMEOUT, LONGEST_TIMEOUT)
    }

    /// The number an SMS to `to` is sent from: of several, the first of the recipient's country.
    fn sms_sender(&self, to: &str) -> Option<String> {
        let numbers = self.saved.setting("smsPhoneNumbers").unwrap_or_default();
        let candidates: Vec<String> = numbers
            .split(',')
            .filter_map(|number| filled(Some(number)).map(str::to_owned))
            .chain(self.saved.setting("fromNumber"))
            .collect();
        let country = to.get(..3).filter(|start| start.starts_with('+'));
        candidates
            .iter()
            .find(|number| country.is_some_and(|country| number.starts_with(country)))
            .or(candidates.first())
            .cloned()
    }

    /// Whether calls through it are read out by a voice of `language`, one of OneUptime's. The
    /// providers that are asked for no voice of their own know their languages by other names.
    pub(super) fn has_voice_for(&self, language: &str) -> bool {
        match self.kind {
            TelephonyProviderKind::AwsEndUserMessaging => aws::has_voice_for(self, language),
            TelephonyProviderKind::AzureAcs => azure::has_voice_for(self, language),
            _ => false,
        }
    }

    /// The number `to` gets an SMS or a call from, as the message's log names it (Node's
    /// `fromNumber` of a provider's result). Nothing for a name, or for a pool of numbers the
    /// provider picks one of.
    pub fn sender_for_log(&self, to: &str, is_call: bool) -> Option<String> {
        use TelephonyProviderKind as Kind;

        let saved = &self.saved;
        let sender = match self.kind {
            Kind::AmazonSns => None,
            Kind::AwsEndUserMessaging if is_call => {
                saved.first_setting(&["voiceOriginationIdentity", "originationIdentity"])
            }
            Kind::AwsEndUserMessaging => saved.setting("originationIdentity"),
            Kind::Sinch | Kind::Vonage if !is_call => {
                saved.first_setting(&["smsFrom", "fromNumber"])
            }
            Kind::Telnyx | Kind::Plivo | Kind::AzureAcs if !is_call => self.sms_sender(to),
            _ => Some(self.from.clone()),
        };
        phone(&sender?).ok()
    }
}

/// A JSON object of those `fields` that have a value.
fn object<const N: usize>(fields: [(&str, Option<Value>); N]) -> Value {
    fields
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
        .collect()
}

impl<'a> Message<'a> {
    /// `said` cut to `text`, for `to`.
    pub(super) fn new(
        config: &'a AlternativeProviderConfig,
        to: &'a str,
        said: &str,
        text: &'a str,
        is_call: bool,
    ) -> Self {
        let keypad = config
            .dtmf_gather
            .as_ref()
            .filter(|gather| is_call && gather.num_digits > 0)
            .map(|gather| gather.after(said));
        Self {
            config,
            to,
            text,
            keypad,
            is_call,
        }
    }

    fn setting(&self, name: &str) -> Option<String> {
        self.config.saved.setting(name)
    }

    fn secret(&self, name: &str) -> Option<String> {
        self.config.saved.secret(name)
    }

    /// Where the provider says what became of it.
    fn callback_url(&self) -> Option<&str> {
        filled(self.config.status_callback_url.as_deref())
    }

    /// Where the provider says whether voicemail answered the call, when it is asked to find out.
    fn voicemail_callback_url(&self) -> Option<&str> {
        let is_asked = self.config.detects_voicemail;
        self.callback_url().filter(|_| is_asked)
    }

    fn language(&self) -> &str {
        filled(self.config.locale.as_deref()).unwrap_or(DEFAULT_LANGUAGE)
    }

    /// The voice the settings choose for calls.
    fn voice(&self) -> Option<String> {
        self.setting("callVoice")
    }

    /// What a call says before its question, and the question with all it says again while
    /// nobody presses a key. A page's question begins with the page itself: nothing is then said
    /// before it.
    fn opening(&self) -> (&str, Option<AlternativeCallGather>) {
        let Some(rest) = &self.keypad else {
            return (self.text, None);
        };
        let whole = self.config.dtmf_gather.as_ref();
        let whole = whole.map(|gather| gather.after(""));
        let has_all = whole
            .as_ref()
            .is_some_and(|whole| whole.intro_message != rest.intro_message);
        (if has_all { "" } else { self.text }, whole)
    }

    /// All a call says until it listens for a key.
    fn words(&self) -> String {
        self.once(None).words()
    }

    /// What a call says and asks, without anything it says again.
    fn once<'b>(&'b self, voice: Option<&'b str>) -> CallScript<'b> {
        CallScript {
            said: self.text,
            question: self.keypad.as_ref(),
            voice,
            language: self.config.locale.as_deref(),
        }
    }

    fn sms_sender(&self) -> Option<String> {
        self.config.sms_sender(self.to)
    }

    fn name(&self) -> &'static str {
        provider_name(self.config.kind, self.is_call)
    }
}

/// A request that `POST`s to a provider's own API.
struct Request {
    url: Url,
    headers: HeaderMap,
    body: Option<String>,
}

impl Request {
    fn to(url: &str, headers: HeaderMap, body: Option<String>) -> Result<Self, TelephonyError> {
        let url = Url::parse(url).map_err(|error| {
            TelephonyError::Validation(format!("The provider's address is not valid: {error}."))
        })?;
        Ok(Self { url, headers, body })
    }
}

/// Sends `message` through its provider.
pub(super) async fn send(
    dispatcher: &AlternativeTelephonyDispatcher,
    message: &Message<'_>,
) -> Result<ProviderDispatchResult, TelephonyError> {
    use TelephonyProviderKind as Kind;

    let config = message.config;
    let is_call = message.is_call;
    let purpose = match is_call {
        // Azure knows a call it was asked for before by the ID the request has.
        true if config.kind == Kind::AzureAcs => Purpose::Answer,
        true => Purpose::Call,
        false => Purpose::Sms,
    };
    let answer = match config.kind {
        Kind::HttpTemplate => return http_template::send(&dispatcher.asker, message).await,
        Kind::SipVoiceGateway => return sip::call(&dispatcher.asker, message).await,
        kind if is_aws(kind) => aws::ask(dispatcher, message, purpose).await?,
        _ => {
            let request = request_for(dispatcher, message).await?;
            ask(&dispatcher.asker, config, is_call, purpose, request).await?
        }
    };
    if !answer.status.is_success() {
        return Err(refused(config, is_call, &answer));
    }
    let answered: Value = serde_json::from_str(&answer.text).unwrap_or_default();
    let why_not = match config.kind {
        Kind::Vonage if !is_call => vonage::not_sent(&answered, config),
        Kind::AzureAcs if !is_call => azure::not_sent(&answered, config),
        _ => None,
    };
    if let Some((status, sentence)) = why_not {
        return Err(not_sent(config, status.unwrap_or(answer.status), sentence));
    }
    let id = match config.kind {
        Kind::AmazonSns => aws::message_id(&answer.text),
        _ => provider_message_id(&answered),
    };
    Ok(taken(config, answer.status, id))
}

/// The request that asks for `message` at the API of a provider other than AWS.
async fn request_for(
    dispatcher: &AlternativeTelephonyDispatcher,
    message: &Message<'_>,
) -> Result<Request, TelephonyError> {
    use TelephonyProviderKind as Kind;

    let cache = dispatcher.cache.as_deref();
    match message.config.kind {
        Kind::Telnyx => telnyx::request(message),
        Kind::Vonage => vonage::request(message),
        Kind::Plivo if message.is_call => plivo::call(message, cache).await,
        Kind::Plivo => plivo::sms(message),
        Kind::Sinch => sinch::request(message),
        Kind::AzureAcs if message.is_call => azure::call(message, cache).await,
        Kind::AzureAcs => azure::sms(message),
        _ => Err(missing("This provider is not asked here.")),
    }
}

const fn is_aws(kind: TelephonyProviderKind) -> bool {
    matches!(
        kind,
        TelephonyProviderKind::AmazonSns | TelephonyProviderKind::AwsEndUserMessaging
    )
}

/// What the provider's own API answers `request`, which is about an SMS or a call.
async fn ask(
    asker: &Asker,
    config: &AlternativeProviderConfig,
    is_call: bool,
    purpose: Purpose,
    request: Request,
) -> Result<Answer, TelephonyError> {
    let question = Question {
        provider: provider_name(config.kind, is_call),
        purpose,
        method: Method::POST,
        url: request.url,
        headers: request.headers,
        body: request.body,
        server: Server::Providers,
        timeout: REQUEST_TIMEOUT,
    };
    asker.ask(&config.account(), question).await
}

/// The provider answered with an error.
fn refused(config: &AlternativeProviderConfig, is_call: bool, answer: &Answer) -> TelephonyError {
    let refused = Refused {
        kind: config.kind,
        name: provider_name(config.kind, is_call),
        asked: &answer.asked,
        secrets: config.secrets(),
    };
    let words = refusal(&refused, answer.status, &answer.text);
    // AWS says that it is busy with an error of its own, and "400 Bad Request".
    let status = if is_aws(config.kind) && answer.text.contains("Throttl") {
        StatusCode::TOO_MANY_REQUESTS
    } else {
        answer.status
    };
    not_sent(config, status, words)
}

/// The provider answered that it did not send the message, for the reason `sentence` gives.
fn not_sent(
    config: &AlternativeProviderConfig,
    status: StatusCode,
    sentence: String,
) -> TelephonyError {
    TelephonyError::Provider {
        provider: format!("{:?}", config.kind),
        status_code: status.as_u16(),
        message: sentence,
    }
}

/// The provider took the message, which it calls `id`. One it gives no ID is known by its log's.
fn taken(
    config: &AlternativeProviderConfig,
    status: StatusCode,
    id: Option<String>,
) -> ProviderDispatchResult {
    ProviderDispatchResult {
        provider: config.kind,
        external_id: id.or_else(|| config.call_id.clone()),
        status_code: status.as_u16(),
        call_end: None,
    }
}

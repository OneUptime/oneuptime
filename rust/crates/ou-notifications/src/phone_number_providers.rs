//! The phone numbers of a project's own calling provider: looked up, bought, assigned to an
//! incoming call policy and released with the project's own credentials.
//!
//! A provider is made of one `ProjectCallSMSConfig` and of nothing else. There is no fallback to
//! the server's account: on OneUptime Cloud it serves every project, so a number listed, changed
//! or released with it could be anybody's (Node: `Utils/TwilioConfigHelper.ts` and
//! `Providers/CallProviderFactory.ts`).

use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::router::alt_callbacks::{
    parse_secrets_object, provider_kind_db_name, provider_kind_of, read_json_number, read_json_str,
};
use crate::router::stores::{call_sms_config_of, pg_string_field, ProjectCallSmsConfigRecord};
use crate::twilio_numbers::TwilioUse;
use crate::voice_sms::{
    AvailableNumberSearch, AvailablePhoneNumber, OwnedPhoneNumber, PurchasedPhoneNumber,
    TelephonyError, TelephonyProviderKind, TwilioClient,
};

mod cloud_api;
mod plivo;
mod sip;
mod telnyx;
#[cfg(test)]
pub(crate) mod tests;
mod vonage;

use plivo::Plivo;
use sip::SipGateway;
use telnyx::Telnyx;
use vonage::Vonage;

/// How many of an account's own numbers are listed.
const MAX_OWNED_NUMBERS: usize = 100;

/// What is escaped in a value put in a URL: everything but what JavaScript's
/// `encodeURIComponent` leaves.
const URL_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Why a number was not looked up, bought, assigned or released.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PhoneNumberError {
    /// What the configuration lacks, or what the provider refused: said to whoever asked.
    Refused(String),
    /// Twilio's refusal, or no answer from it. Node words neither for people, so the server's
    /// log alone has it.
    Unexplained(String),
}

impl From<TelephonyError> for PhoneNumberError {
    fn from(error: TelephonyError) -> Self {
        Self::Unexplained(error.to_string())
    }
}

fn missing(what: &str) -> PhoneNumberError {
    PhoneNumberError::Refused(what.to_owned())
}

/// A project's call and SMS configuration, as its phone numbers are managed with it.
#[derive(Debug, Clone)]
pub(crate) struct NumberAccount {
    pub(crate) record: ProjectCallSmsConfigRecord,
    /// Whether it takes calls.
    pub(crate) used_for: TwilioUse,
}

impl NumberAccount {
    /// The configuration `id`, read as OneUptime: whose it is, is the caller's to check.
    pub(crate) async fn read(service: &PgService, id: Uuid) -> Result<Option<Self>, DbError> {
        let table = find_table("ProjectCallSMSConfig")
            .ok_or_else(|| DbError::Database("ProjectCallSMSConfig table missing".to_owned()))?;
        let row = service
            .find_one_by_id(table, id, None, &InteractionProps::root())
            .await?;
        Ok(row.and_then(|row| {
            Some(Self {
                record: call_sms_config_of(&row)?,
                used_for: TwilioUse::read(pg_string_field(&row, "usedFor").as_deref()),
            })
        }))
    }

    /// The project it is of.
    pub(crate) fn project_id(&self) -> Option<Uuid> {
        Uuid::try_parse(&self.record.project_id).ok()
    }

    /// Whether the calls to its numbers reach OneUptime: it is used for calls, and its provider
    /// is one that hands them over.
    pub(crate) fn answers_calls(&self) -> bool {
        self.used_for != TwilioUse::SmsOnly
            && matches!(
                provider_kind_of(&self.record),
                TelephonyProviderKind::Twilio
                    | TelephonyProviderKind::Telnyx
                    | TelephonyProviderKind::Vonage
                    | TelephonyProviderKind::Plivo
                    | TelephonyProviderKind::SipVoiceGateway
            )
    }
}

/// The settings and the secrets a configuration keeps for a provider that is not Twilio.
struct ProviderSettings {
    settings: Map<String, Value>,
    secrets: Map<String, Value>,
}

impl ProviderSettings {
    fn of(config: &ProjectCallSmsConfigRecord) -> Self {
        Self {
            settings: config
                .provider_config
                .as_ref()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            secrets: parse_secrets_object(config.provider_secrets.as_deref()),
        }
    }

    fn setting(&self, name: &str) -> Option<String> {
        read_json_str(&self.settings, &[name])
    }

    fn number(&self, name: &str) -> Option<f64> {
        read_json_number(&self.settings, name)
    }

    fn secret(&self, name: &str) -> Option<String> {
        read_json_str(&self.secrets, &[name])
    }
}

/// The provider of one project's configuration.
pub(crate) struct NumberProvider(Kind);

enum Kind {
    Twilio(TwilioClient),
    Telnyx(Telnyx),
    Vonage(Vonage),
    Plivo(Plivo),
    Sip(SipGateway),
}

impl NumberProvider {
    /// The provider of `account`, or none for one that takes no calls: a provider of messages
    /// alone, or an account used for SMS only (`toResolvedProviderConfig(config, Call)`).
    /// Refused with what the configuration lacks.
    ///
    /// `api_base_url` stands in for every provider's own address in the tests.
    pub(crate) fn of(
        account: &NumberAccount,
        api_base_url: Option<&str>,
    ) -> Result<Option<Self>, PhoneNumberError> {
        let config = &account.record;
        let kind = provider_kind_of(config);
        let takes_no_calls = matches!(
            kind,
            TelephonyProviderKind::AmazonSns
                | TelephonyProviderKind::Smpp
                | TelephonyProviderKind::Snpp
        );
        if takes_no_calls || account.used_for == TwilioUse::SmsOnly {
            return Ok(None);
        }
        let settings = ProviderSettings::of(config);
        let provider = match kind {
            TelephonyProviderKind::Twilio => Kind::Twilio(twilio_of(config, api_base_url)?),
            TelephonyProviderKind::Telnyx => Kind::Telnyx(Telnyx::new(&settings, api_base_url)?),
            TelephonyProviderKind::Vonage => Kind::Vonage(Vonage::new(&settings, api_base_url)?),
            TelephonyProviderKind::Plivo => Kind::Plivo(Plivo::new(&settings, api_base_url)?),
            TelephonyProviderKind::SipVoiceGateway => Kind::Sip(SipGateway::new(&settings)?),
            other => {
                return Err(PhoneNumberError::Refused(format!(
                    "Incoming call provider \"{}\" is not registered.",
                    provider_kind_db_name(other)
                )))
            }
        };
        Ok(Some(Self(provider)))
    }

    /// Numbers of a country that can be bought.
    pub(crate) async fn search(
        &self,
        search: &AvailableNumberSearch<'_>,
    ) -> Result<Vec<AvailablePhoneNumber>, PhoneNumberError> {
        match &self.0 {
            Kind::Twilio(twilio) => Ok(twilio.search_available_numbers(search).await?),
            Kind::Telnyx(telnyx) => telnyx.search(search).await,
            Kind::Vonage(vonage) => vonage.search(search).await,
            Kind::Plivo(plivo) => plivo.search(search).await,
            Kind::Sip(_) => Err(SipGateway::not_searched()),
        }
    }

    /// The numbers the account owns already.
    pub(crate) async fn owned(&self) -> Result<Vec<OwnedPhoneNumber>, PhoneNumberError> {
        match &self.0 {
            Kind::Twilio(twilio) => Ok(twilio.list_owned_numbers().await?),
            Kind::Telnyx(telnyx) => telnyx.owned().await,
            Kind::Vonage(vonage) => vonage.owned().await,
            Kind::Plivo(plivo) => plivo.owned().await,
            Kind::Sip(sip) => Ok(sip.owned()),
        }
    }

    /// Buys a number and has `webhook_url` answer its calls. One that was bought but whose calls
    /// could not be set up is given back: it would be paid for and be in no policy.
    pub(crate) async fn purchase(
        &self,
        phone_number: &str,
        webhook_url: &str,
    ) -> Result<PurchasedPhoneNumber, PhoneNumberError> {
        let (bought, set_up) = match &self.0 {
            Kind::Twilio(twilio) => {
                return Ok(twilio.purchase_number(phone_number, webhook_url).await?)
            }
            Kind::Telnyx(telnyx) => {
                let bought = telnyx.buy(phone_number).await?;
                (bought, telnyx.answer_calls_with(webhook_url).await)
            }
            Kind::Vonage(vonage) => {
                let bought = vonage.buy(phone_number).await?;
                let set_up = vonage.answer_calls_with(&bought.sid, webhook_url).await;
                (bought, set_up)
            }
            Kind::Plivo(plivo) => {
                let bought = plivo.buy(phone_number).await?;
                let set_up = plivo.answer_calls_with(&bought.sid, webhook_url).await;
                (bought, set_up)
            }
            Kind::Sip(_) => return Err(SipGateway::not_bought()),
        };
        if let Err(error) = set_up {
            self.give_back(&bought).await;
            return Err(error);
        }
        Ok(bought)
    }

    /// Has `webhook_url` answer the calls of a number the account owns already, and returns the
    /// number as the provider names it.
    pub(crate) async fn assign(
        &self,
        id: &str,
        webhook_url: &str,
    ) -> Result<PurchasedPhoneNumber, PhoneNumberError> {
        match &self.0 {
            Kind::Twilio(twilio) => Ok(twilio.assign_existing_number(id, webhook_url).await?),
            Kind::Telnyx(telnyx) => telnyx.assign(id, webhook_url).await,
            Kind::Vonage(vonage) => vonage.assign(id, webhook_url).await,
            Kind::Plivo(plivo) => plivo.assign(id, webhook_url).await,
            Kind::Sip(_) => SipGateway::assign(id),
        }
    }

    /// Gives a number back to the provider, so it is paid for no longer.
    pub(crate) async fn release(&self, id: &str) -> Result<(), PhoneNumberError> {
        match &self.0 {
            Kind::Twilio(twilio) => {
                twilio.release_number(id).await?;
                Ok(())
            }
            Kind::Telnyx(telnyx) => telnyx.release(id).await,
            Kind::Vonage(vonage) => vonage.release(id).await,
            Kind::Plivo(plivo) => plivo.release(id).await,
            // The customer's phone system keeps its own numbers.
            Kind::Sip(_) => Ok(()),
        }
    }

    /// Releases a number that was just bought and cannot be kept. What fails is logged, with the
    /// number: somebody has to release it by hand.
    pub(crate) async fn give_back(&self, bought: &PurchasedPhoneNumber) {
        if let Err(error) = self.release(&bought.sid).await {
            tracing::error!(
                phone_number = %bought.phone_number,
                provider_phone_number_id = %bought.sid,
                ?error,
                "a phone number that was bought could not be released again: release it in the provider's console"
            );
        }
    }
}

/// The Twilio account of a project's configuration, with the credentials it keeps
/// (`toTwilioConfig`).
fn twilio_of(
    config: &ProjectCallSmsConfigRecord,
    api_base_url: Option<&str>,
) -> Result<TwilioClient, PhoneNumberError> {
    let filled = |value: &Option<String>, lacking: &str| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| missing(lacking))
    };
    let account_sid = filled(
        &config.twilio_account_sid,
        "Project Call and SMS Config twilio account SID is not set",
    )?;
    let phone_number = filled(
        &config.twilio_primary_phone_number,
        "Project Call and SMS Config twilio phone number is not set",
    )?;
    let auth_token = filled(
        &config.twilio_auth_token,
        "Project Call and SMS Config twilio auth token is not set",
    )?;
    Ok(TwilioClient::new(
        account_sid,
        auth_token,
        phone_number,
        api_base_url.map(str::to_owned),
    ))
}

/// A number found for sale, of which nothing but its country is known.
fn asked_number(phone_number: String, country_code: &str) -> AvailablePhoneNumber {
    AvailablePhoneNumber {
        friendly_name: phone_number.clone(),
        phone_number,
        iso_country: country_code.to_owned(),
        locality: None,
        region: None,
    }
}

/// The objects of the list `name` of an answer.
fn listed<'a>(answer: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    answer[name].as_array().into_iter().flatten()
}

/// The text of a field that has some.
fn text(object: &Value, field: &str) -> Option<String> {
    object[field]
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// A value as text: a number is written out, and anything else that is no text is empty.
fn as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

fn first_filled<const N: usize>(texts: [String; N]) -> String {
    texts
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

fn with_plus(number: &str) -> String {
    match number.trim() {
        "" => String::new(),
        number if number.starts_with('+') => number.to_owned(),
        number => format!("+{number}"),
    }
}

fn without_plus(number: &str) -> String {
    let number = number.trim();
    number.strip_prefix('+').unwrap_or(number).to_owned()
}

/// `value` as one segment of a URL's path.
fn path_segment(value: &str) -> String {
    utf8_percent_encode(value, URL_COMPONENT).to_string()
}

/// A URL's query. The names are the provider's own and are sent as they are.
fn query(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{name}={}", path_segment(value)))
        .collect::<Vec<_>>()
        .join("&")
}

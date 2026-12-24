//! The numbers of a Vonage account (Node `Providers/Vonage/VonageCallProvider.ts`).

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use reqwest::Method;
use serde_json::Value;

use super::cloud_api::{CloudApi, Sent};
use super::{
    as_text, asked_number, first_filled, listed, missing, query, with_plus, without_plus,
    PhoneNumberError, ProviderSettings, MAX_OWNED_NUMBERS,
};
use crate::voice_sms::{
    AvailableNumberSearch, AvailablePhoneNumber, CallWebhooks, OwnedPhoneNumber,
    PurchasedPhoneNumber,
};

const API_BASE_URL: &str = "https://rest.nexmo.com";
/// The country of a number whose id names none, and of every number bought: Node buys no other.
const DEFAULT_COUNTRY: &str = "US";

pub(super) struct Vonage {
    pub(super) api: CloudApi,
    /// The application that takes the calls of its numbers.
    application_id: String,
}

/// The country and the digits Vonage's id for a number names (`US:14155550123`).
fn country_and_digits(id: &str) -> (&str, String) {
    match id.split_once(':') {
        Some((country, digits))
            if !country.is_empty() && !digits.is_empty() && !digits.contains(':') =>
        {
            (country, without_plus(digits))
        }
        _ => (DEFAULT_COUNTRY, without_plus(id)),
    }
}

impl Vonage {
    pub(super) fn new(
        settings: &ProviderSettings,
        api_base_url: Option<&str>,
    ) -> Result<Self, PhoneNumberError> {
        // The Dashboard keeps the key as `privateKeyPem`, the API as `privateKey`.
        let private_key = settings
            .secret("privateKey")
            .or_else(|| settings.secret("privateKeyPem"));
        let application_id = settings
            .setting("applicationId")
            .filter(|_| private_key.is_some())
            .ok_or_else(|| {
                missing("Vonage: Application ID and Private Key are required for voice calls.")
            })?;
        if settings.setting("fromNumber").is_none() {
            return Err(missing(
                "Vonage: From Phone Number is required for voice calls.",
            ));
        }
        let (Some(api_key), Some(api_secret)) =
            (settings.setting("apiKey"), settings.secret("apiSecret"))
        else {
            return Err(missing(
                "Vonage: API Key and API Secret are required for phone number management.",
            ));
        };
        let credentials = STANDARD.encode(format!("{api_key}:{api_secret}"));
        Ok(Self {
            api: CloudApi::new(
                "Vonage Numbers",
                api_base_url.unwrap_or(API_BASE_URL).to_owned(),
                format!("Basic {credentials}"),
                vec![api_secret, credentials],
            ),
            application_id,
        })
    }

    async fn ask(
        &self,
        method: Method,
        path: &str,
        sent: Sent<'_>,
    ) -> Result<Value, PhoneNumberError> {
        self.api
            .ask(method, path, sent, |status, answer| {
                let status = status.as_u16();
                let said = as_text(&answer["error-code-label"]);
                if said.is_empty() {
                    format!("Vonage Numbers API returned HTTP {status}.")
                } else {
                    let said = self.api.repeatable(&said);
                    format!("Vonage Numbers API returned HTTP {status} ({said}).")
                }
            })
            .await
    }

    pub(super) async fn search(
        &self,
        search: &AvailableNumberSearch<'_>,
    ) -> Result<Vec<AvailablePhoneNumber>, PhoneNumberError> {
        let limit = search.limit.to_string();
        let mut filters = vec![
            ("country", search.country_code),
            ("features", "VOICE"),
            ("size", limit.as_str()),
        ];
        if let Some(pattern) = search.contains.or(search.area_code) {
            filters.push(("pattern", pattern));
            // 0: the number starts with the pattern. 1: the pattern is anywhere in it.
            let is_a_start = search.area_code.is_some();
            filters.push(("search_pattern", if is_a_start { "0" } else { "1" }));
        }
        let path = format!("/number/search?{}", query(&filters));
        let answer = self.ask(Method::GET, &path, Sent::Nothing).await?;
        Ok(listed(&answer, "numbers")
            .map(|number| {
                let country =
                    first_filled([as_text(&number["country"]), search.country_code.to_owned()]);
                asked_number(with_plus(&as_text(&number["msisdn"])), &country)
            })
            .collect())
    }

    pub(super) async fn owned(&self) -> Result<Vec<OwnedPhoneNumber>, PhoneNumberError> {
        let path = format!("/account/numbers?size={MAX_OWNED_NUMBERS}");
        let answer = self.ask(Method::GET, &path, Sent::Nothing).await?;
        Ok(listed(&answer, "numbers")
            .map(|number| {
                let digits = as_text(&number["msisdn"]);
                let country =
                    first_filled([as_text(&number["country"]), DEFAULT_COUNTRY.to_owned()]);
                let phone_number = with_plus(&digits);
                OwnedPhoneNumber {
                    sid: format!("{country}:{digits}"),
                    friendly_name: phone_number.clone(),
                    phone_number,
                    voice_url: number["voiceCallbackValue"].as_str().map(str::to_owned),
                }
            })
            .collect())
    }

    /// Buys the number. What answers its calls is set after (`answer_calls_with`).
    pub(super) async fn buy(
        &self,
        phone_number: &str,
    ) -> Result<PurchasedPhoneNumber, PhoneNumberError> {
        let digits = without_plus(phone_number);
        let bought = [("country", DEFAULT_COUNTRY), ("msisdn", digits.as_str())];
        self.ask(Method::POST, "/number/buy", Sent::Form(&bought))
            .await?;
        Ok(PurchasedPhoneNumber {
            sid: format!("{DEFAULT_COUNTRY}:{digits}"),
            phone_number: with_plus(&digits),
        })
    }

    pub(super) async fn assign(
        &self,
        id: &str,
        webhooks: &CallWebhooks,
    ) -> Result<PurchasedPhoneNumber, PhoneNumberError> {
        self.answer_calls_with(id, webhooks).await?;
        let (_, digits) = country_and_digits(id);
        Ok(PurchasedPhoneNumber {
            sid: id.to_owned(),
            phone_number: with_plus(&digits),
        })
    }

    pub(super) async fn release(&self, id: &str) -> Result<(), PhoneNumberError> {
        let (country, digits) = country_and_digits(id);
        let released = [("country", country), ("msisdn", digits.as_str())];
        self.ask(Method::POST, "/number/cancel", Sent::Form(&released))
            .await?;
        Ok(())
    }

    /// Has the application take the calls of the number, and `webhooks` hear of their end.
    pub(super) async fn answer_calls_with(
        &self,
        id: &str,
        webhooks: &CallWebhooks,
    ) -> Result<(), PhoneNumberError> {
        let (country, digits) = country_and_digits(id);
        let settings = [
            ("country", country),
            ("msisdn", digits.as_str()),
            ("voiceCallbackType", "app"),
            ("voiceCallbackValue", self.application_id.as_str()),
            ("voiceStatusCallback", webhooks.ended.as_str()),
        ];
        self.ask(Method::POST, "/number/update", Sent::Form(&settings))
            .await?;
        Ok(())
    }
}

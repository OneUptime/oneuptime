//! The numbers of a Plivo account (Node `Providers/Plivo/PlivoCallProvider.ts`).

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use http::StatusCode;
use reqwest::Method;
use serde_json::{json, Value};

use super::cloud_api::{CloudApi, Sent};
use super::{
    as_text, asked_number, listed, missing, path_segment, query, text, with_plus, without_plus,
    PhoneNumberError, ProviderSettings, MAX_OWNED_NUMBERS,
};
use crate::voice_sms::{
    AvailableNumberSearch, AvailablePhoneNumber, CallWebhooks, OwnedPhoneNumber,
    PurchasedPhoneNumber,
};

const API_BASE_URL: &str = "https://api.plivo.com";
/// What a number that no application answers is called in the Plivo console.
const NUMBER_ALIAS: &str = "OneUptime Incoming Call";

pub(super) struct Plivo {
    pub(super) api: CloudApi,
    /// The application that takes the calls of its numbers, when one is set.
    application_id: Option<String>,
}

impl Plivo {
    pub(super) fn new(
        settings: &ProviderSettings,
        api_base_url: Option<&str>,
    ) -> Result<Self, PhoneNumberError> {
        let auth_id = settings
            .setting("authId")
            .ok_or_else(|| missing("Plivo: Auth ID is required."))?;
        let auth_token = settings
            .secret("authToken")
            .ok_or_else(|| missing("Plivo: Auth Token is required."))?;
        if settings.setting("fromNumber").is_none() {
            return Err(missing(
                "Plivo: From Phone Number is required for voice calls.",
            ));
        }
        let credentials = STANDARD.encode(format!("{auth_id}:{auth_token}"));
        Ok(Self {
            api: CloudApi::new(
                "Plivo",
                format!(
                    "{}/v1/Account/{}",
                    api_base_url.unwrap_or(API_BASE_URL),
                    path_segment(&auth_id)
                ),
                format!("Basic {credentials}"),
                vec![auth_token, credentials],
            ),
            application_id: settings.setting("appId"),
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
                self.refusal(status, answer)
            })
            .await
    }

    /// What Plivo says of a request it refused.
    fn refusal(&self, status: StatusCode, answer: &Value) -> String {
        let status = status.as_u16();
        let said = [
            &answer["error"],
            &answer["error"]["error"],
            &answer["message"],
        ]
        .into_iter()
        .find_map(|said| said.as_str().filter(|said| !said.trim().is_empty()));
        match said {
            Some(said) => {
                let said = self.api.repeatable(said);
                format!("Plivo returned HTTP {status} ({said}).")
            }
            None => format!("Plivo returned HTTP {status}."),
        }
    }

    pub(super) async fn search(
        &self,
        search: &AvailableNumberSearch<'_>,
    ) -> Result<Vec<AvailablePhoneNumber>, PhoneNumberError> {
        let limit = search.limit.to_string();
        let mut filters = vec![
            ("country_iso", search.country_code),
            ("services", "voice"),
            ("limit", limit.as_str()),
        ];
        filters.extend(
            search
                .area_code
                .or(search.contains)
                .map(|pattern| ("pattern", pattern)),
        );
        let path = format!("/PhoneNumber/?{}", query(&filters));
        let answer = self.ask(Method::GET, &path, Sent::Nothing).await?;
        Ok(listed(&answer, "objects")
            .map(|number| AvailablePhoneNumber {
                locality: text(number, "city"),
                region: text(number, "region"),
                ..asked_number(with_plus(&as_text(&number["number"])), search.country_code)
            })
            .collect())
    }

    pub(super) async fn owned(&self) -> Result<Vec<OwnedPhoneNumber>, PhoneNumberError> {
        let path = format!("/Number/?limit={MAX_OWNED_NUMBERS}");
        let answer = self.ask(Method::GET, &path, Sent::Nothing).await?;
        Ok(listed(&answer, "objects")
            .map(|number| {
                let digits = as_text(&number["number"]);
                let phone_number = with_plus(&digits);
                OwnedPhoneNumber {
                    sid: digits,
                    friendly_name: match text(number, "alias") {
                        Some(alias) => format!("{phone_number} ({alias})"),
                        None => phone_number.clone(),
                    },
                    phone_number,
                    voice_url: None,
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
        let path = format!("/PhoneNumber/{}/", path_segment(&digits));
        let order = match &self.application_id {
            Some(application_id) => json!({ "app_id": application_id }),
            None => json!({}),
        };
        self.ask(Method::POST, &path, Sent::Json(&order)).await?;
        Ok(PurchasedPhoneNumber {
            phone_number: with_plus(&digits),
            sid: digits,
        })
    }

    pub(super) async fn assign(
        &self,
        id: &str,
        webhooks: &CallWebhooks,
    ) -> Result<PurchasedPhoneNumber, PhoneNumberError> {
        let digits = without_plus(id);
        if let Some(application_id) = &self.application_id {
            let path = format!("/Number/{}/", path_segment(&digits));
            let application = json!({ "app_id": application_id });
            self.ask(Method::POST, &path, Sent::Json(&application))
                .await?;
        }
        self.answer_calls_with(&digits, webhooks).await?;
        Ok(PurchasedPhoneNumber {
            phone_number: with_plus(&digits),
            sid: digits,
        })
    }

    pub(super) async fn release(&self, id: &str) -> Result<(), PhoneNumberError> {
        let path = format!("/Number/{}/", path_segment(&without_plus(id)));
        self.api
            .give_back(&path, |status, answer| self.refusal(status, answer))
            .await
    }

    /// Has `webhooks` answer the calls the application takes. A number of no application is
    /// only named: Plivo answers no call for it.
    pub(super) async fn answer_calls_with(
        &self,
        id: &str,
        webhooks: &CallWebhooks,
    ) -> Result<(), PhoneNumberError> {
        let (path, settings) = match &self.application_id {
            Some(application_id) => (
                format!("/Application/{}/", path_segment(application_id)),
                json!({
                    "answer_url": webhooks.voice,
                    "answer_method": "POST",
                    "hangup_url": webhooks.ended,
                    "hangup_method": "POST",
                }),
            ),
            None => (
                format!("/Number/{}/", path_segment(&without_plus(id))),
                json!({ "alias": NUMBER_ALIAS }),
            ),
        };
        self.ask(Method::POST, &path, Sent::Json(&settings)).await?;
        Ok(())
    }
}

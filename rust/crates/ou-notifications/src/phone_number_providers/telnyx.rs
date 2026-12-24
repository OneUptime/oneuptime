//! The numbers of a Telnyx account (Node `Providers/Telnyx/TelnyxCallProvider.ts`).

use http::StatusCode;
use reqwest::Method;
use serde_json::{json, Value};

use super::cloud_api::{CloudApi, Sent};
use super::{
    as_text, asked_number, first_filled, listed, missing, path_segment, query, text,
    PhoneNumberError, ProviderSettings, MAX_OWNED_NUMBERS,
};
use crate::voice_sms::{
    AvailableNumberSearch, AvailablePhoneNumber, CallWebhooks, OwnedPhoneNumber,
    PurchasedPhoneNumber,
};

const API_BASE_URL: &str = "https://api.telnyx.com";

pub(super) struct Telnyx {
    pub(super) api: CloudApi,
    /// The TeXML application, or else the connection, that takes the calls of its numbers.
    application_id: String,
}

impl Telnyx {
    pub(super) fn new(
        settings: &ProviderSettings,
        api_base_url: Option<&str>,
    ) -> Result<Self, PhoneNumberError> {
        let api_key = settings
            .secret("apiKey")
            .ok_or_else(|| missing("Telnyx: API Key is required."))?;
        if settings.setting("fromNumber").is_none() {
            return Err(missing(
                "Telnyx: From Phone Number is required for voice calls.",
            ));
        }
        let application_id = settings
            .setting("texmlApplicationId")
            .or_else(|| settings.setting("connectionId"))
            .ok_or_else(|| {
                missing(
                    "Telnyx: TeXML Application ID (or Connection ID) is required for voice calls.",
                )
            })?;
        Ok(Self {
            api: CloudApi::new(
                "Telnyx",
                format!("{}/v2", api_base_url.unwrap_or(API_BASE_URL)),
                format!("Bearer {api_key}"),
                vec![api_key],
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
                self.refusal(status, answer)
            })
            .await
    }

    /// What Telnyx's first error says: its code, its title and its detail.
    fn refusal(&self, status: StatusCode, answer: &Value) -> String {
        let first = &answer["errors"][0];
        let said: Vec<String> = ["code", "title", "detail"]
            .into_iter()
            .map(|field| as_text(&first[field]))
            .filter(|part| !part.is_empty())
            .collect();
        let status = status.as_u16();
        if said.is_empty() {
            format!("Telnyx returned HTTP {status}.")
        } else {
            let said = self.api.repeatable(&said.join(" - "));
            format!("Telnyx returned HTTP {status}: {said}.")
        }
    }

    pub(super) async fn search(
        &self,
        search: &AvailableNumberSearch<'_>,
    ) -> Result<Vec<AvailablePhoneNumber>, PhoneNumberError> {
        let limit = search.limit.to_string();
        let mut filters = vec![
            ("filter[country_code]", search.country_code),
            ("filter[features][]", "voice"),
            ("filter[limit]", limit.as_str()),
        ];
        if let Some(area_code) = search.area_code {
            filters.push(("filter[national_destination_code]", area_code));
        }
        if let Some(contains) = search.contains {
            filters.push(("filter[phone_number][contains]", contains));
        }
        let path = format!("/available_phone_numbers?{}", query(&filters));
        let answer = self.ask(Method::GET, &path, Sent::Nothing).await?;
        Ok(listed(&answer, "data")
            .map(|number| {
                let region = listed(number, "region_information")
                    .find(|region| {
                        matches!(region["region_type"].as_str(), Some("state" | "location"))
                    })
                    .and_then(|region| text(region, "region_name"));
                AvailablePhoneNumber {
                    region,
                    ..asked_number(as_text(&number["phone_number"]), search.country_code)
                }
            })
            .collect())
    }

    pub(super) async fn owned(&self) -> Result<Vec<OwnedPhoneNumber>, PhoneNumberError> {
        let path = format!("/phone_numbers?page[size]={MAX_OWNED_NUMBERS}");
        let answer = self.ask(Method::GET, &path, Sent::Nothing).await?;
        Ok(listed(&answer, "data")
            .map(|number| {
                let phone_number = as_text(&number["phone_number"]);
                OwnedPhoneNumber {
                    sid: as_text(&number["id"]),
                    friendly_name: match text(number, "connection_name") {
                        Some(connection) => format!("{phone_number} ({connection})"),
                        None => phone_number.clone(),
                    },
                    phone_number,
                    voice_url: None,
                }
            })
            .collect())
    }

    /// Orders the number. What answers its calls is set after (`answer_calls_with`).
    pub(super) async fn buy(
        &self,
        phone_number: &str,
    ) -> Result<PurchasedPhoneNumber, PhoneNumberError> {
        let order = json!({
            "phone_numbers": [{ "phone_number": phone_number }],
            "connection_id": self.application_id,
        });
        let answer = self
            .ask(Method::POST, "/number_orders", Sent::Json(&order))
            .await?;
        let ordered = &answer["data"];
        let sid = first_filled([
            ordered["phone_numbers"][0]["id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            as_text(&ordered["id"]),
            phone_number.to_owned(),
        ]);
        Ok(PurchasedPhoneNumber {
            sid,
            phone_number: phone_number.to_owned(),
        })
    }

    pub(super) async fn assign(
        &self,
        id: &str,
        webhooks: &CallWebhooks,
    ) -> Result<PurchasedPhoneNumber, PhoneNumberError> {
        let path = format!("/phone_numbers/{}", path_segment(id));
        let connection = json!({ "connection_id": self.application_id });
        self.ask(Method::PUT, &path, Sent::Json(&connection))
            .await?;
        self.answer_calls_with(webhooks).await?;
        let answer = self.ask(Method::GET, &path, Sent::Nothing).await?;
        Ok(PurchasedPhoneNumber {
            sid: id.to_owned(),
            phone_number: as_text(&answer["data"]["phone_number"]),
        })
    }

    pub(super) async fn release(&self, id: &str) -> Result<(), PhoneNumberError> {
        let path = format!("/phone_numbers/{}", path_segment(id));
        self.api
            .give_back(&path, |status, answer| self.refusal(status, answer))
            .await
    }

    /// Has `webhooks` answer the calls the application takes.
    pub(super) async fn answer_calls_with(
        &self,
        webhooks: &CallWebhooks,
    ) -> Result<(), PhoneNumberError> {
        let path = format!("/texml_applications/{}", path_segment(&self.application_id));
        let settings = json!({
            "voice_url": webhooks.voice,
            "voice_method": "POST",
            "status_callback": webhooks.ended,
            "status_callback_method": "POST",
        });
        self.ask(Method::PUT, &path, Sent::Json(&settings)).await?;
        Ok(())
    }
}

//! The server's SMS provider and its call provider. The settings and the secrets of each provider
//! are kept beside those of the others, under its name, so that an admin can switch between two
//! of them. A form sends the settings of one provider, and of its secrets those that were typed:
//! they are added to what is saved.

use super::validation::generate_gateway_secret;
use super::PROVIDER_TYPES;
use crate::call_sms_providers::{addresses, settings_problem, text_of};
use crate::js;
use crate::webhook_addresses::WebhookAddresses;
use ou_db_pg::{DbError, HookContext, PgRow, UpdateBy};
use serde_json::{Map, Value};

type Object = Map<String, Value>;

/// The columns of the server's SMS, or of its calls.
struct Channel {
    provider: &'static str,
    settings: &'static str,
    secrets: &'static str,
}

const CHANNELS: [Channel; 2] = [
    Channel {
        provider: "smsProvider",
        settings: "smsProviderConfig",
        secrets: "smsProviderSecrets",
    },
    Channel {
        provider: "callProvider",
        settings: "callProviderConfig",
        secrets: "callProviderSecrets",
    },
];

/// Adds the providers' settings that an update sends to the saved ones, and refuses what the
/// chosen provider could never work with.
pub(super) async fn settle_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    webhooks: &WebhookAddresses,
) -> Result<(), DbError> {
    if !CHANNELS
        .iter()
        .any(|channel| channel.is_in(&update_by.data))
    {
        return Ok(());
    }
    let select = CHANNELS
        .iter()
        .flat_map(|channel| [channel.provider, channel.settings, channel.secrets])
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let saved = rows.into_iter().next().unwrap_or_default();
    settle(&saved, &mut update_by.data, webhooks).await
}

/// The same for what is written beside `saved`: nothing, for a new row.
pub(super) async fn settle(
    saved: &PgRow,
    data: &mut PgRow,
    webhooks: &WebhookAddresses,
) -> Result<(), DbError> {
    for channel in &CHANNELS {
        if channel.is_in(data) {
            channel.settle(saved, data, webhooks).await?;
        }
    }
    Ok(())
}

impl Channel {
    fn is_in(&self, data: &PgRow) -> bool {
        data.contains_key(self.settings) || data.contains_key(self.secrets)
    }

    async fn settle(
        &self,
        saved: &PgRow,
        data: &mut PgRow,
        webhooks: &WebhookAddresses,
    ) -> Result<(), DbError> {
        let saved_for = provider_of(saved.get(self.provider));
        let chosen = match data.get(self.provider) {
            Some(sent) => provider_of(Some(sent)),
            None => saved_for,
        };
        let saved_settings = by_provider(object_of(saved.get(self.settings)), saved_for);
        let saved_secrets = by_provider(object_of(saved.get(self.secrets)), saved_for);

        let mut settings = saved_settings.clone();
        match data.get(self.settings) {
            Some(Value::Null) => settings.clear(),
            Some(sent) => add_settings(&mut settings, by_provider(object_of(Some(sent)), chosen)),
            None => {}
        }
        let mut secrets = saved_secrets.clone();
        match data.get(self.secrets) {
            Some(Value::Null) => secrets.clear(),
            Some(sent) => add_secrets(&mut secrets, by_provider(object_of(Some(sent)), chosen)),
            None => {}
        }
        if let Some(provider) = chosen.filter(|provider| *provider != "Twilio") {
            settle_chosen(provider, &mut settings, &mut secrets, webhooks).await?;
        }

        if data.contains_key(self.settings) || settings != saved_settings {
            let settings = (!settings.is_empty()).then_some(Value::Object(settings));
            data.insert(self.settings.to_string(), settings.unwrap_or_default());
        }
        if data.contains_key(self.secrets) || secrets != saved_secrets {
            let secrets = (!secrets.is_empty()).then(|| Value::Object(secrets).to_string());
            data.insert(self.secrets.to_string(), secrets.into());
        }
        Ok(())
    }
}

/// Drops what the chosen provider's settings have no use for, gives its gateway a secret, and
/// refuses settings that can never work.
async fn settle_chosen(
    provider: &str,
    settings: &mut Object,
    secrets: &mut Object,
    webhooks: &WebhookAddresses,
) -> Result<(), DbError> {
    let mut own = object_of(settings.get(provider));
    let mut own_secrets = object_of(secrets.get(provider));
    if let Some(problem) = settings_problem(provider, &own) {
        return Err(DbError::BadData(problem));
    }
    if ["AWS End User Messaging", "Amazon SNS"].contains(&provider) {
        match text_of(&own, "authenticationType") {
            "" | "Access Key" => {}
            "Server IAM Role" => {
                own.remove("accessKeyId");
                own_secrets.remove("secretAccessKey");
            }
            _ => {
                return Err(DbError::BadData(format!(
                    "{provider}: Authentication Type must be \"Access Key\" or \"Server IAM Role\"."
                )));
            }
        }
    }
    let is_gateway = provider == "Gateway" && !text_of(&own, "url").is_empty();
    if is_gateway && text_of(&own_secrets, "secret").is_empty() {
        own_secrets.insert("secret".to_string(), generate_gateway_secret().into());
    }
    if ["AWS End User Messaging", "Amazon SNS"].contains(&provider)
        && text_of(&own_secrets, "webhookVerifyToken").is_empty()
    {
        own_secrets.insert(
            "webhookVerifyToken".to_string(),
            generate_gateway_secret().into(),
        );
    }
    if provider == "Azure Communication Services"
        && text_of(&own_secrets, "webhookSecret").is_empty()
    {
        own_secrets.insert(
            "webhookSecret".to_string(),
            generate_gateway_secret().into(),
        );
    }
    for address in addresses(provider, &own)? {
        webhooks.check_an_admins(&address).await?;
    }
    keep(settings, provider, own);
    keep(secrets, provider, own_secrets);
    Ok(())
}

/// The provider a column names, when there is such a one.
fn provider_of(column: Option<&Value>) -> Option<&'static str> {
    let name = column?.as_str()?;
    let mut providers = PROVIDER_TYPES.iter().map(|(provider, ..)| *provider);
    providers.find(|provider| *provider == name)
}

/// An object as a column holds it: as it is, or as JSON text.
fn object_of(column: Option<&Value>) -> Object {
    match column {
        Some(Value::Object(object)) => object.clone(),
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_default(),
        _ => Object::new(),
    }
}

/// Settings or secrets under the names of their providers. Those that name none are `chosen`'s.
fn by_provider(object: Object, chosen: Option<&str>) -> Object {
    if object
        .values()
        .all(|part| part.is_object() || part.is_null())
    {
        return object;
    }
    let chosen = chosen.map(|provider| (provider.to_string(), Value::Object(object)));
    chosen.into_iter().collect()
}

/// Puts each provider's settings in the place of its saved ones. `null` deletes them.
fn add_settings(saved: &mut Object, sent: Object) {
    for (provider, settings) in sent {
        if settings.is_null() {
            saved.remove(&provider);
        } else {
            saved.insert(provider, settings);
        }
    }
}

/// Adds each provider's secrets to its saved ones: an empty one keeps what is saved, and `null`
/// deletes it.
fn add_secrets(saved: &mut Object, sent: Object) {
    for (provider, secrets) in sent {
        let Value::Object(secrets) = secrets else {
            saved.remove(&provider);
            continue;
        };
        let mut kept = object_of(saved.get(&provider));
        for (name, secret) in secrets {
            match secret {
                Value::Null => {
                    kept.remove(&name);
                }
                Value::String(text) if js::trim(&text).is_empty() => {}
                secret => {
                    kept.insert(name, secret);
                }
            }
        }
        keep(saved, &provider, kept);
    }
}

/// Keeps `part` for `provider`, and nothing where it is empty.
fn keep(by_provider: &mut Object, provider: &str, part: Object) {
    if part.is_empty() {
        by_provider.remove(provider);
    } else {
        by_provider.insert(provider.to_string(), Value::Object(part));
    }
}

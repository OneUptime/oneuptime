//! What was saved for a calling or SMS provider, read under the names the dashboard's form
//! saves it with.

use serde_json::{Map, Value};

use super::TelephonyProviderKind;
use crate::router::stores::ProjectCallSmsConfigRecord;

/// The settings and the secrets a configuration keeps for a provider that is not Twilio.
#[derive(Clone, Default)]
pub struct ProviderSettings {
    settings: Map<String, Value>,
    secrets: Map<String, Value>,
}

impl std::fmt::Debug for ProviderSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderSettings")
            .field("settings", &self.settings.keys().collect::<Vec<_>>())
            .field("secrets", &self.secrets.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ProviderSettings {
    pub(crate) fn new(settings: Map<String, Value>, secrets: Map<String, Value>) -> Self {
        Self { settings, secrets }
    }

    pub(crate) fn of(config: &ProjectCallSmsConfigRecord) -> Self {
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

    /// A setting's text without the spaces around it, or nothing when it is empty.
    pub(crate) fn setting(&self, name: &str) -> Option<String> {
        read_json_str(&self.settings, &[name])
    }

    /// The first of these settings that is not empty.
    pub(crate) fn first_setting(&self, names: &[&str]) -> Option<String> {
        read_json_str(&self.settings, names)
    }

    /// A setting as it was saved.
    pub(crate) fn saved(&self, name: &str) -> Option<&Value> {
        self.settings.get(name)
    }

    /// A setting's text as it was written, spaces and all, or nothing when it is empty.
    pub(crate) fn written(&self, name: &str) -> Option<String> {
        written(&self.settings, name)
    }

    pub(crate) fn number(&self, name: &str) -> Option<f64> {
        read_json_number(&self.settings, name)
    }

    pub(crate) fn switch(&self, name: &str) -> Option<bool> {
        read_json_switch(&self.settings, name)
    }

    pub(crate) fn secret(&self, name: &str) -> Option<String> {
        read_json_str(&self.secrets, &[name])
    }

    /// The first of these secrets that is not empty.
    pub(crate) fn first_secret(&self, names: &[&str]) -> Option<String> {
        read_json_str(&self.secrets, names)
    }

    /// A password as it was written, spaces and all (Node `readRawString`).
    pub(crate) fn password(&self, name: &str) -> Option<String> {
        written(&self.secrets, name)
    }

    /// What the webhooks of `kind` are checked with: the secret it was given for them, never one
    /// that only the requests to the provider are made with. None when it has none, and for a
    /// provider whose webhooks are checked otherwise or not at all.
    pub(crate) fn webhook_secret(&self, kind: TelephonyProviderKind) -> Option<String> {
        match kind {
            // A public key is no secret: the dashboard's form saves it among the settings.
            TelephonyProviderKind::Telnyx => self
                .secret("publicKey")
                .or_else(|| self.setting("publicKey")),
            TelephonyProviderKind::Vonage => self.secret("signatureSecret"),
            TelephonyProviderKind::Plivo => self.secret("authToken"),
            TelephonyProviderKind::AwsEndUserMessaging | TelephonyProviderKind::AmazonSns => {
                self.secret("webhookVerifyToken")
            }
            TelephonyProviderKind::AzureAcs => self.secret("webhookSecret"),
            TelephonyProviderKind::SipVoiceGateway => {
                self.first_secret(&["gatewaySecret", "sharedSecret"])
            }
            _ => None,
        }
    }

    /// The settings and the secrets, each as one text that is another when any of them is.
    pub(crate) fn as_texts(&self) -> [String; 2] {
        [&self.settings, &self.secrets].map(|saved| Value::Object(saved.clone()).to_string())
    }

    /// Every secret, each of which no text that is shown or logged may hold.
    pub(crate) fn secret_values(&self) -> impl Iterator<Item = &str> {
        self.secrets.values().filter_map(Value::as_str)
    }
}

fn written(of: &Map<String, Value>, name: &str) -> Option<String> {
    let text = of.get(name).and_then(Value::as_str)?;
    (!text.is_empty()).then(|| text.to_owned())
}

fn read_json_str(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = obj.get(*key) {
            if let Some(s) = val.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            } else if let Some(inner) = val
                .as_object()
                .and_then(|o| o.get("value"))
                .and_then(Value::as_str)
            {
                let trimmed = inner.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

/// A number of a provider's settings, as Node's `readNumber` read it: a JSON number, or text
/// that is one.
pub(crate) fn read_json_number(obj: &Map<String, Value>, key: &str) -> Option<f64> {
    match obj.get(key)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

/// A switch of a provider's settings, as Node's `readBoolean` read it: a JSON boolean, or
/// `true` / `false` written as text.
pub(crate) fn read_json_switch(obj: &Map<String, Value>, key: &str) -> Option<bool> {
    match obj.get(key)? {
        Value::Bool(switch) => Some(*switch),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn parse_secrets_object(raw: Option<&str>) -> Map<String, Value> {
    raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn saved(settings: Value, secrets: Value) -> ProviderSettings {
        let object = |value: Value| value.as_object().cloned().unwrap_or_default();
        ProviderSettings::new(object(settings), object(secrets))
    }

    #[test]
    fn settings_are_read_as_node_read_them() {
        let saved = saved(
            json!({
                "name": "  spaced  ",
                "blank": "   ",
                "phone": { "_type": "Phone", "value": " +15551110000 " },
                "blankPhone": { "_type": "Phone", "value": " " },
                "yes": "TRUE",
                "no": false,
                "maybe": "maybe",
                "one": 1,
                "wait": " 2500 ",
                "word": "soon",
            }),
            json!({ "token": " t ", "password": " p w " }),
        );
        assert_eq!(saved.setting("name").as_deref(), Some("spaced"));
        assert_eq!(saved.written("name").as_deref(), Some("  spaced  "));
        assert_eq!(saved.setting("blank"), None);
        assert_eq!(saved.setting("phone").as_deref(), Some("+15551110000"));
        assert_eq!(saved.setting("blankPhone"), None);
        assert_eq!(
            saved
                .first_setting(&["blank", "missing", "name"])
                .as_deref(),
            Some("spaced")
        );
        for (name, expected) in [
            ("yes", Some(true)),
            ("no", Some(false)),
            ("maybe", None),
            ("one", None),
            ("missing", None),
        ] {
            assert_eq!(saved.switch(name), expected, "{name}");
        }
        for (name, expected) in [
            ("one", Some(1.0)),
            ("wait", Some(2500.0)),
            ("word", None),
            ("blank", None),
        ] {
            assert_eq!(saved.number(name), expected, "{name}");
        }
        assert_eq!(saved.secret("token").as_deref(), Some("t"));
        assert_eq!(saved.password("password").as_deref(), Some(" p w "));
        // A secret is no setting, and its value is not written into a log.
        assert_eq!(saved.setting("token"), None);
        let written = format!("{saved:?}");
        assert!(
            written.contains("token") && !written.contains("p w"),
            "{written}"
        );
    }

    /// A webhook is never checked with what only the requests to the provider are signed with:
    /// people who may read the one may not know the other.
    #[test]
    fn a_webhook_is_checked_with_the_secret_given_for_it() {
        use TelephonyProviderKind as Kind;
        for (kind, settings, secrets, expected) in [
            (Kind::Telnyx, json!({}), json!({ "apiKey": "k" }), None),
            (
                Kind::Telnyx,
                json!({ "publicKey": "pub" }),
                json!({ "apiKey": "k" }),
                Some("pub"),
            ),
            (
                Kind::Vonage,
                json!({}),
                json!({ "apiSecret": "a", "signatureSecret": "s" }),
                Some("s"),
            ),
            (Kind::Vonage, json!({}), json!({ "apiSecret": "a" }), None),
            (
                Kind::Plivo,
                json!({}),
                json!({ "authToken": "t" }),
                Some("t"),
            ),
            (
                Kind::AwsEndUserMessaging,
                json!({}),
                json!({ "secretAccessKey": "a", "webhookVerifyToken": "v" }),
                Some("v"),
            ),
            (
                Kind::AzureAcs,
                json!({}),
                json!({ "accessKey": "a", "webhookSecret": "w" }),
                Some("w"),
            ),
            (Kind::AzureAcs, json!({}), json!({ "accessKey": "a" }), None),
            (
                Kind::SipVoiceGateway,
                json!({}),
                json!({ "sharedSecret": "g" }),
                Some("g"),
            ),
            (Kind::Smpp, json!({}), json!({ "password": "p" }), None),
        ] {
            let secret = saved(settings, secrets).webhook_secret(kind);
            assert_eq!(secret.as_deref(), expected, "{kind:?}");
        }
    }
}

//! What the settings of a video call connection must hold, so that one that saves is one a call
//! can be started with (Node `VideoCallConnectionSettings.ts`). Each provider's fields are those of
//! the form the Dashboard shows (`VideoCallProviderCatalog.ts`), and all of them are required.

use super::*;
use ou_model_hooks::saved_credentials::VIDEO_CALL_CONNECTION;

/// What `authMethod` says of a connection somebody signed in for.
pub const SIGNED_IN: &str = "OAuth";
/// What `authMethod` says of a connection with the keys of the project's own app.
pub const OWN_APP: &str = "AppCredentials";

struct Provider {
    name: &'static str,
    title: &'static str,
    config: &'static [Field],
    secrets: &'static [Field],
    /// The settings a sign-in leaves to pick, `None` where nobody signs in.
    after_sign_in: Option<&'static [Field]>,
}

struct Field {
    key: &'static str,
    title: &'static str,
    holds: Holds,
}

enum Holds {
    Text,
    JsonObject,
    MeetingLink,
    /// One of these; the first when it is left out.
    OneOf(&'static [&'static str]),
}

const fn text(key: &'static str, title: &'static str) -> Field {
    Field {
        key,
        title,
        holds: Holds::Text,
    }
}

const WHO_CAN_JOIN: Field = Field {
    key: "accessType",
    title: "Who can join",
    holds: Holds::OneOf(&["TRUSTED", "OPEN"]),
};

const WHO_SKIPS_THE_LOBBY: Field = Field {
    key: "lobbyBypass",
    title: "Who skips the lobby",
    holds: Holds::OneOf(&["organization", "everyone"]),
};

static PROVIDERS: [Provider; 4] = [
    Provider {
        name: "Zoom",
        title: "Zoom",
        config: &[
            text("accountId", "Account ID"),
            text("clientId", "Client ID"),
            text("hostEmail", "Meeting host"),
        ],
        secrets: &[text("clientSecret", "Client secret")],
        after_sign_in: Some(&[]),
    },
    Provider {
        name: "GoogleMeet",
        title: "Google Meet",
        config: &[
            text("impersonatedUserEmail", "Create meetings as"),
            WHO_CAN_JOIN,
        ],
        secrets: &[Field {
            key: "serviceAccountJson",
            title: "Service account JSON key",
            holds: Holds::JsonObject,
        }],
        after_sign_in: Some(&[WHO_CAN_JOIN]),
    },
    Provider {
        name: "MicrosoftTeams",
        title: "Microsoft Teams",
        config: &[
            text("tenantId", "Directory (tenant) ID"),
            text("clientId", "Application (client) ID"),
            text("organizerUserId", "Organizer object ID"),
            WHO_SKIPS_THE_LOBBY,
        ],
        secrets: &[text("clientSecret", "Client secret")],
        after_sign_in: Some(&[WHO_SKIPS_THE_LOBBY]),
    },
    Provider {
        name: CUSTOM_LINK_PROVIDER,
        title: "Meeting link",
        config: &[Field {
            key: "joinUrl",
            title: "Meeting link",
            holds: Holds::MeetingLink,
        }],
        secrets: &[],
        after_sign_in: None,
    },
];

fn provider_named(name: &str) -> Result<&'static Provider, String> {
    PROVIDERS
        .iter()
        .find(|provider| provider.name == name)
        .ok_or_else(|| {
            "Provider must be one of Zoom, Google Meet, Microsoft Teams or Meeting link.".to_owned()
        })
}

/// What people call a provider, its own name when OneUptime connects to none of that name.
pub fn provider_title(name: &str) -> &str {
    PROVIDERS
        .iter()
        .find(|provider| provider.name == name)
        .map_or(name, |provider| provider.title)
}

/// Settings as they are sent or stored, an object or its JSON text; `label` names them to a
/// person (`parseJsonObject`).
pub fn read_connection_settings(
    value: Option<&Value>,
    label: &str,
) -> Result<Map<String, Value>, String> {
    let refused = || format!("{label} must be a JSON object.");
    match value {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::String(text)) if text.is_empty() => Ok(Map::new()),
        Some(Value::String(text)) => serde_json::from_str(text).map_err(|_| refused()),
        Some(Value::Object(settings)) => Ok(settings.clone()),
        Some(_) => Err(refused()),
    }
}

/// The settings of a connection with the project's own app or with a standing link, or what is
/// wrong with them (`validate`). A choice left open is filled in.
pub fn check_connection_settings(
    provider: &str,
    config: Map<String, Value>,
    secrets: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let provider = provider_named(provider)?;
    let config = checked(provider, provider.config, config, "Configuration")?;
    check_fields(provider, provider.secrets, secrets, "Credentials")?;
    check_accounts(provider, &config, secrets)?;
    Ok(config)
}

/// The same for a connection somebody signed in for: only what the sign-in leaves to pick
/// (`validateOAuth`).
pub fn check_settings_after_sign_in(
    provider: &str,
    config: Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let provider = provider_named(provider)?;
    let fields = provider
        .after_sign_in
        .ok_or_else(|| format!("{} cannot be connected by signing in.", provider.title))?;
    checked(provider, fields, config, "Configuration")
}

/// The settings of a connection, and its credentials.
pub type SettingsAndSecrets = (Map<String, Value>, Map<String, Value>);

/// What is stored of a connection with the project's own app once it is changed, its settings and
/// its credentials, or what is wrong with them. This is also what a test of the change uses: the
/// sent settings are all of them, and the `sent` credentials go over the stored ones.
pub fn changed_connection_settings(
    provider: &str,
    (stored_config, stored_secrets): (&Map<String, Value>, &Map<String, Value>),
    (config, sent): (Map<String, Value>, &Map<String, Value>),
) -> Result<SettingsAndSecrets, String> {
    let secrets = merge_connection_secrets(provider, stored_secrets, sent)?;
    let config = check_connection_settings(provider, config, &secrets)?;
    let provider = provider_named(provider)?;
    let title_of = |key: &str| {
        let field = provider.secrets.iter().find(|field| field.key == key);
        field.map(|field| field.title)
    };
    VIDEO_CALL_CONNECTION.check_documents((stored_config, &config), (&secrets, sent), title_of)?;
    Ok((config, secrets))
}

/// Sent credentials over the stored ones (`mergeSecrets`): a value replaces the stored one, an
/// empty text (a password field nobody touched) keeps it, null removes it.
fn merge_connection_secrets(
    provider: &str,
    stored: &Map<String, Value>,
    sent: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let provider = provider_named(provider)?;
    let mut merged = stored.clone();
    for (key, value) in sent {
        match value {
            Value::Null => {
                let is_known = provider.secrets.iter().any(|field| field.key == key);
                if merged.remove(key).is_none() && !is_known {
                    return Err(unknown_setting(provider, "Credentials", key));
                }
            }
            Value::String(text) if text.is_empty() => {}
            value => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(merged)
}

fn unknown_setting(provider: &Provider, label: &str, key: &str) -> String {
    format!(
        "{label} contains an unknown setting \"{key}\" for {}.",
        provider.title
    )
}

/// The trimmed text of a setting, empty when it is missing or no text.
fn text_of<'a>(settings: &'a Map<String, Value>, key: &str) -> &'a str {
    settings
        .get(key)
        .and_then(Value::as_str)
        .map_or("", ou_model_hooks::js::trim)
}

fn checked(
    provider: &Provider,
    fields: &[Field],
    mut settings: Map<String, Value>,
    label: &str,
) -> Result<Map<String, Value>, String> {
    for field in fields {
        let Holds::OneOf([default, ..]) = field.holds else {
            continue;
        };
        let is_open = match settings.get(field.key) {
            None | Some(Value::Null) => true,
            Some(Value::String(text)) => ou_model_hooks::js::trim(text).is_empty(),
            Some(_) => false,
        };
        if is_open {
            settings.insert(field.key.to_owned(), json!(default));
        }
    }
    check_fields(provider, fields, &settings, label)?;
    Ok(settings)
}

/// Only settings the provider has, all of them, each of its kind (`validateFields`). One it does
/// not have is refused, so that a typing error in a name is not a setting that never was.
fn check_fields(
    provider: &Provider,
    fields: &[Field],
    settings: &Map<String, Value>,
    label: &str,
) -> Result<(), String> {
    for (key, value) in settings {
        let field = fields
            .iter()
            .find(|field| field.key == key)
            .ok_or_else(|| unknown_setting(provider, label, key))?;
        if !matches!(value, Value::Null | Value::String(_)) {
            return Err(format!("{} must be text.", field.title));
        }
    }
    for field in fields {
        let text = text_of(settings, field.key);
        if text.is_empty() {
            return Err(format!(
                "{} is required for {}.",
                field.title, provider.title
            ));
        }
        match field.holds {
            Holds::Text => {}
            Holds::JsonObject => {
                if serde_json::from_str::<Map<String, Value>>(text).is_err() {
                    return Err(format!("{} must be a JSON object.", field.title));
                }
            }
            Holds::MeetingLink => validate_meeting_link(text, field.title)?,
            Holds::OneOf(choices) => {
                if !choices.contains(&text) {
                    return Err(format!(
                        "{} must be one of: {}.",
                        field.title,
                        choices.join(", ")
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Whether the settings can name an account at the provider (`validateProviderRules`): an
/// address, a GUID, a key file that can be read.
fn check_accounts(
    provider: &Provider,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
) -> Result<(), String> {
    let refused = |problem: &str| Err(problem.to_owned());
    match provider.name {
        "Zoom" => {
            let host = text_of(config, "hostEmail");
            if !is_mailbox(host) && !is_zoom_user_id(host) {
                return refused("Meeting host must be the email address of a Zoom user, such as incidents@example.com.");
            }
        }
        "GoogleMeet" => {
            if !is_mailbox(text_of(config, "impersonatedUserEmail")) {
                return refused("Create meetings as must be the email address of a Google Workspace user, such as incidents@example.com.");
            }
            if let Some(key) = secrets.get("serviceAccountJson").and_then(Value::as_str) {
                parse_google_service_account_json(key)?;
            }
        }
        "MicrosoftTeams" => {
            let tenant = text_of(config, "tenantId");
            if !is_guid(tenant) && !is_domain(tenant) {
                return refused("Directory (tenant) ID must be a GUID, such as 00000000-0000-0000-0000-000000000000.");
            }
            if !is_guid(text_of(config, "clientId")) {
                return refused("Application (client) ID must be a GUID, such as 00000000-0000-0000-0000-000000000000.");
            }
            if !is_guid(text_of(config, "organizerUserId")) {
                return refused("Organizer object ID must be the Object ID (a GUID) of a Microsoft Entra user, not an email address. Find it in the Entra admin center under Users.");
            }
        }
        _ => {}
    }
    Ok(())
}

/// One address a provider can know (`isEmail`): narrower than what an address may be, without
/// quotes and with a dot after the "@".
fn is_mailbox(text: &str) -> bool {
    let Some((name, domain)) = text.split_once('@') else {
        return false;
    };
    ou_config::js::is_valid_email_strict(text)
        && name.len() <= 64
        && !name.contains(ou_model_hooks::js::is_space)
        && !domain.contains('@')
        && domain
            .rsplit_once('.')
            .is_some_and(|(_, last)| last.len() <= 63)
}

fn is_zoom_user_id(text: &str) -> bool {
    (6..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// `8-4-4-4-12`, the one way providers write a GUID.
fn is_guid(text: &str) -> bool {
    text.len() == 36 && Uuid::try_parse(text).is_ok()
}

/// A domain of at least two labels, by which Microsoft also knows a tenant.
fn is_domain(text: &str) -> bool {
    text.contains('.')
        && text.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer as _;
    use aws_lc_rs::rsa::{KeyPair, KeySize};

    const NODES_ANSWERS: &str = include_str!("../../tests/fixtures/video_call_settings.json");
    const KEY: &str = "<a private key>";

    /// A key as Google writes one into a key file.
    fn private_key() -> Result<String, Box<dyn std::error::Error>> {
        let der = KeyPair::generate(KeySize::Rsa2048)?.as_der()?;
        Ok(format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STANDARD.encode(der.as_ref())
        ))
    }

    /// Node 18.8.0's checks said this of these settings.
    #[test]
    fn settings_are_taken_and_refused_as_node_did() -> Result<(), Box<dyn std::error::Error>> {
        let file: Value = serde_json::from_str(NODES_ANSWERS)?;
        let key = json!(private_key()?).to_string();
        for case in file["cases"].as_array().ok_or("cases")? {
            let mut given = case["given"].clone();
            if let Some(Value::String(file)) = given.pointer_mut("/secrets/serviceAccountJson") {
                *file = file.replace(KEY, key.trim_matches('"'));
            }
            let part = |name: &str| given[name].as_object().cloned().unwrap_or_default();
            let provider = given["provider"].as_str().unwrap_or_default();
            let answer = match case["call"].as_str().ok_or("call")? {
                "own_app" => check_connection_settings(provider, part("config"), &part("secrets")),
                "after_sign_in" => check_settings_after_sign_in(provider, part("config")),
                "merge" => merge_connection_secrets(provider, &part("stored"), &part("sent")),
                "read" => read_connection_settings(
                    given.get("value"),
                    given["named"].as_str().ok_or("named")?,
                ),
                other => return Err(other.into()),
            };
            let expected = match case["refused"].as_str() {
                Some(refused) => Err(refused.to_owned()),
                None => Ok(case["answer"].as_object().ok_or("answer")?.clone()),
            };
            assert_eq!(answer, expected, "{}", case["name"]);
        }
        Ok(())
    }

    /// The fields are those of the Dashboard's form, which `RustVideoCallSettingsGuard.test.ts`
    /// holds the file to.
    #[test]
    fn every_provider_has_the_fields_of_the_form() -> Result<(), Box<dyn std::error::Error>> {
        let described = |fields: &[Field]| -> Value {
            fields
                .iter()
                .map(|field| {
                    let mut described = json!({
                        "key": field.key,
                        "title": field.title,
                        "type": match field.holds {
                            Holds::Text => "text",
                            Holds::JsonObject => "json",
                            Holds::MeetingLink => "url",
                            Holds::OneOf(_) => "dropdown",
                        },
                        "required": true,
                    });
                    if let Holds::OneOf(choices) = field.holds {
                        described["options"] = json!(choices);
                        described["defaultValue"] = json!(choices[0]);
                    }
                    described
                })
                .collect()
        };
        let ours: Vec<Value> = PROVIDERS
            .iter()
            .map(|provider| {
                json!({
                    "provider": provider.name,
                    "title": provider.title,
                    "config": described(provider.config),
                    "secrets": described(provider.secrets),
                    "afterSignIn": provider.after_sign_in.map(described),
                })
            })
            .collect();
        // An address and a password are checked as any text is.
        let form = NODES_ANSWERS
            .replace(r#""type": "email""#, r#""type": "text""#)
            .replace(r#""type": "password""#, r#""type": "text""#);
        let form: Value = serde_json::from_str(&form)?;
        assert_eq!(json!(ours), form["providers"]);
        Ok(())
    }
}

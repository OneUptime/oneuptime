//! The server's email settings and a project's posted mail server, read as Node's
//! notification service reads them (`fixtures/node_email_settings/readings.json`, from
//! ts-node runs of `ServerEmailEnvironment.read`, `Notification/Config`'s getters - with
//! the `GLOBAL_EMAIL_` variables, or with `GlobalConfigService` answering with a saved
//! row - and `MailService.isSMTPConfigValid` and `getEmailServer`).
//!
//! Each case is a base and what it changes of it; each answer is kept once, in `answers`,
//! and named by its place there.

use ou_auth::server_sending::is_email_set_up;
use ou_config::EnvSource;
use ou_notifications::email_settings::{
    email_server_type, global_email_provider_server, global_smtp_config,
    is_posted_email_server_valid, posted_email_server, posts_email_server,
    read_server_email_environment, sendgrid_config, EmailServer, EmailServerType,
    IncompleteSettings, MailTransportType, SendGridConfig, ServerEmailSettings,
    ServerEmailSettingsRead,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SETTINGS: &str = include_str!("../fixtures/node_email_settings/readings.json");

/// The transports Node's `getGlobalEmailProviderServer` is asked for, as Node names them:
/// the providers with an HTTP API of their own, and the three it refuses.
const PROVIDERS: [(MailTransportType, &str); 7] = [
    (MailTransportType::AmazonSes, "Amazon SES"),
    (MailTransportType::Mailgun, "Mailgun"),
    (MailTransportType::Postmark, "Postmark"),
    (MailTransportType::Resend, "Resend"),
    (MailTransportType::Smtp, "SMTP"),
    (MailTransportType::MicrosoftGraph, "Microsoft Graph"),
    (MailTransportType::SendGrid, "SendGrid"),
];

/// A case's input: its base, less what it unsets, with what it sets.
fn input(bases: &Value, case: &Value) -> Result<Map<String, Value>, String> {
    let mut value = match case["base"].as_str() {
        Some(name) => bases[name].as_object().cloned().ok_or("no base")?,
        None => Map::new(),
    };
    for key in case["unset"].as_array().ok_or("no unset")? {
        value.remove(key.as_str().ok_or("unset key")?);
    }
    for (key, set) in case["set"].as_object().ok_or("no set")? {
        value.insert(key.clone(), set.clone());
    }
    Ok(value)
}

/// The answer a case names.
fn answer<'a>(answers: &'a [Value], index: &Value) -> Result<&'a Value, String> {
    let index = index.as_u64().ok_or("no index")?;
    answers
        .get(usize::try_from(index).map_err(|e| e.to_string())?)
        .ok_or_else(|| format!("no answer {index}"))
}

/// The settings as Node's JSON names their columns, each set one only.
fn settings_json(settings: Option<&ServerEmailSettings>) -> Value {
    let Some(s) = settings else {
        return Value::Null;
    };
    let mut json = Map::new();
    let mut text = |name: &str, value: &Option<String>| {
        if let Some(value) = value {
            json.insert(name.to_string(), json!(value));
        }
    };
    text("emailServerType", &s.email_server_type);
    text("smtpTransportType", &s.smtp_transport_type);
    text("smtpAuthType", &s.smtp_auth_type);
    text("smtpHost", &s.smtp_host);
    text("smtpUsername", &s.smtp_username);
    text("smtpPassword", &s.smtp_password);
    text("smtpFromEmail", &s.smtp_from_email);
    text("smtpFromName", &s.smtp_from_name);
    text("smtpClientId", &s.smtp_client_id);
    text("smtpClientSecret", &s.smtp_client_secret);
    text("smtpTokenUrl", &s.smtp_token_url);
    text("smtpScope", &s.smtp_scope);
    text("smtpOAuthProviderType", &s.smtp_oauth_provider_type);
    text("sendgridApiKey", &s.sendgrid_api_key);
    text("sendgridFromEmail", &s.sendgrid_from_email);
    text("sendgridFromName", &s.sendgrid_from_name);
    text(
        "amazonSesAuthenticationType",
        &s.amazon_ses_authentication_type,
    );
    text("amazonSesAccessKeyId", &s.amazon_ses_access_key_id);
    text("amazonSesSecretAccessKey", &s.amazon_ses_secret_access_key);
    text("amazonSesRegion", &s.amazon_ses_region);
    text("amazonSesFromEmail", &s.amazon_ses_from_email);
    text("amazonSesFromName", &s.amazon_ses_from_name);
    text("mailgunApiKey", &s.mailgun_api_key);
    text("mailgunDomain", &s.mailgun_domain);
    text("mailgunRegion", &s.mailgun_region);
    text("mailgunFromEmail", &s.mailgun_from_email);
    text("mailgunFromName", &s.mailgun_from_name);
    text("postmarkServerToken", &s.postmark_server_token);
    text("postmarkFromEmail", &s.postmark_from_email);
    text("postmarkFromName", &s.postmark_from_name);
    text("resendApiKey", &s.resend_api_key);
    text("resendFromEmail", &s.resend_from_email);
    text("resendFromName", &s.resend_from_name);
    if let Some(secure) = s.is_smtp_secure {
        json.insert("isSMTPSecure".to_string(), json!(secure));
    }
    if let Some(port) = s.smtp_port {
        json.insert("smtpPort".to_string(), json!(port));
    }
    Value::Object(json)
}

/// A mail server as Node's JSON names its fields, each set one only.
fn server_json(server: &EmailServer) -> Value {
    let mut json = Map::new();
    let mut text = |name: &str, value: &Option<String>| {
        if let Some(value) = value {
            json.insert(name.to_string(), json!(value));
        }
    };
    text("id", &server.id);
    text("host", &server.host);
    text("username", &server.username);
    text("password", &server.password);
    text("authType", &server.auth_type);
    text("clientId", &server.client_id);
    text("clientSecret", &server.client_secret);
    text("tokenUrl", &server.token_url);
    text("scope", &server.scope);
    text("oauthProviderType", &server.oauth_provider_type);
    text("apiKey", &server.api_key);
    text("awsAuthenticationType", &server.aws_authentication_type);
    text("awsAccessKeyId", &server.aws_access_key_id);
    text("awsSecretAccessKey", &server.aws_secret_access_key);
    text("awsRegion", &server.aws_region);
    text("awsRoleArn", &server.aws_role_arn);
    text("awsRoleProjectId", &server.aws_role_project_id);
    text("mailgunDomain", &server.mailgun_domain);
    json.insert(
        "transportType".to_string(),
        json!(server.transport_type.as_str()),
    );
    json.insert("fromEmail".to_string(), json!(server.from_email));
    json.insert("fromName".to_string(), json!(server.from_name));
    if let Some(port) = server.port {
        json.insert("port".to_string(), json!(port));
    }
    if let Some(secure) = server.secure {
        json.insert("secure".to_string(), json!(secure));
    }
    if let Some(region) = server.mailgun_region {
        json.insert("mailgunRegion".to_string(), json!(region.as_str()));
    }
    Value::Object(json)
}

/// A getter's answer as the fixture keeps one: `{ ok }` or `{ error }`.
fn attempt<T>(result: Result<T, IncompleteSettings>, json: impl FnOnce(T) -> Value) -> Value {
    match result {
        Ok(value) => json!({ "ok": json(value) }),
        Err(error) => json!({ "error": error.to_string() }),
    }
}

/// What the getters answer with `read`, as the fixture keeps it.
fn getters(read: &ServerEmailSettingsRead, admin_url: &str) -> Value {
    let mut providers = Map::new();
    for (transport, name) in PROVIDERS {
        providers.insert(
            name.to_string(),
            attempt(
                global_email_provider_server(read, transport, admin_url),
                |server| server_json(&server),
            ),
        );
    }
    json!({
        "emailServerType": email_server_type(read).map_or(Value::Null, |kind| json!(kind.as_str())),
        "sendgrid": sendgrid_config(read).map_or(Value::Null, |config| json!({
            "apiKey": config.api_key,
            "fromEmail": config.from_email,
            "fromName": config.from_name,
        })),
        "smtp": attempt(global_smtp_config(read, admin_url), |server| {
            server.map_or(Value::Null, |server| server_json(&server))
        }),
        "providers": providers,
    })
}

/// What Node's getters answered, as `getters` writes it: a type of Node's own that Rust
/// names `None` (a saved type that is none of Node's) is kept as Node wrote it.
fn node_getters(answers: &[Value], names: &Value) -> Result<Value, String> {
    let mut providers = Map::new();
    for (_, name) in PROVIDERS {
        providers.insert(
            name.to_string(),
            answer(answers, &names["providers"][name])?.clone(),
        );
    }
    let sendgrid = answer(answers, &names["sendgrid"])?;
    Ok(json!({
        "emailServerType": answer(answers, &names["emailServerType"])?["ok"].clone(),
        "sendgrid": sendgrid["ok"].clone(),
        "smtp": answer(answers, &names["smtp"])?.clone(),
        "providers": providers,
    }))
}

/// `ours` and Node's getters agree: the same answers, but for a saved server type that is
/// none of Node's, which Node hands on as it is saved and Rust as none.
fn same_getters(mut ours: Value, node: &Value) -> bool {
    let node_type = node["emailServerType"].as_str().unwrap_or_default();
    let known = [
        "Custom SMTP",
        "Sendgrid",
        "Amazon SES",
        "Mailgun",
        "Postmark",
        "Resend",
    ];
    if ours["emailServerType"].is_null() && !known.contains(&node_type) {
        ours["emailServerType"] = json!(node_type);
    }
    ours == *node
}

#[test]
fn the_global_email_variables_are_read_as_nodes() -> TestResult {
    let fixture: Value = serde_json::from_str(SETTINGS)?;
    let answers = fixture["answers"].as_array().ok_or("answers")?;
    let admin_url = fixture["adminDashboardUrl"].as_str().ok_or("admin url")?;
    let cases = fixture["environment"].as_array().ok_or("environment")?;
    let mut differ = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let env: BTreeMap<String, String> = input(&fixture["environmentBases"], case)?
            .into_iter()
            .map(|(name, value)| (name, value.as_str().unwrap_or_default().to_string()))
            .collect();
        let reading = read_server_email_environment(&env);
        let ours = json!({
            "isSet": reading.is_set,
            "serverType": reading.server_type.map(|kind| kind.as_str()),
            "ignored": reading.ignored,
            "isUsable": reading.is_usable(),
            "settings": settings_json(reading.settings.as_ref()),
            "problems": reading.problems,
            "problem": reading.problem(),
        });
        let node = json!({
            "isSet": case["isSet"],
            "serverType": case["serverType"],
            "ignored": case["ignored"],
            "isUsable": case["isUsable"],
            "settings": answer(answers, &case["settings"])?,
            "problems": answer(answers, &case["problems"])?,
            "problem": answer(answers, &case["problem"])?,
        });
        if ours != node {
            differ.push(format!(
                "environment {index}: {env:?}\n  rust {ours}\n  node {node}"
            ));
            continue;
        }
        // Sign-up and sign-in take email for set up when the server sends with it.
        let is_set_up = is_email_set_up(None, &EnvSource::from_pairs(env.clone()));
        assert_eq!(is_set_up, reading.is_usable(), "{env:?}");
        if case.get("getters").is_some() {
            let read = ServerEmailSettingsRead::new(&reading, None);
            let node = node_getters(answers, &case["getters"])?;
            let ours = getters(&read, admin_url);
            if !same_getters(ours.clone(), &node) {
                differ.push(format!(
                    "getters {index}: {env:?}\n  rust {ours}\n  node {node}"
                ));
            }
        }
    }
    assert!(
        differ.is_empty(),
        "{} differ:\n{}",
        differ.len(),
        differ.join("\n")
    );
    Ok(())
}

#[test]
fn the_saved_settings_are_read_as_nodes() -> TestResult {
    let fixture: Value = serde_json::from_str(SETTINGS)?;
    let answers = fixture["answers"].as_array().ok_or("answers")?;
    let admin_url = fixture["adminDashboardUrl"].as_str().ok_or("admin url")?;
    let nothing_set = read_server_email_environment(&BTreeMap::new());
    let mut differ = Vec::new();
    for (index, case) in fixture["saved"]
        .as_array()
        .ok_or("saved")?
        .iter()
        .enumerate()
    {
        let row = if case.get("row").is_some_and(Value::is_null) {
            None
        } else {
            Some(ServerEmailSettings::from_saved_row(&input(
                &fixture["rowBases"],
                case,
            )?))
        };
        let read = ServerEmailSettingsRead::new(&nothing_set, row.clone());
        let node = node_getters(answers, &case["getters"])?;
        let ours = getters(&read, admin_url);
        if !same_getters(ours.clone(), &node) {
            differ.push(format!(
                "saved {index}: {row:?}\n  rust {ours}\n  node {node}"
            ));
        }
    }
    assert!(
        differ.is_empty(),
        "{} differ:\n{}",
        differ.len(),
        differ.join("\n")
    );
    Ok(())
}

#[test]
fn a_posted_mail_server_is_read_as_nodes() -> TestResult {
    let fixture: Value = serde_json::from_str(SETTINGS)?;
    let answers = fixture["answers"].as_array().ok_or("answers")?;
    let mut differ = Vec::new();
    for (index, case) in fixture["posted"]
        .as_array()
        .ok_or("posted")?
        .iter()
        .enumerate()
    {
        let body = input(&fixture["postedBases"], case)?;
        let is_valid = is_posted_email_server_valid(&body);
        let ours = json!({
            "isValid": is_valid,
            "server": if is_valid {
                attempt(posted_email_server(&body), |server| server_json(&server))
            } else {
                Value::Null
            },
        });
        let node = json!({
            "isValid": case["isValid"],
            "server": answer(answers, &case["server"])?,
        });
        if ours != node {
            differ.push(format!(
                "posted {index}: {body:?}\n  rust {ours}\n  node {node}"
            ));
        }
        // A body with any SMTP_ field posts a mail server of its own.
        assert_eq!(
            posts_email_server(&body),
            body.keys().any(|key| key.starts_with("SMTP_"))
        );
    }
    assert!(
        differ.is_empty(),
        "{} differ:\n{}",
        differ.len(),
        differ.join("\n")
    );
    Ok(())
}

#[test]
fn each_server_type_sends_through_the_provider_transport_node_names() -> TestResult {
    let fixture: Value = serde_json::from_str(SETTINGS)?;
    let named = fixture["providerTransports"]
        .as_array()
        .ok_or("providerTransports")?;
    assert_eq!(named.len(), EmailServerType::ALL.len());
    for case in named {
        let server_type = case["serverType"]
            .as_str()
            .and_then(EmailServerType::from_saved)
            .ok_or("no server type")?;
        assert_eq!(
            MailTransportType::of_server_type(server_type).map(MailTransportType::as_str),
            case["transport"].as_str(),
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn a_debug_line_says_which_secrets_are_set_and_never_what_they_are() -> TestResult {
    let secret = |name: &str| Some(format!("{name}-{}", "made-up-for-a-test"));
    let settings = ServerEmailSettings {
        smtp_host: Some("smtp.example.com".to_string()),
        smtp_password: secret("smtp"),
        smtp_client_secret: secret("client"),
        sendgrid_api_key: secret("sendgrid"),
        amazon_ses_secret_access_key: secret("ses"),
        mailgun_api_key: secret("mailgun"),
        postmark_server_token: secret("postmark"),
        ..ServerEmailSettings::default()
    };
    let line = format!("{settings:?}");
    assert!(!line.contains("made-up-for-a-test"), "{line}");
    assert!(line.contains("smtp.example.com"), "{line}");
    assert_eq!(line.matches("\"<redacted>\"").count(), 6, "{line}");
    assert!(line.contains("resend_api_key: \"<none>\""), "{line}");

    let server = EmailServer {
        from_email: "noreply@example.com".to_string(),
        password: secret("smtp"),
        client_secret: secret("client"),
        api_key: secret("api"),
        aws_secret_access_key: secret("aws"),
        ..EmailServer::default()
    };
    let line = format!("{server:?}");
    assert!(!line.contains("made-up-for-a-test"), "{line}");
    assert!(line.contains("noreply@example.com"), "{line}");
    assert_eq!(line.matches("\"<redacted>\"").count(), 4, "{line}");

    let sendgrid = SendGridConfig {
        api_key: secret("sendgrid").unwrap_or_default(),
        from_name: "Example Status".to_string(),
        from_email: "noreply@example.com".to_string(),
    };
    let line = format!("{sendgrid:?}");
    assert!(!line.contains("made-up-for-a-test"), "{line}");
    assert!(
        line.contains("\"<redacted>\"") && line.contains("Example Status"),
        "{line}"
    );
    Ok(())
}

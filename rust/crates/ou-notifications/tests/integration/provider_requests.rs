//! Every SMS and call through a provider with an API of its own, held against what Node asked
//! that provider for on the same saved settings (`tests/fixtures/node_providers/requests.json`:
//! 126 configurations as the dashboard's form saves them, recorded from Node's own providers).

use std::collections::BTreeMap;

use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{
    KeyPair as _, RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256,
};
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, NaiveDateTime, Utc};
use hmac::{Hmac, Mac as _};
use ou_http_kit::{sign_aws_request, AwsSignInput};
use ou_notifications::aws_sts::{AwsCredentials, AwsStsClient};
use ou_notifications::router::user_routes::aws_ses_external_id_for_project;
use ou_notifications::voice_sms::{
    sign_sinch_voice_request, verify_sip_voice_gateway_signature, GatewayActionLinks, MessageAbout,
    OutgoingMessage, ProviderOwner,
};
use ou_notifications::{
    project_call_sms_config_to_alternative_config, AlternativeProviderConfig, TwimlStep,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use tokio::net::TcpListener;
use url::Url;

use crate::support::{Answer, Captured, FakeServer, TestResult};
use crate::telephony_support::{dispatcher_asking, project_config};

type Failure = Box<dyn std::error::Error>;

#[derive(Deserialize)]
struct Recorded {
    /// The message's log, and the token its reports come with.
    log: String,
    token: String,
    /// Where the installation is reached.
    base: String,
    project: String,
    config: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    channel: String,
    provider: String,
    settings: Value,
    secrets: Map<String, Value>,
    to: String,
    message: String,
    prompt: Option<Prompt>,
    language: Option<String>,
    links: Option<GatewayActionLinks>,
    #[serde(default)]
    of_server: bool,
    /// The installation has no address of its own, so nothing can be reported to it.
    #[serde(default)]
    no_callback: bool,
    answers: Vec<Answered>,
    /// What Node asked for, without its times and signatures.
    asked: Vec<Value>,
    result: Outcome,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prompt {
    say: String,
    no_input: String,
    digits: u32,
    timeout: u32,
    url: String,
}

#[derive(Deserialize)]
struct Answered {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

#[derive(Deserialize)]
struct Outcome {
    /// Node's sentence, when nothing was sent.
    error: Option<String>,
    id: Option<String>,
    from: Option<String>,
}

/// What is said otherwise than Node on purpose when a provider refuses: its reason once, in
/// words, without the brackets of its JSON. A project is not told what a server it names answers.
const SAID_OTHERWISE: [(&str, &str); 6] = [
    (
        "sinch sms refused",
        "Sinch SMS returned HTTP 403: syntax_invalid_parameter_format - The from number is not yours.",
    ),
    (
        "vonage sms refused",
        "Vonage SMS returned HTTP 422: Invalid params - The value of one or more parameters is invalid.",
    ),
    (
        "telnyx sms refused",
        "Telnyx returned HTTP 422: 40310 - Invalid 'to' address - The number is not valid.",
    ),
    (
        "plivo sms refused",
        "Plivo returned HTTP 400: src parameter is not valid.",
    ),
    (
        "azure sms refused",
        "Azure Communication Services returned HTTP 401: Denied - Denied by the resource provider.",
    ),
    (
        "custom sms that is not good enough",
        "HTTP Template response did not match expected success pattern.",
    ),
];

fn recorded() -> Result<Recorded, Failure> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_providers/requests.json"
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

impl Case {
    fn is_call(&self) -> bool {
        self.channel == "call"
    }

    /// The settings a message goes out on, as the server reads them from the project's row.
    fn config(&self, recorded: &Recorded, key: &str) -> Result<AlternativeProviderConfig, Failure> {
        let mut secrets = self.secrets.clone();
        if let Some(private_key) = secrets.get_mut("privateKeyPem") {
            *private_key = json!(key);
        }
        let mut record = project_config(&self.provider, self.settings.clone(), &json!(secrets));
        record.id.clone_from(&recorded.config);
        record.project_id.clone_from(&recorded.project);
        let mut config = project_call_sms_config_to_alternative_config(&record)
            .ok_or_else(|| format!("{}: no such provider", self.name))?;
        let about_project = (recorded.project.clone(), "Acme & Sons".to_owned());
        if self.of_server {
            config.owner = ProviderOwner::Server;
        }
        let mut steps = vec![TwimlStep::Say {
            message: self.message.clone(),
        }];
        steps.extend(self.prompt.as_ref().map(|prompt| TwimlStep::Gather {
            action_url: prompt.url.clone(),
            num_digits: prompt.digits,
            timeout_seconds: prompt.timeout,
            intro_message: prompt.say.clone(),
            no_input_message: Some(prompt.no_input.clone()),
        }));
        Ok(config.for_message(OutgoingMessage {
            is_call: self.is_call(),
            public_url: if self.no_callback { "" } else { &recorded.base },
            log: Some((recorded.log.clone(), &recorded.token)),
            about: MessageAbout {
                project: (!self.of_server).then_some(about_project),
                is_sensitive: false,
                links: self.links.clone(),
                in_language: None,
            },
            steps: &steps,
            language: self.language.as_deref().unwrap_or_default(),
            otherwise: None,
            detects_voicemail: false,
        }))
    }
}

/// Where the server's own identity and a project's role are signed in to: a role that is not
/// asked for with the project's external ID is refused.
async fn sign_ins_to_aws(project: &str) -> Result<AwsStsClient, Failure> {
    let external_id = format!("ExternalId={}", aws_ses_external_id_for_project(project));
    let answer = move |asked: String| {
        let external_id = external_id.clone();
        async move {
            if asked.contains("Action=GetCallerIdentity") {
                return (
                    http::StatusCode::OK,
                    "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:role/oneuptime-server</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>",
                );
            }
            if asked.contains(&external_id) {
                return (
                    http::StatusCode::OK,
                    "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAPROJECTROLE0001</AccessKeyId><SecretAccessKey>role/session/secret</SecretAccessKey><SessionToken>role-session-token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>",
                );
            }
            (
                http::StatusCode::FORBIDDEN,
                "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized</Message></Error></ErrorResponse>",
            )
        }
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let app = Router::new().route("/", post(answer));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(AwsStsClient::with_override(
        origin,
        AwsCredentials {
            access_key_id: "ASIASERVEROWNKEY001".to_owned(),
            secret_access_key: "server/own/secret".to_owned(),
            session_token: Some("server-own-session".to_owned()),
            expires_at: None,
        },
    ))
}

/// The secret an AWS access key of the recording goes with, and its session.
fn aws_secret(access_key: &str, config: &Case) -> (String, Option<String>) {
    let secret = |name: &str| {
        config
            .secrets
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    match access_key {
        "ASIASERVEROWNKEY001" => (
            "server/own/secret".to_owned(),
            Some("server-own-session".to_owned()),
        ),
        "ASIAPROJECTROLE0001" => (
            "role/session/secret".to_owned(),
            Some("role-session-token".to_owned()),
        ),
        _ => (
            secret("secretAccessKey").unwrap_or_default(),
            secret("sessionToken"),
        ),
    }
}

/// `authorization` without what the time makes of it, once its signature was checked.
fn checked_sign_in(request: &Captured, case: &Case, key: &RsaKeyPair) -> Result<String, Failure> {
    let written = request.header("authorization");
    let body = std::str::from_utf8(&request.body)?;
    if let Some((credential, _)) = written
        .strip_prefix("AWS4-HMAC-SHA256 Credential=")
        .and_then(|rest| rest.split_once(','))
    {
        let parts: Vec<&str> = credential.split('/').collect();
        let [access_key, _day, region, service, _] = parts[..] else {
            return Err(format!("{}: {credential}", case.name).into());
        };
        let (secret, session) = aws_secret(access_key, case);
        let time = NaiveDateTime::parse_from_str(request.header("x-amz-date"), "%Y%m%dT%H%M%SZ")?;
        let named = [
            ("Content-Type", request.header("content-type")),
            ("X-Amz-Target", request.header("x-amz-target")),
        ];
        let headers: Vec<(&str, &str)> = named
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .collect();
        let signed = sign_aws_request(&AwsSignInput {
            method: request.method.as_str(),
            host: request.header("host"),
            path: &request.path,
            query: &[],
            headers: &headers,
            body: &request.body,
            access_key_id: access_key,
            secret_access_key: &secret,
            session_token: session.as_deref(),
            region,
            service,
            now: time.and_utc(),
        });
        let expected = signed
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map(|(_, value)| value);
        assert_eq!(expected.as_deref(), Some(written), "{}", case.name);
        let day = format!("/{}/", time.format("%Y%m%d"));
        let (before, _) = written.split_once("Signature=").ok_or("no signature")?;
        return Ok(format!(
            "{}Signature=<signature>",
            before.replacen(&day, "/<day>/", 1)
        ));
    }
    if let Some((before, signature)) = written
        .strip_prefix("HMAC-SHA256 ")
        .and_then(|rest| rest.split_once("&Signature="))
    {
        // Azure's: the request's method, address, time, host and body.
        let access_key = case.secrets.get("accessKey").and_then(Value::as_str);
        let query = request.query.as_deref().unwrap_or_default();
        let to_sign = format!(
            "{}\n{}?{query}\n{};{};{}",
            request.method,
            request.path,
            request.header("x-ms-date"),
            request.header("host"),
            request.header("x-ms-content-sha256"),
        );
        let key = STANDARD.decode(access_key.unwrap_or_default())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&key)?;
        mac.update(to_sign.as_bytes());
        let expected = STANDARD.encode(mac.finalize().into_bytes());
        assert_eq!(signature, expected, "{}", case.name);
        assert_eq!(
            request.header("x-ms-content-sha256"),
            STANDARD.encode(Sha256::digest(&request.body)),
            "{}",
            case.name
        );
        return Ok(format!("HMAC-SHA256 {before}&Signature=<signature>"));
    }
    if let Some((application, _)) = written
        .strip_prefix("Application ")
        .and_then(|rest| rest.split_once(':'))
    {
        let secret = case
            .secrets
            .get("applicationSecret")
            .and_then(Value::as_str);
        let (expected, _) = sign_sinch_voice_request(
            request.method.as_str(),
            &request.path,
            body,
            request.header("content-type"),
            application,
            secret.unwrap_or_default(),
            request.header("x-timestamp"),
        )?;
        assert_eq!(written, expected, "{}", case.name);
        return Ok(format!("Application {application}:<signature>"));
    }
    if let Some((token, signature)) = written
        .strip_prefix("Bearer ey")
        .and_then(|rest| rest.rsplit_once('.'))
    {
        let public_key = UnparsedPublicKey::new(
            &RSA_PKCS1_2048_8192_SHA256,
            key.public_key().as_ref().to_vec(),
        );
        let signed = format!("ey{token}");
        public_key
            .verify(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(signature)?)
            .map_err(|_| format!("{}: Vonage would refuse the sign-in", case.name))?;
        let (_, claims) = signed.split_once('.').ok_or("no claims")?;
        let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims)?)?;
        let at = |name: &str| claims[name].as_i64().unwrap_or_default();
        assert!((Utc::now().timestamp() - at("iat")).abs() < 60, "{claims}");
        assert!(claims["jti"].is_string(), "{claims}");
        return Ok(format!(
            "Bearer <JWT of {} for {} s>",
            claims["application_id"].as_str().unwrap_or_default(),
            at("exp") - at("iat"),
        ));
    }
    Ok(written.to_owned())
}

/// Whether `time` is now, in one of the ways the providers write it.
fn is_now(time: &str) -> bool {
    let read = DateTime::parse_from_rfc3339(time)
        .or_else(|_| DateTime::parse_from_rfc2822(time))
        .map(|time| time.to_utc())
        .or_else(|_| {
            NaiveDateTime::parse_from_str(time, "%Y%m%dT%H%M%SZ").map(|time| time.and_utc())
        });
    read.is_ok_and(|time| (Utc::now() - time).num_seconds().abs() < 60)
}

/// The headers a provider reads, in the words of the recording.
fn read_headers(
    request: &Captured,
    case: &Case,
    key: &RsaKeyPair,
) -> Result<BTreeMap<String, String>, Failure> {
    // What every HTTP client sends, and Azure's two that let a call be asked for twice (which
    // Node did not send, and asked for no call twice).
    const ANY_CLIENT_S: [&str; 6] = [
        "host",
        "content-length",
        "accept-encoding",
        "user-agent",
        "repeatability-request-id",
        "repeatability-first-sent",
    ];
    let mut read = BTreeMap::new();
    for (name, value) in &request.headers {
        // The recording has the characters Node's client sent as one byte each.
        let value: String = value
            .as_bytes()
            .iter()
            .map(|byte| char::from(*byte))
            .collect();
        let value = match name.as_str() {
            name if ANY_CLIENT_S.contains(&name) => continue,
            "accept" if value == "*/*" => continue,
            "authorization" => checked_sign_in(request, case, key)?,
            "x-amz-date" | "x-ms-date" | "x-timestamp" => {
                assert!(is_now(&value), "{}: {value}", case.name);
                "<time>".to_owned()
            }
            "x-ms-content-sha256" => "<hash>".to_owned(),
            "x-oneuptime-signature" => {
                let secret = case.secrets.values().find_map(Value::as_str);
                let body = std::str::from_utf8(&request.body)?;
                let secret = secret.unwrap_or_default();
                assert!(verify_sip_voice_gateway_signature(body, &value, secret));
                "sha256=<signature>".to_owned()
            }
            _ => value,
        };
        read.insert(name.to_string(), value);
    }
    Ok(read)
}

/// The same body in one way of writing it: a text of XML with the quotes that need no escaping
/// bare, JSON within a text read, and what is new each time left out.
fn evened(name: &str, value: &Value) -> Value {
    match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (name.clone(), evened(name, value)))
            .collect(),
        Value::Array(items) => items.iter().map(|item| evened(name, item)).collect(),
        Value::String(text) => match name {
            "repeatabilityRequestId" => json!("<id>"),
            "repeatabilityFirstSent" => json!("<time>"),
            "Texml" | "MessageBody" => json!(text.replace("&apos;", "'").replace("&quot;", "\"")),
            "ace" | "custom" => serde_json::from_str(text).unwrap_or_else(|_| value.clone()),
            _ => value.clone(),
        },
        _ => value.clone(),
    }
}

/// What was asked for, in the words of the recording.
fn as_recorded(
    request: &Captured,
    asked: &Value,
    case: &Case,
    key: &RsaKeyPair,
) -> Result<(Value, Value), Failure> {
    let recorded_url = Url::parse(asked["url"].as_str().unwrap_or_default())?;
    let mut url = Url::parse(&format!(
        "{}://{}{}",
        recorded_url.scheme(),
        request.header("host"),
        request.path
    ))?;
    url.set_query(request.query.as_deref());
    let content_type = request.header("content-type");
    let text = String::from_utf8(request.body.to_vec())?;
    let form = |text: &str| -> Value {
        url::form_urlencoded::parse(text.as_bytes())
            .map(|(name, value)| json!([name, value]))
            .collect()
    };
    let xml = |text: &str| json!(text.replace("&apos;", "'").replace("&quot;", "\""));
    let recorded_text = asked["text"].as_str();
    let (body, recorded_body) = if asked.get("json").is_some() {
        let read: Value = serde_json::from_str(&text)
            .map_err(|error| format!("{}: {error}: {text}", case.name))?;
        (evened("", &read), evened("", &asked["json"]))
    } else {
        let recorded = recorded_text.unwrap_or_default();
        if content_type.starts_with("application/x-www-form-urlencoded") {
            (form(&text), form(recorded))
        } else if content_type.contains("xml") {
            (xml(&text), xml(recorded))
        } else {
            (json!(text), json!(recorded))
        }
    };
    let ours = json!({
        "method": request.method.as_str(),
        "url": url.as_str(),
        "headers": read_headers(request, case, key)?,
        "body": body,
    });
    let recorded = json!({
        "method": asked["method"],
        "url": recorded_url.as_str(),
        "headers": asked["headers"],
        "body": recorded_body,
    });
    Ok((ours, recorded))
}

#[tokio::test]
async fn every_provider_is_asked_for_what_node_asked_it_for() -> TestResult {
    let recorded = recorded()?;
    assert_eq!(recorded.cases.len(), 126);
    let der = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der = der.as_der()?;
    let key = RsaKeyPair::from_pkcs8(der.as_ref())?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
        STANDARD.encode(der.as_ref())
    );
    let sts = sign_ins_to_aws(&recorded.project).await?;
    let mut wrong = Vec::new();
    for case in &recorded.cases {
        let name = &case.name;
        let answers = case.answers.iter().map(|answer| {
            let kind = answer
                .headers
                .get("content-type")
                .cloned()
                .unwrap_or_default();
            Answer::new(answer.status, answer.body.clone()).with_header("content-type", kind)
        });
        let server = FakeServer::start(answers.collect()).await?;
        let dispatcher = dispatcher_asking(&server.base)?.with_aws(sts.clone());
        let config = case.config(&recorded, &pem)?;
        let outcome = dispatcher
            .dispatch(&config, &case.to, &case.message, case.is_call())
            .await;

        // What Azure is asked for once the call is answered is asked for elsewhere
        // (`azure_calls_pg.rs`), and a role is signed in to before anything is sent.
        let is_azure_call = case.is_call() && case.provider == "Azure Communication Services";
        let asked: Vec<&Value> = case
            .asked
            .iter()
            .filter(|asked| asked.get("role").is_none())
            .take(if is_azure_call { 1 } else { usize::MAX })
            .collect();
        let requests = server.requests();
        if requests.len() != asked.len() {
            wrong.push(format!(
                "{name}: asked {} times, Node {}: {outcome:?}",
                requests.len(),
                asked.len()
            ));
            continue;
        }
        for (request, asked) in requests.iter().zip(asked) {
            let (ours, mut recorded) = as_recorded(request, asked, case, &key)?;
            // The key pressed on a call through a SIP gateway answers the page here, so the call
            // asks for it too.
            if let ("sip call", Some(prompt)) = (name.as_str(), &case.prompt) {
                recorded["body"]["message"] = json!(format!("{} {}", case.message, prompt.say));
            }
            // Node had Sinch bring the key to "true", which is no address: none ever came.
            if let Some(prompt) = &case.prompt {
                if let Some(address) = recorded.pointer_mut("/body/customCallout/pie") {
                    assert_eq!(*address, "true");
                    *address = json!(prompt.url);
                }
            }
            if ours != recorded {
                wrong.push(format!("{name}:\n  ours {ours}\n  Node {recorded}"));
            }
        }
        match (&outcome, &case.result.error) {
            (Ok(taken), None) => {
                if taken.external_id != case.result.id {
                    wrong.push(format!(
                        "{name}: {:?} for {:?}",
                        taken.external_id, case.result.id
                    ));
                }
                let sender = config.sender_for_log(&case.to, case.is_call());
                if sender != case.result.from {
                    wrong.push(format!(
                        "{name}: from {sender:?} for {:?}",
                        case.result.from
                    ));
                }
            }
            (Err(error), Some(sentence)) => {
                let otherwise = SAID_OTHERWISE.iter().find(|(said, _)| said == name);
                let sentence = otherwise.map_or(sentence.as_str(), |(_, sentence)| sentence);
                if error.to_string() != sentence {
                    wrong.push(format!("{name}:\n  ours {error}\n  Node {sentence}"));
                }
            }
            _ => wrong.push(format!("{name}: {outcome:?} for {:?}", case.result.error)),
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
    Ok(())
}

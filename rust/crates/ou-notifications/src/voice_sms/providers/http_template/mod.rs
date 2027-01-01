//! A gateway that is asked the way the settings say, down to its headers and its body, or as
//! SMSEagle's and Teltonika's want to be asked (Node `Providers/HttpTemplate/*`).

mod template;
mod token;

use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use ou_model_hooks::linear_pattern::{
    describe_pattern_problem_reason, linear_regexp, LinearRefusal,
};
use serde_json::{Map, Value};
use url::Url;

use self::template::{message_id, render, text_of, Escape};
use self::token::{Token, TokenSource};
use super::asker::{credential, header_value, Answer, Asker, Purpose, Question, Server};
use super::{missing, not_sent, taken, Message, Request};
use crate::voice_sms::provider_words::{refusal, scrubbed_provider_text, Refused};
use crate::voice_sms::{ProviderDispatchResult, ProviderSettings, TelephonyError};

const SMSEAGLE_SMS_PATH: &str = "/api/v2/messages/sms";
const SMSEAGLE_CALL_PATH: &str = "/api/v2/calls/tts";
const TELTONIKA_SMS_PATH: &str = "/api/messages/actions/send";
/// Where Teltonika's older firmware takes an SMS, with everything in the address.
const TELTONIKA_CGI_PATH: &str = "/cgi-bin/sms_send";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preset {
    Custom,
    SmsEagle,
    Teltonika,
    FarazSms,
}

/// A gateway, and the message it is to send.
struct Gateway<'a> {
    message: &'a Message<'a>,
    preset: Preset,
    username: String,
    password: String,
    auth_token: String,
}

/// Has the gateway send `message`.
pub(super) async fn send(
    asker: &Asker,
    message: &Message<'_>,
) -> Result<ProviderDispatchResult, TelephonyError> {
    let gateway = Gateway::of(message);
    let (method, request) = gateway.request()?;
    let ask = |token: Option<Token>| {
        let mut headers = request.headers.clone();
        if let Some(token) = token {
            headers.insert(token.header, token.value);
        }
        let question = Question {
            provider: gateway.label(),
            purpose: if message.is_call {
                Purpose::Call
            } else {
                Purpose::Sms
            },
            method: method.clone(),
            url: request.url.clone(),
            headers,
            body: request.body.clone(),
            server: gateway.server(),
            timeout: gateway.timeout(),
        };
        async move { asker.ask(&message.config.account(), question).await }
    };
    let Some(source) = TokenSource::of(&gateway)? else {
        return gateway.outcome(&ask(None).await?, None);
    };
    let mut token = source.token(asker, &gateway).await?;
    let mut answer = ask(Some(token.clone())).await?;
    if answer.status == StatusCode::UNAUTHORIZED {
        // The gateway takes the token no longer, whatever it said of its end.
        source.forget(&token);
        token = source.token(asker, &gateway).await?;
        answer = ask(Some(token.clone())).await?;
    }
    gateway.outcome(&answer, Some(&token.text))
}

impl<'a> Gateway<'a> {
    fn of(message: &'a Message<'a>) -> Self {
        let saved = &message.config.saved;
        let preset = saved.setting("preset").map(|preset| preset.to_lowercase());
        Self {
            message,
            preset: match preset.as_deref() {
                Some("smseagle") => Preset::SmsEagle,
                Some("teltonika") => Preset::Teltonika,
                Some("farazsms") => Preset::FarazSms,
                _ => Preset::Custom,
            },
            // The dashboard's form saves the first of each, the API may the second.
            username: saved
                .first_setting(&["authUsername", "username"])
                .unwrap_or_default(),
            password: saved
                .password("authPassword")
                .or_else(|| saved.password("password"))
                .unwrap_or_default(),
            auth_token: saved.password("authToken").unwrap_or_default(),
        }
    }

    fn saved(&self) -> &ProviderSettings {
        &self.message.config.saved
    }

    fn label(&self) -> &'static str {
        match self.preset {
            Preset::Custom => "HTTP Template",
            Preset::SmsEagle => "SMSEagle",
            Preset::Teltonika => "Teltonika",
            Preset::FarazSms => "Faraz SMS",
        }
    }

    fn refused(&self, why: &str) -> TelephonyError {
        missing(&format!("{}: {why}", self.label()))
    }

    /// `template` with its placeholders filled in.
    fn filled(
        &self,
        template: &str,
        values: &[(&str, impl AsRef<str>)],
        escape: Escape,
    ) -> Result<String, TelephonyError> {
        render(template, values, escape).map_err(|too_long| {
            self.refused(&format!("With its values, the request is {too_long}."))
        })
    }

    fn server(&self) -> Server<'_> {
        self.message.config.named_server()
    }

    fn timeout(&self) -> Duration {
        self.message.config.timeout()
    }

    fn has_user(&self) -> bool {
        !self.username.is_empty() && !self.password.is_empty()
    }

    /// What the placeholders of a template stand for.
    fn values(&self) -> Vec<(&'static str, String)> {
        let message = self.message;
        let config = message.config;
        let about = &config.about;
        let (project_id, project_name) = about.project.clone().unwrap_or_default();
        let links = about.links.clone();
        let (acknowledge, escalate, resolve) = links
            .map(|links| (links.acknowledge, links.escalate, links.resolve))
            .unwrap_or_default();
        let language = config.locale.clone().filter(|_| message.is_call);
        let callback = config.template_callback_url.clone();
        vec![
            ("to", message.to.to_owned()),
            (
                "toDigits",
                message.to.chars().filter(char::is_ascii_digit).collect(),
            ),
            ("message", message.text.to_owned()),
            ("from", message.setting("fromNumber").unwrap_or_default()),
            ("id", config.call_id.clone().unwrap_or_default()),
            ("language", language.unwrap_or_default()),
            ("isSensitive", about.is_sensitive.to_string()),
            ("projectId", project_id),
            ("projectName", project_name),
            ("acknowledgeUrl", acknowledge),
            ("escalateUrl", escalate),
            ("resolveUrl", resolve),
            ("statusCallbackUrl", callback.unwrap_or_default()),
            ("username", self.username.clone()),
            ("password", self.password.clone()),
            ("authToken", self.auth_token.clone()),
        ]
    }

    /// The request that sends the message, and its method (Node `buildHttpTemplateRequest`).
    fn request(&self) -> Result<(Method, Request), TelephonyError> {
        if self.preset == Preset::FarazSms {
            return self.farazsms_request();
        }
        let saved = self.saved();
        let address = self.address()?;
        let chosen = match saved.setting("method") {
            Some(name) => Some(
                method_named(&name)
                    .ok_or_else(|| self.refused("HTTP Method must be POST, GET, or PUT."))?,
            ),
            None => None,
        };
        let template = saved.written("bodyTemplate");
        let call_template = saved.written("callBodyTemplate");
        let is_cgi = self.preset == Preset::Teltonika
            && (address.contains(TELTONIKA_CGI_PATH)
                || (chosen == Some(Method::GET) && template.is_none() && call_template.is_none()));
        let usual = if is_cgi { Method::GET } else { Method::POST };
        let method = chosen.unwrap_or(usual);
        let template = call_template.filter(|_| self.message.is_call).or(template);

        let values = self.values();
        let mut headers = HeaderMap::from_iter(self.sign_in(is_cgi)?);
        self.add_own_headers(&mut headers, &values)?;
        let mut address = self.filled(&address, &values, Escape::Form)?;
        let mut body = None;
        if method != Method::GET {
            let content_type = saved.setting("contentType");
            let content_type = content_type.as_deref().unwrap_or("application/json");
            if !headers.contains_key(header::CONTENT_TYPE) {
                headers.insert(
                    header::CONTENT_TYPE,
                    header_value(self.label(), content_type)?,
                );
            }
            let escape = Escape::of_type(content_type);
            let template = template.as_deref().unwrap_or(self.usual_body(escape));
            body = Some(self.filled(template, &values, escape)?);
        } else if let Some(template) = template.filter(|_| !is_cgi) {
            let query = self.filled(&template, &values, Escape::Form)?;
            let query = query.strip_prefix('?').unwrap_or(&query);
            if !query.is_empty() {
                address.push(if address.contains('?') { '&' } else { '?' });
                address.push_str(query);
            }
        }
        let mut request = Request::to(&address, headers, body)?;
        if is_cgi {
            self.add_cgi_values(&mut request.url);
        }
        Ok((method, request))
    }

    /// Sends an SMS through the official Faraz SMS API.
    fn farazsms_request(&self) -> Result<(Method, Request), TelephonyError> {
        if self.message.is_call {
            return Err(self.refused("only SMS is supported."));
        }
        if self.auth_token.trim().is_empty() {
            return Err(self.refused("API Token is required."));
        }
        let address = self.saved().setting("url").unwrap_or_default();
        let endpoint = "https://api.farazsms.com/ws/v1/sms/simple";
        if !address.is_empty()
            && address.trim_end_matches('/') != "https://api.farazsms.com"
            && address != endpoint
        {
            return Err(self.refused(
                "Endpoint URL must be https://api.farazsms.com/ws/v1/sms/simple.",
            ));
        }
        let line = self.message.setting("fromNumber").unwrap_or_default();
        if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
            return Err(self.refused("From Number must be a numeric Faraz SMS line."));
        }
        let recipient = farazsms_recipient(self.message.to).ok_or_else(|| {
            self.refused("Recipient must be an Iranian mobile number (09XXXXXXXXX).")
        })?;
        let body = serde_json::json!({
            "text": self.message.text,
            "recipients": [recipient],
            "line_number": line,
            "number_format": "english",
        });
        let mut headers = super::super::asker::json_headers("Faraz SMS", None)?;
        headers.insert(
            HeaderName::from_static("api-key"),
            credential("Faraz SMS", &self.auth_token)?,
        );
        Ok((Method::POST, Request::to(endpoint, headers, Some(body.to_string()))?))
    }

    /// Where the message goes, with its placeholders (Node `resolveEndpointUrl`).
    fn address(&self) -> Result<String, TelephonyError> {
        let call_address = self.saved().setting("callUrl");
        let call_address = call_address.filter(|_| self.message.is_call);
        let is_for_calls = call_address.is_some();
        let Some(address) = call_address.or_else(|| self.saved().setting("url")) else {
            return Err(missing("HTTP Template: Endpoint URL is required."));
        };
        let Some(url) = http_url(&without_placeholders(&address)) else {
            return Err(missing(
                "HTTP Template: Endpoint URL must be a valid http:// or https:// URL.",
            ));
        };
        let has_no_path = url.path() == "/";
        let at = |path: &str| format!("{}{path}", address.trim_end_matches('/'));
        Ok(match self.preset {
            Preset::SmsEagle if is_for_calls => address,
            Preset::SmsEagle if self.message.is_call => {
                match address.strip_suffix(SMSEAGLE_SMS_PATH) {
                    Some(server) => format!("{server}{SMSEAGLE_CALL_PATH}"),
                    None if has_no_path => at(SMSEAGLE_CALL_PATH),
                    None => address,
                }
            }
            Preset::SmsEagle if has_no_path => at(SMSEAGLE_SMS_PATH),
            Preset::Teltonika if has_no_path => at(TELTONIKA_SMS_PATH),
            _ => address,
        })
    }

    /// The header the gateway is signed in to with.
    fn sign_in(&self, is_cgi: bool) -> Result<Option<(HeaderName, HeaderValue)>, TelephonyError> {
        let saved = self.saved();
        let has_token = !self.auth_token.is_empty();
        let own_header = saved.setting("authHeaderName");
        let chosen = saved.setting("authType");
        let fetches_token = saved
            .setting("tokenAuthMode")
            .is_some_and(|mode| mode != "none");
        let kind = match chosen.as_deref() {
            Some(kind) => kind,
            // The user and the password are for where the token comes from.
            None if fetches_token || is_cgi => "None",
            None if has_token => match own_header {
                None if self.preset != Preset::SmsEagle => "Bearer",
                _ => "CustomHeader",
            },
            None if self.has_user() => "Basic",
            None => "None",
        };
        match kind {
            "None" => Ok(None),
            "Bearer" if !has_token => {
                Err(self.refused("Bearer Token is required when Auth Type is Bearer."))
            }
            "Bearer" => {
                let value = format!("Bearer {}", self.auth_token);
                Ok(Some((
                    header::AUTHORIZATION,
                    credential(self.label(), &value)?,
                )))
            }
            "Basic" if !self.has_user() => {
                Err(self.refused("Username and Password are required when Auth Type is Basic."))
            }
            "Basic" => {
                let value = format!("Basic {}", basic(&self.username, &self.password));
                Ok(Some((
                    header::AUTHORIZATION,
                    credential(self.label(), &value)?,
                )))
            }
            "CustomHeader" => {
                let name = match own_header {
                    None if chosen.is_none() => Some("access-token".to_owned()),
                    name => name,
                };
                let Some(name) = name.filter(|_| has_token) else {
                    return Err(self.refused(
                        "Header Name and Token are required when Auth Type is CustomHeader.",
                    ));
                };
                let header = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                    self.refused(&format!("Invalid authentication header name \"{name}\"."))
                })?;
                Ok(Some((header, credential(self.label(), &self.auth_token)?)))
            }
            _ => Err(self.refused("Auth Type must be None, Bearer, Basic, or CustomHeader.")),
        }
    }

    /// Adds the headers the settings name, over any of the same name (Node `readCustomHeaders`).
    fn add_own_headers(
        &self,
        headers: &mut HeaderMap,
        values: &[(&str, String)],
    ) -> Result<(), TelephonyError> {
        for (name, value) in own_headers(self.saved())? {
            let header = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| {
                missing(&format!(
                    "HTTP Template: Invalid custom header name \"{name}\"."
                ))
            })?;
            if value.is_null() {
                continue;
            }
            // What an incident is called must not start another header.
            let value = self.filled(&text_of(&value), values, Escape::Raw)?;
            let value = value
                .split(['\r', '\n'])
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let mut value = header_value(self.label(), value.trim())?;
            value.set_sensitive(true);
            headers.insert(header, value);
        }
        Ok(())
    }

    /// The body of a gateway whose settings write none.
    fn usual_body(&self, escape: Escape) -> &'static str {
        match self.preset {
            Preset::SmsEagle => r#"{"to":["{{to}}"],"text":"{{message}}"}"#,
            Preset::Teltonika => r#"{"data":{"number":"{{to}}","message":"{{message}}"}}"#,
            Preset::FarazSms => r#"{"text":"{{message}}","recipients":["{{to}}"],"line_number":"{{from}}","number_format":"english"}"#,
            Preset::Custom => match escape {
                Escape::Form => "to={{to}}&message={{message}}&from={{from}}&id={{id}}",
                Escape::Raw => "{{message}}",
                Escape::Json | Escape::Xml => {
                    r#"{"to":"{{to}}","message":"{{message}}","from":"{{from}}","id":"{{id}}"}"#
                }
            },
        }
    }

    /// Adds what Teltonika's older firmware wants in the address, unless it is there.
    fn add_cgi_values(&self, url: &mut Url) {
        let given: Vec<String> = url
            .query_pairs()
            .map(|(name, _)| name.into_owned())
            .collect();
        let wanted = [
            ("username", self.username.as_str()),
            ("password", &self.password),
            ("number", self.message.to),
            ("text", self.message.text),
        ];
        url.query_pairs_mut().extend_pairs(
            wanted.into_iter().filter(|(name, value)| {
                !value.is_empty() && !given.iter().any(|given| given == name)
            }),
        );
    }

    /// What became of the message, by the gateway's `answer`. What a server of somebody's own
    /// answers is for this server's log alone.
    fn outcome(
        &self,
        answer: &Answer,
        token: Option<&str>,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let config = self.message.config;
        let sign_in = self
            .has_user()
            .then(|| basic(&self.username, &self.password));
        let mut secrets = config.secrets();
        secrets.extend(sign_in.as_deref());
        secrets.extend(token);
        if !answer.status.is_success() {
            let refused = Refused {
                kind: config.kind,
                name: self.label(),
                asked: &answer.asked,
                secrets,
            };
            let words = refusal(&refused, answer.status, &answer.text);
            return Err(not_sent(config, answer.status, words));
        }
        if self.preset == Preset::FarazSms {
            let parsed: Value = serde_json::from_str(&answer.text).unwrap_or_default();
            let state = parsed
                .get("data")
                .and_then(|data| data.get("status"))
                .and_then(Value::as_str);
            if parsed.get("status").and_then(Value::as_str) != Some("success")
                || matches!(state, Some("insufficient-balance" | "cancelled" | "rejected"))
            {
                let words = "Faraz SMS did not accept the message. Check the API key, sender line, and account balance.".to_owned();
                return Err(not_sent(config, answer.status, words));
            }
        }
        if let Some(pattern) = self.saved().setting("successBodyPattern") {
            if !reads_as_sent(&pattern, &answer.text)? {
                tracing::warn!(
                    provider = self.label(),
                    answer = %scrubbed_provider_text(&answer.text, &secrets),
                    "a gateway's answer does not match the pattern of one that sent the message"
                );
                let words = format!(
                    "{} response did not match expected success pattern.",
                    self.label()
                );
                return Err(not_sent(config, answer.status, words));
            }
        }
        let path = self.saved().setting("responseIdJsonPath");
        let path = path.as_deref().or(match self.preset {
            Preset::Custom => None,
            Preset::SmsEagle => Some("0.id"),
            Preset::Teltonika => Some("data.sms_id"),
            Preset::FarazSms => Some("data.id"),
        });
        Ok(taken(config, answer.status, message_id(&answer.text, path)))
    }
}

/// The user and the password as a `Basic` sign-in writes them.
fn basic(username: &str, password: &str) -> String {
    STANDARD.encode(format!("{username}:{password}"))
}

fn method_named(name: &str) -> Option<Method> {
    match name.to_uppercase().as_str() {
        "POST" => Some(Method::POST),
        "GET" => Some(Method::GET),
        "PUT" => Some(Method::PUT),
        _ => None,
    }
}

fn http_url(address: &str) -> Option<Url> {
    Url::parse(address)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
}

/// `address` with a word where each placeholder is, to see whether it can be an address.
fn without_placeholders(address: &str) -> String {
    let mut filled = String::with_capacity(address.len());
    let mut rest = address;
    while let Some((before, after)) = rest.split_once("{{") {
        filled.push_str(before);
        let (inside, end) = after.split_at(after.find('}').unwrap_or(after.len()));
        match end.strip_prefix("}}") {
            Some(end) if !inside.is_empty() => {
                filled.push_str("val");
                rest = end;
            }
            _ => {
                filled.push_str("{{");
                filled.push_str(inside);
                rest = end;
            }
        }
    }
    filled.push_str(rest);
    filled
}

/// The headers the settings name: an object, or the text of one.
fn own_headers(saved: &ProviderSettings) -> Result<Map<String, Value>, TelephonyError> {
    let Some(own) = saved
        .saved("customHeaders")
        .filter(|own| ou_config::js::truthy(own))
    else {
        return Ok(Map::new());
    };
    let own = match own.as_str().map(str::trim) {
        Some("") => return Ok(Map::new()),
        Some(text) => serde_json::from_str(text)
            .map_err(|_| missing("HTTP Template: Custom Headers must be a valid JSON object."))?,
        None => own.clone(),
    };
    match own {
        Value::Object(own) => Ok(own),
        _ => Err(missing(
            "HTTP Template: Custom Headers must be a key-value map.",
        )),
    }
}

/// Whether a gateway's `answer` is one that sent the message, by the settings' `pattern`.
fn reads_as_sent(pattern: &str, answer: &str) -> Result<bool, TelephonyError> {
    let expression = linear_regexp(pattern, "").map_err(|refusal| {
        let why = match refusal {
            LinearRefusal::Syntax(reason) => {
                format!("Invalid regular expression: /{pattern}/: {reason}")
            }
            LinearRefusal::Problem(reason) => {
                format!("this pattern {}", describe_pattern_problem_reason(reason))
            }
        };
        missing(&format!(
            "HTTP Template: Invalid successBodyPattern regular expression ({why})."
        ))
    })?;
    Ok(expression.test(answer))
}

/// An Iranian mobile number in the local format Faraz SMS expects.
fn farazsms_recipient(to: &str) -> Option<String> {
    let compact: String = to
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '(' | ')'))
        .collect();
    let local = if let Some(rest) = compact
        .strip_prefix("+98")
        .or_else(|| compact.strip_prefix("0098"))
        .or_else(|| compact.strip_prefix("98"))
    {
        format!("0{rest}")
    } else {
        compact
    };
    (local.len() == 11
        && local.starts_with("09")
        && local.bytes().all(|b| b.is_ascii_digit()))
    .then_some(local)
}

#[cfg(test)]
mod farazsms_tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::voice_sms::TelephonyProviderKind;
    use crate::voice_sms::{AlternativeProviderConfig, ProviderOwner};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn config(line: &str, key: &str, url: &str) -> Result<AlternativeProviderConfig, &'static str> {
        let settings = json!({"preset": "FarazSms", "url": url, "fromNumber": line});
        let secrets = json!({"authToken": key});
        let saved = ProviderSettings::new(
            settings.as_object().cloned().unwrap_or_default(),
            secrets.as_object().cloned().unwrap_or_default(),
        );
        AlternativeProviderConfig::from_saved(
            TelephonyProviderKind::HttpTemplate,
            ProviderOwner::Server,
            saved,
        )
        .ok_or("missing configuration")
    }

    #[test]
    fn builds_a_farazsms_request() -> TestResult {
        let config = config("3000505", "test-key", "https://api.farazsms.com")?;
        let text = "Service \"down\"";
        let message = Message::new(&config, "+989120000000", text, text, false);
        let (method, request) = Gateway::of(&message).request()?;
        assert_eq!(method, Method::POST);
        assert_eq!(
            request.url.as_str(),
            "https://api.farazsms.com/ws/v1/sms/simple"
        );
        assert_eq!(request.headers.get("Api-Key").ok_or("missing key")?, "test-key");
        let body: Value = serde_json::from_str(request.body.as_deref().ok_or("missing body")?)?;
        assert_eq!(
            body,
            json!({
                "text": text,
                "recipients": ["09120000000"],
                "line_number": "3000505",
                "number_format": "english"
            })
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_farazsms_requests() -> TestResult {
        let url = "https://api.farazsms.com/ws/v1/sms/simple";
        for (line, key, address, to, call) in [
            ("", "test-key", url, "09120000000", false),
            ("3000505", "", url, "09120000000", false),
            ("3000505", "test-key", "https://example.com", "09120000000", false),
            ("3000505", "test-key", url, "+14155550100", false),
            ("3000505", "test-key", url, "09120000000", true),
        ] {
            let config = config(line, key, address)?;
            let message = Message::new(&config, to, "alert", "alert", call);
            assert!(Gateway::of(&message).request().is_err());
        }
        for number in ["09120000000", "+98 912 000 0000", "00989120000000", "989120000000"] {
            assert_eq!(farazsms_recipient(number).as_deref(), Some("09120000000"));
        }
        Ok(())
    }

    #[test]
    fn reads_farazsms_responses() -> TestResult {
        let config = config("3000505", "test-key", "https://api.farazsms.com")?;
        let message = Message::new(&config, "09120000000", "alert", "alert", false);
        let gateway = Gateway::of(&message);
        let answer = |status, text: &str| -> Result<Answer, url::ParseError> {
            Ok(Answer {
                asked: Url::parse("https://api.farazsms.com/ws/v1/sms/simple")?,
                status,
                text: text.to_owned(),
            })
        };
        assert!(gateway
            .outcome(
                &answer(
                    StatusCode::OK,
                    r#"{"status":"success","message":"","data":{"id":1,"status":"in-queue"}}"#
                )?,
                None
            )
            .is_ok());
        for (status, text) in [
            (StatusCode::OK, r#"{"status":"error","message":"failed"}"#),
            (
                StatusCode::OK,
                r#"{"status":"success","data":{"id":1,"status":"insufficient-balance"}}"#
            ),
            (StatusCode::OK, "not json"),
            (StatusCode::UNAUTHORIZED, r#"{"status":"error"}"#),
        ] {
            assert!(gateway.outcome(&answer(status, text)?, None).is_err());
        }
        Ok(())
    }
}

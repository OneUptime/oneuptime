//! The Send Email step (`Email.ts`): an email through the mail server the step names, to
//! everybody its To names.

use std::collections::BTreeMap;
use std::time::Duration;

use ou_config::js;
use ou_http_kit::SsrfPolicy;
use ou_notifications::email::{
    EmailMessage, MailTransport, SmtpAuth, SmtpRetries, SmtpTimeouts, SmtpTlsMode, SmtpTransport,
};
use ou_notifications::email_address_list::parse_address_list;
use ou_sandbox::DnsLookup;
use serde_json::{json, Map, Value};

use crate::approval_cards::fit_text_to_length;
use crate::live_integration::{optional_str, required_str};
use crate::types::WorkflowError;

/// How long the mail server may take to connect, to greet, and to answer.
const SMTP_TIME: Duration = Duration::from_secs(15);
/// How much is said of what could not be read as an address.
const MAX_UNREAD_CHARS: usize = 500;

/// What a Send Email step sends with.
pub(crate) struct EmailSender<'a> {
    /// The mail servers a step may name.
    pub(crate) policy: &'a SsrfPolicy,
    pub(crate) dns_lookup: &'a dyn DnsLookup,
    /// What sends the email of a step that names no mail server.
    pub(crate) default_transport: Option<&'a dyn MailTransport>,
}

impl EmailSender<'_> {
    /// Sends the email of a step with `args`, and says in `logs` who did not get it.
    pub(crate) async fn send(
        &self,
        args: &Map<String, Value>,
        logs: &mut Vec<String>,
    ) -> Result<Value, WorkflowError> {
        let to = required_str(args, &["to", "toEmail"])?;
        let from = required_str(args, &["from", "fromEmail"])?;
        for part in unread_addresses("To", &to)? {
            logs.push(format!(
                "{part} in To could not be read as an email address, so nothing was sent to it."
            ));
        }
        unread_addresses("From", &from)?;
        let message = EmailMessage {
            to,
            cc: Vec::new(),
            from_email: from,
            from_name: optional_str(args, &["from-name", "fromName"]),
            reply_to: optional_str(args, &["reply-to", "replyTo"]),
            subject: optional_str(args, &["subject"]).unwrap_or_default(),
            // The Builder saves the body under `email-body`; workflows written by hand may
            // have it under another name.
            html: optional_str(args, &["email-body", "body", "html", "text"]).unwrap_or_default(),
            text: None,
            inline_images: Vec::new(),
            attachments: Vec::new(),
            headers: BTreeMap::new(),
            idempotency_key: None,
        };

        if let Some(host) = optional_str(args, &["smtp-host", "smtpHost"]) {
            // An IPv6 address is usually written in brackets next to a port.
            let host = host.trim_start_matches('[').trim_end_matches(']');
            let transport = self.mail_server(host.to_owned(), args).await?;
            let sent = transport
                .deliver(&message)
                .await
                .map_err(|e| WorkflowError::ServiceUnavailable(format!("SMTP send failed: {e}")))?;
            logs.push("Email sent.".to_owned());
            for (address, reply) in &sent.refused {
                logs.push(format!(
                    "The mail server refused {address}, so nothing was sent to it: {reply}"
                ));
            }
            return Ok(sent_answer(transport.provider_name(), sent.message_id));
        }

        let Some(transport) = self.default_transport else {
            return Err(WorkflowError::BadData(
                "smtp-host is required when no global mail transport is configured".to_owned(),
            ));
        };
        let message_id = transport
            .send_mail(&message)
            .await
            .map_err(|e| WorkflowError::ServiceUnavailable(format!("Email send failed: {e}")))?;
        logs.push("Email sent.".to_owned());
        Ok(sent_answer(transport.provider_name(), message_id))
    }

    /// The mail server at `host`, with the port and the login the step gives.
    async fn mail_server(
        &self,
        host: String,
        args: &Map<String, Value>,
    ) -> Result<SmtpTransport, WorkflowError> {
        let port = smtp_port(args)?;
        let addresses = self.dns_lookup.lookup(&host, port).await.map_err(|e| {
            WorkflowError::ServiceUnavailable(format!("SMTP DNS lookup failed: {e}"))
        })?;
        if addresses.is_empty() {
            return Err(WorkflowError::ServiceUnavailable(format!(
                "No IP addresses resolved for SMTP host '{host}'"
            )));
        }
        let probe_host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        self.policy
            .validate_url_and_ips(&format!("https://{probe_host}:{port}/"), &addresses)
            .map_err(|e| {
                WorkflowError::BadData(format!("SMTP host blocked by SSRF policy: {e}"))
            })?;
        // TLS from the start only when the step asks for it; else STARTTLS when the server
        // offers it, as Node does it.
        let is_secure = match args.get("secure") {
            Some(Value::Bool(secure)) => *secure,
            Some(Value::String(secure)) => secure.trim().eq_ignore_ascii_case("true"),
            Some(Value::Number(secure)) => secure.as_i64() == Some(1),
            _ => false,
        };
        let auth = match (
            optional_str(args, &["smtp-username", "smtpUsername"]),
            optional_str(args, &["smtp-password", "smtpPassword"]),
        ) {
            (Some(username), Some(password)) => SmtpAuth::Plain { username, password },
            (None, None) => SmtpAuth::None,
            _ => {
                return Err(WorkflowError::BadData(
                    "SMTP Username and SMTP Password must both be provided together.".to_owned(),
                ));
            }
        };
        Ok(SmtpTransport {
            host,
            port,
            pinned_addresses: addresses,
            tls_mode: if is_secure {
                SmtpTlsMode::ImplicitTls
            } else {
                SmtpTlsMode::None
            },
            auth,
            ehlo_domain: "localhost".to_owned(),
            oauth_service: None,
            timeouts: SmtpTimeouts {
                connection: SMTP_TIME,
                greeting: SMTP_TIME,
                socket: SMTP_TIME,
            },
            retries: SmtpRetries {
                attempts: 1,
                base_delay: Duration::from_millis(100),
            },
        })
    }
}

fn sent_answer(provider: &str, message_id: Option<String>) -> Value {
    json!({ "delivered": true, "provider": provider, "messageId": message_id })
}

/// The port the step names, a number or a text that begins with one.
fn smtp_port(args: &Map<String, Value>) -> Result<u16, WorkflowError> {
    let port = match args.get("smtp-port").or_else(|| args.get("smtpPort")) {
        Some(Value::Number(port)) => port.as_f64(),
        Some(Value::String(port)) => js::parse_int_i64(port).map(|port| port as f64),
        _ => None,
    };
    let Some(port) = port.filter(|port| *port != 0.0) else {
        return Err(WorkflowError::BadData("SMTP Port not found".to_owned()));
    };
    if port.fract() != 0.0 || !(1.0..=f64::from(u16::MAX)).contains(&port) {
        return Err(WorkflowError::BadData(format!("Invalid smtp-port: {port}")));
    }
    Ok(port as u16)
}

/// The parts of `text`, the setting `field` of the step, that hold no address, each in quotes.
/// A text in which there is no address at all is refused.
fn unread_addresses(field: &str, text: &str) -> Result<Vec<String>, WorkflowError> {
    let entries = parse_address_list(text);
    let (unread, addresses): (Vec<_>, Vec<_>) = entries
        .iter()
        .flat_map(|entry| match &entry.group {
            Some(members) => members.as_slice(),
            None => std::slice::from_ref(entry),
        })
        .partition(|entry| entry.address.is_empty());
    let quoted = |part: &str| format!("\"{}\"", fit_text_to_length(part, MAX_UNREAD_CHARS));
    let unread: Vec<String> = unread.iter().map(|entry| quoted(&entry.name)).collect();
    if addresses.is_empty() {
        let unread = if unread.is_empty() {
            quoted(text)
        } else {
            unread.join(", ")
        };
        return Err(WorkflowError::BadData(format!(
            "{field} names no email address: {unread} could not be read as one."
        )));
    }
    Ok(unread)
}

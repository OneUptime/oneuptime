//! The Send Email step (`Email.ts`): an email through the mail server the step names, to
//! everybody its To names.

use std::collections::BTreeMap;
use std::time::Duration;

use ou_config::js;
use ou_http_kit::SsrfPolicy;
use ou_markdown::{fit_text_to_length, TRUNCATED_NAME_NOTE};
use ou_notifications::email::{
    EmailMessage, MailTransport, SmtpAuth, SmtpRetries, SmtpTimeouts, SmtpTlsMode, SmtpTransport,
};
use ou_notifications::email_address_list::parse_address_list;
use ou_notifications::smtp_egress::SMTP_SERVER_LABEL;
use ou_sandbox::DnsLookup;
use serde_json::{json, Map, Value};

use crate::egress_target::allowed_server_addresses;
use crate::live_integration::optional_str;
use crate::message_settings::required_setting;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

/// How long the mail server may take to connect, to greet, and to answer.
const SMTP_TIME: Duration = Duration::from_secs(15);
/// How much is said of what could not be read as an address.
const MAX_UNREAD_CHARS: usize = 500;

/// The settings of a Send Email step.
pub(crate) struct EmailSettings {
    to: String,
    from: String,
    from_name: Option<String>,
    reply_to: Option<String>,
    subject: String,
    html: String,
    /// The mail server it names; none when something else is to send its email.
    server: Option<MailServer>,
}

/// A mail server, and the login for it.
struct MailServer {
    host: String,
    port: u16,
    is_secure: bool,
    username: Option<String>,
    password: Option<String>,
}

impl EmailSettings {
    /// The settings in `args`, or what is wrong with the first that cannot work.
    pub(crate) fn read(
        args: &Map<String, Value>,
        needs_mail_server: bool,
    ) -> Result<Self, WorkflowError> {
        let required = |keys: &[&str], name| required_setting(args, keys, name, "Send Email");
        let to = required(&["to", "toEmail"], "To Email")?;
        let from = required(&["from", "fromEmail"], "From Email")?;
        let host = ["smtp-host", "smtpHost"];
        let server = if needs_mail_server || optional_str(args, &host).is_some() {
            Some(MailServer::read(required(&host, "SMTP HOST")?, args)?)
        } else {
            None
        };
        Ok(Self {
            to,
            from,
            from_name: optional_str(args, &["from-name", "fromName"]),
            reply_to: optional_str(args, &["reply-to", "replyTo"]),
            subject: optional_str(args, &["subject"]).unwrap_or_default(),
            // The Builder saves the body under `email-body`; workflows written by hand may
            // have it under another name.
            html: optional_str(args, &["email-body", "body", "html", "text"]).unwrap_or_default(),
            server,
        })
    }
}

impl MailServer {
    /// The mail server at `host`, with the port and the login in `args`.
    fn read(host: String, args: &Map<String, Value>) -> Result<Self, WorkflowError> {
        // TLS from the start only when the step asks for it; else STARTTLS when the server
        // offers it, as Node does it.
        let is_secure = match args.get("secure") {
            Some(Value::Bool(secure)) => *secure,
            Some(Value::String(secure)) => secure.trim().eq_ignore_ascii_case("true"),
            Some(Value::Number(secure)) => secure.as_i64() == Some(1),
            _ => false,
        };
        Ok(Self {
            // An IPv6 address is usually written in brackets next to a port.
            host: host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned(),
            port: smtp_port(args)?,
            is_secure,
            username: optional_str(args, &["smtp-username", "smtpUsername"]),
            password: optional_str(args, &["smtp-password", "smtpPassword"]),
        })
    }
}

/// What a Send Email step sends with.
pub(crate) struct EmailSender<'a> {
    /// The mail servers a step may name.
    pub(crate) policy: &'a SsrfPolicy,
    pub(crate) dns_lookup: &'a dyn DnsLookup,
    /// What sends the email of a step that names no mail server.
    pub(crate) default_transport: Option<&'a dyn MailTransport>,
}

impl EmailSender<'_> {
    /// Sends a step's `email`, and says in `logs` who did not get it.
    pub(crate) async fn send(
        &self,
        email: &EmailSettings,
        logs: &mut StepLog,
    ) -> Result<Value, WorkflowError> {
        for part in unread_addresses("To", &email.to)? {
            logs.push(format!(
                "{part} in To could not be read as an email address, so nothing was sent to it."
            ));
        }
        unread_addresses("From", &email.from)?;
        let message = EmailMessage {
            to: email.to.clone(),
            cc: Vec::new(),
            from_email: email.from.clone(),
            from_name: email.from_name.clone(),
            reply_to: email.reply_to.clone(),
            subject: email.subject.clone(),
            html: email.html.clone(),
            text: None,
            inline_images: Vec::new(),
            attachments: Vec::new(),
            headers: BTreeMap::new(),
            idempotency_key: None,
        };

        if let Some(server) = &email.server {
            let transport = self.transport_of(server).await?;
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
            return Err(WorkflowError::ServiceUnavailable(
                "No mail server is set up to send the email.".to_owned(),
            ));
        };
        let message_id = transport
            .send_mail(&message)
            .await
            .map_err(|e| WorkflowError::ServiceUnavailable(format!("Email send failed: {e}")))?;
        logs.push("Email sent.".to_owned());
        Ok(sent_answer(transport.provider_name(), message_id))
    }

    /// What sends through `server`, or why nothing may.
    async fn transport_of(&self, server: &MailServer) -> Result<SmtpTransport, WorkflowError> {
        let auth = match (&server.username, &server.password) {
            (Some(username), Some(password)) => SmtpAuth::Plain {
                username: username.clone(),
                password: password.clone(),
            },
            (None, None) => SmtpAuth::None,
            _ => {
                return Err(WorkflowError::BadData(
                    "SMTP Username and SMTP Password must both be provided together.".to_owned(),
                ));
            }
        };
        let addresses = allowed_server_addresses(
            SMTP_SERVER_LABEL,
            (&server.host, server.port),
            self.policy,
            self.dns_lookup,
        )
        .await
        .map_err(WorkflowError::BadData)?;
        Ok(SmtpTransport {
            host: server.host.clone(),
            port: server.port,
            pinned_addresses: addresses,
            tls_mode: if server.is_secure {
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
    let keys = ["smtp-port", "smtpPort"];
    let named = required_setting(args, &keys, "SMTP Port", "Send Email")?;
    js::parse_int_i64(&named)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            WorkflowError::BadData("SMTP Port must be a number between 1 and 65535.".to_owned())
        })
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
    let quoted = |part: &str| {
        let part = fit_text_to_length(part, MAX_UNREAD_CHARS, TRUNCATED_NAME_NOTE);
        format!("\"{part}\"")
    };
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

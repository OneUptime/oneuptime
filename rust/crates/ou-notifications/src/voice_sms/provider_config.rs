//! The settings one SMS or call goes out on, through a provider that is not Twilio.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::twiml_speech::prompt_timeout_seconds;
use super::{
    CallSentence, GatewayActionLinks, GatewayInLanguage, ProviderSettings, SpokenCall,
    TelephonyProviderKind, TwimlStep, TWILIO_CALLBACK_RETRY_FRAGMENT,
};
use crate::delivery_reports::with_provider_config;
use crate::installation_brand::InstallationBrand;
use crate::router::alt_callbacks::{alt_provider_status_callback_url, pressed_key_url};
use crate::smpp_snpp::{
    has_unsafe_tcp_host_char, SmppSettings, SnppSettings, DEFAULT_SMPP_PORT, DEFAULT_SNPP_PORT,
};

/// Structured DTMF keypad prompt configuration carried on an outbound call
/// across alternative voice providers (`A4-T3-16`: Plivo `<GetInput>`, Telnyx
/// `<Gather>`, Vonage NCCO `input`, Sinch `customCallout`/`pie`, Azure ACS
/// `:recognize`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlternativeCallGather {
    /// Expected number of DTMF digits (`1`).
    pub num_digits: u32,
    /// Seconds to wait before timing out (defaults to 5 when 0).
    pub timeout_seconds: u32,
    /// Optional webhook/callback URL invoked when digits are entered.
    #[serde(default)]
    pub action_url: Option<String>,
    /// Optional intro prompt spoken while listening for DTMF digits.
    #[serde(default)]
    pub intro_message: Option<String>,
    /// Optional fallback message spoken if no digits are pressed.
    #[serde(default)]
    pub no_input_message: Option<String>,
}

impl AlternativeCallGather {
    /// The question with the installation's name in what it says.
    pub(crate) fn in_the_name_of(mut self, brand: &InstallationBrand) -> Self {
        let said = [&mut self.intro_message, &mut self.no_input_message];
        for said in said.into_iter().flatten() {
            *said = brand.text(said).into_owned();
        }
        self
    }

    /// The question a call that says `steps` asks, when it waits for a key.
    pub fn of(steps: &[TwimlStep]) -> Option<Self> {
        steps.iter().find_map(|step| match step {
            TwimlStep::Gather {
                action_url,
                num_digits,
                timeout_seconds,
                intro_message,
                no_input_message,
            } if *num_digits > 0 => Some(Self {
                num_digits: *num_digits,
                timeout_seconds: *timeout_seconds,
                action_url: (!action_url.trim().is_empty()).then(|| action_url.clone()),
                intro_message: (!intro_message.trim().is_empty()).then(|| intro_message.clone()),
                no_input_message: no_input_message.clone(),
            }),
            // These providers read out one text, so the question comes behind all that is said.
            TwimlStep::SayAndAsk {
                sentences,
                question,
                action_url,
                timeout_seconds,
                no_input_message,
            } => {
                let said = CallSentence::in_one_text(sentences);
                Some(Self {
                    num_digits: 1,
                    timeout_seconds: *timeout_seconds,
                    action_url: (!action_url.trim().is_empty()).then(|| action_url.clone()),
                    intro_message: Some(format!("{said} {question}")),
                    no_input_message: Some(no_input_message.clone()),
                })
            }
            _ => None,
        })
    }

    /// The same question behind what the call already `said`, which its own words may begin with.
    pub(super) fn after(&self, said: &str) -> Self {
        let filled = |text: &Option<String>| {
            let text = text.as_deref().map(str::trim)?;
            (!text.is_empty()).then(|| text.to_owned())
        };
        let intro = filled(&self.intro_message).unwrap_or_default();
        let rest = intro
            .strip_prefix(said.trim())
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
            .unwrap_or(&intro);
        Self {
            action_url: filled(&self.action_url),
            intro_message: filled(&Some(rest.to_owned())),
            no_input_message: filled(&self.no_input_message),
            ..*self
        }
    }

    /// How long the call listens for a key.
    pub(super) fn wait_seconds(&self) -> u32 {
        prompt_timeout_seconds(self.timeout_seconds)
    }
}

/// Whose settings a message goes out on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProviderOwner {
    /// The installation's own.
    #[default]
    Server,
    /// A project's, which must not get what is the installation's: its sign-in to AWS, say.
    Project {
        project_id: String,
        /// Nothing when they are tried before they are saved.
        config_id: Option<String>,
    },
}

/// What an SMS or a call is about, for a gateway that is told.
#[derive(Debug, Clone, Default)]
pub struct MessageAbout {
    /// The project's ID and its name.
    pub project: Option<(String, String)>,
    /// Whether it says something no log is to keep, such as a code to sign in with.
    pub is_sensitive: bool,
    /// The pages that acknowledge, escalate and resolve it.
    pub links: Option<GatewayActionLinks>,
    /// What a call says in the language of the person it calls, when that is not English.
    pub in_language: Option<GatewayInLanguage>,
}

/// One SMS or call, for the settings to be made ready for it
/// ([`AlternativeProviderConfig::for_message`]).
#[derive(Debug, Clone, Default)]
pub struct OutgoingMessage<'a> {
    pub is_call: bool,
    /// Where this installation is reached from outside.
    pub public_url: &'a str,
    /// The message's log, and the token that lets in the reports about it.
    pub log: Option<(String, &'a str)>,
    pub about: MessageAbout,
    /// What a call says, step by step, and in which language.
    pub steps: &'a [TwimlStep],
    pub language: &'a str,
    /// What it says when it cannot be said in that language.
    pub otherwise: Option<&'a SpokenCall>,
    /// Whether the provider of a call is to say if voicemail answered it, which it may charge for.
    pub detects_voicemail: bool,
}

/// What a call says in English when it cannot be said in its own language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InEnglish {
    pub said: String,
    /// The question it asks after that.
    pub question: Option<AlternativeCallGather>,
}

/// Configuration for dispatching through any alternative telephony provider.
#[derive(Clone)]
pub struct AlternativeProviderConfig {
    /// Selected provider kind.
    pub kind: TelephonyProviderKind,
    /// Whose settings these are.
    pub owner: ProviderOwner,
    /// All that was saved, as the providers with an API of their own and the HTTP template
    /// read it (`providers`). The other fields are for those a configuration names the server of.
    pub saved: ProviderSettings,
    /// That server (`https://gateway.example.com`, `smpp://host:2775`, `snpp://host:444`).
    pub base_url: String,
    /// What signs in there: a gateway's secret, an SMPP system ID or an SNPP login.
    pub api_key: String,
    /// The password that goes with it.
    pub api_secret: Option<String>,
    /// Sender number or identifier (`from`).
    pub from: String,
    /// Optional public status callback URL (for delivery/hangup/event callbacks).
    pub status_callback_url: Option<String>,
    /// The address for reports a template may name. None is waited for: nothing says that the
    /// gateway reports, or how.
    pub template_callback_url: Option<String>,
    /// Optional answer XML URL (Plivo outbound calls).
    pub answer_url: Option<String>,
    /// The language a call speaks, when it is not English.
    pub locale: Option<String>,
    /// Whether binary/text TCP transports (SMPP / SNPP) use TLS.
    pub use_tls: bool,
    /// The message's log, which reports name it by (`#14454` Finding 2).
    pub call_id: Option<String>,
    /// Optional structured DTMF keypad gather settings (`A4-T3-16`).
    pub dtmf_gather: Option<AlternativeCallGather>,
    /// The call in English, for OneUptime's own gateway, which may have no voice for `locale`.
    pub in_english: Option<InEnglish>,
    /// Whether Telnyx, Vonage and Plivo report if voicemail answered the call.
    pub detects_voicemail: bool,
    /// Optional per-project SIP PBX override (`{ pbxHost, pbxPort, transport, domain, username, password, fromNumber }`).
    pub sip_override: Option<Value>,
    /// How long, in milliseconds, a server the settings name is waited for.
    pub timeout_ms: Option<u64>,
    /// Optional custom CA certificate PEM trusted for private gateway TLS connections.
    pub custom_ca_pem: Option<String>,
    /// Whether TLS certificate verification is enforced (default `true`; set `Some(false)` for self-signed private gateways).
    pub reject_unauthorized: Option<bool>,
    /// An SMPP account's settings beyond its server, credentials and sender (#15515).
    pub smpp: SmppSettings,
    /// An SNPP account's settings beyond its server and credentials (#15672).
    pub snpp: SnppSettings,
    /// What the webhooks the provider sends about these messages are checked with. No request to
    /// the provider is made with it.
    pub webhook_secret: Option<String>,
    pub about: MessageAbout,
}

impl Default for AlternativeProviderConfig {
    fn default() -> Self {
        Self {
            kind: TelephonyProviderKind::Twilio,
            owner: ProviderOwner::Server,
            saved: ProviderSettings::default(),
            base_url: String::new(),
            api_key: String::new(),
            api_secret: None,
            from: String::new(),
            status_callback_url: None,
            template_callback_url: None,
            answer_url: None,
            locale: None,
            use_tls: false,
            call_id: None,
            dtmf_gather: None,
            in_english: None,
            detects_voicemail: false,
            sip_override: None,
            timeout_ms: None,
            custom_ca_pem: None,
            reject_unauthorized: None,
            smpp: SmppSettings::default(),
            snpp: SnppSettings::default(),
            webhook_secret: None,
            about: MessageAbout::default(),
        }
    }
}

impl std::fmt::Debug for AlternativeProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlternativeProviderConfig")
            .field("kind", &self.kind)
            .field("owner", &self.owner)
            .field("saved", &self.saved)
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field(
                "api_secret",
                &self.api_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("from", &self.from)
            .field("locale", &self.locale)
            .field("use_tls", &self.use_tls)
            .field("call_id", &self.call_id)
            .field("has_status_callback", &self.status_callback_url.is_some())
            .field("detects_voicemail", &self.detects_voicemail)
            .field("has_sip_override", &self.sip_override.is_some())
            .field("timeout_ms", &self.timeout_ms)
            .field("has_custom_ca_pem", &self.custom_ca_pem.is_some())
            .field("reject_unauthorized", &self.reject_unauthorized)
            .field("smpp", &self.smpp)
            .field("snpp", &self.snpp)
            .field("has_webhook_secret", &self.webhook_secret.is_some())
            .finish_non_exhaustive()
    }
}

/// The byte a PDU field holds of `number`, as Node's encoder wrote it (`& 0xff`).
fn low_byte(number: f64) -> u8 {
    (number.trunc() as i64 & 0xff) as u8
}

/// A wait of a setting, in milliseconds. Below zero is no wait at all, as Node's timers took it.
fn milliseconds(saved: &ProviderSettings, name: &str) -> Option<u64> {
    saved.number(name).map(|ms| ms.max(0.0) as u64)
}

/// The address of the server a setting names with its host and its port. A port that is none is
/// written as 0, which the send refuses in Node's words.
fn server_address(saved: &ProviderSettings, scheme: &str, default_port: u16) -> String {
    let Some(host) = saved.setting("host") else {
        return String::new();
    };
    let port = match saved.number("port") {
        None => default_port,
        Some(port) if port.fract() == 0.0 && (1.0..=65_535.0).contains(&port) => port as u16,
        Some(_) => 0,
    };
    if !has_unsafe_tcp_host_char(&host) && host.contains(':') && !host.starts_with('[') {
        format!("{scheme}://[{host}]:{port}")
    } else {
        format!("{scheme}://{host}:{port}")
    }
}

fn smpp_settings(saved: &ProviderSettings) -> SmppSettings {
    let byte = |name: &str| saved.number(name).map(low_byte);
    SmppSettings {
        system_type: saved.setting("systemType").unwrap_or_default(),
        bind_mode: saved.setting("bindMode"),
        enquire_link_interval_ms: milliseconds(saved, "enquireLinkIntervalMs"),
        response_timeout_ms: milliseconds(saved, "responseTimeoutMs"),
        source_addr_ton: byte("sourceAddrTon"),
        source_addr_npi: byte("sourceAddrNpi"),
        dest_addr_ton: byte("destAddrTon"),
        dest_addr_npi: byte("destAddrNpi"),
    }
}

/// The telephone system a SIP gateway is to call through instead of its own.
fn sip_override(saved: &ProviderSettings, from: &str) -> Option<Value> {
    let host = saved.setting("sipPbxHost")?;
    let port = saved.number("sipPbxPort").filter(|port| *port > 0.0);
    let from = (!from.is_empty()).then(|| from.to_owned());
    let fields = [
        ("pbxHost", Some(Value::from(host))),
        ("pbxPort", port.map(|port| Value::from(port as u64))),
        ("transport", saved.setting("sipTransport").map(Value::from)),
        ("domain", saved.setting("sipDomain").map(Value::from)),
        ("username", saved.setting("sipUsername").map(Value::from)),
        ("password", saved.secret("sipPassword").map(Value::from)),
        ("fromNumber", from.map(Value::from)),
    ];
    Some(
        fields
            .into_iter()
            .filter_map(|(name, value)| Some((name, value?)))
            .collect(),
    )
}

impl AlternativeProviderConfig {
    /// What `owner` saved for a provider, read under the names the dashboard's form saves it
    /// with. Nothing for Twilio, which is asked otherwise.
    pub(crate) fn from_saved(
        kind: TelephonyProviderKind,
        owner: ProviderOwner,
        saved: ProviderSettings,
    ) -> Option<Self> {
        if kind == TelephonyProviderKind::Twilio {
            return None;
        }
        let timeout_ms = saved.number("timeoutMs").filter(|ms| *ms >= 1.0);
        let mut config = Self {
            kind,
            owner,
            from: saved.setting("fromNumber").unwrap_or_default(),
            custom_ca_pem: saved
                .secret("customCaPem")
                .or_else(|| saved.setting("customCaPem")),
            reject_unauthorized: saved.switch("rejectUnauthorized"),
            use_tls: saved.switch("useTls").unwrap_or(false),
            timeout_ms: timeout_ms.map(|ms| ms as u64),
            ..Self::default()
        };
        match kind {
            TelephonyProviderKind::Gateway => {
                config.base_url = saved.setting("url").unwrap_or_default();
                config.api_key = saved.password("secret").unwrap_or_default();
            }
            TelephonyProviderKind::SipVoiceGateway => {
                config.base_url = saved.setting("gatewayUrl").unwrap_or_default();
                config.api_key = saved
                    .first_secret(&["gatewaySecret", "sharedSecret"])
                    .unwrap_or_default();
                config.from = saved
                    .first_setting(&["fromNumber", "callerId"])
                    .unwrap_or_default();
                config.sip_override = sip_override(&saved, &config.from);
            }
            TelephonyProviderKind::Smpp => {
                config.base_url = server_address(&saved, "smpp", DEFAULT_SMPP_PORT);
                config.api_key = saved.setting("systemId").unwrap_or_default();
                config.api_secret = saved.password("password");
                // The API names the sender `sourceAddr`, the dashboard `fromNumber`.
                config.from = saved
                    .first_setting(&["sourceAddr", "fromNumber"])
                    .unwrap_or_default();
                config.smpp = smpp_settings(&saved);
            }
            TelephonyProviderKind::Snpp => {
                config.base_url = server_address(&saved, "snpp", DEFAULT_SNPP_PORT);
                config.api_key = saved.setting("loginId").unwrap_or_default();
                config.api_secret = saved.password("password");
                config.snpp = SnppSettings {
                    use_multi_line_data: saved.switch("useMultiLineData").unwrap_or(false),
                    timeout_ms: milliseconds(&saved, "timeoutMs"),
                };
            }
            // The module of each of the others reads what is saved for it (`providers`).
            _ => {}
        }
        config.webhook_secret = saved.webhook_secret(kind);
        config.saved = saved;
        Some(config)
    }

    /// Whether they are a project's own.
    pub fn is_projects(&self) -> bool {
        self.owner != ProviderOwner::Server
    }

    /// These settings for `message`: where its reports go, what it is about, and what it asks.
    #[must_use]
    pub fn for_message(mut self, message: OutgoingMessage<'_>) -> Self {
        let base = message.public_url.trim_end_matches('/');
        let is_call = message.is_call;
        let is_projects = self.is_projects();
        let marked = |url: String| with_provider_config(&url, is_projects);
        let (log_id, token) = message
            .log
            .unwrap_or_else(|| (Uuid::new_v4().to_string(), ""));
        let hears_back = !token.is_empty() && !base.is_empty();
        // A gateway is given an address for its reports once its settings say that it sends them.
        let reports = self.kind != TelephonyProviderKind::Gateway
            || self.saved.switch("enableStatusCallback") == Some(true);
        if hears_back {
            self.status_callback_url =
                alt_provider_status_callback_url(base, self.kind, &log_id, token, is_call)
                    .filter(|_| reports)
                    .map(marked);
            self.template_callback_url = Some(marked(format!(
                "{base}/notification/{}/status-callback/{log_id}/{token}{TWILIO_CALLBACK_RETRY_FRAGMENT}",
                if is_call { "call" } else { "sms" }
            )));
            self.answer_url = is_call.then(|| {
                marked(format!(
                    "{base}/notification/call/plivo-answer/{log_id}/{token}"
                ))
            });
        }
        self.detects_voicemail = message.detects_voicemail && is_call;
        self.about = message.about;
        // The providers speak English when they are told no language.
        let language = message.language.trim();
        let is_english = language
            .get(..2)
            .is_some_and(|start| start.eq_ignore_ascii_case("en"));
        self.locale = (!language.is_empty() && !is_english).then(|| language.to_owned());
        let keys = format!("{base}/notification/call/pressed-key/{log_id}/{token}");
        let keys = hears_back.then_some(keys.as_str());
        let asks = |steps: &[TwimlStep], language: Option<&str>| {
            let question = AlternativeCallGather::of(steps).filter(|_| is_call);
            question.map(|question| self.takes_keys_at(keys, question, language))
        };
        let in_english = message.otherwise.map(|english| InEnglish {
            said: english.plain.clone(),
            question: asks(&english.steps, None),
        });
        self.dtmf_gather = asks(message.steps, self.locale.as_deref());
        self.in_english = in_english;
        self.call_id = Some(log_id);
        self
    }

    /// `question` in `language`, whose keys this provider brings to the address `keys` when a page
    /// asks it. OneUptime's own gateway brings them to no other: it tells of them with the call.
    fn takes_keys_at(
        &self,
        keys: Option<&str>,
        question: AlternativeCallGather,
        language: Option<&str>,
    ) -> AlternativeCallGather {
        let given = question.action_url.as_deref();
        let voice = self.saved.setting("callVoice");
        let own = keys.zip(given).and_then(|(keys, given)| {
            pressed_key_url(self.kind, given, keys, language, voice.as_deref())
        });
        let is_gateway = self.kind == TelephonyProviderKind::SipVoiceGateway;
        let given = question.action_url.clone().filter(|_| !is_gateway);
        AlternativeCallGather {
            action_url: own.or(given),
            ..question
        }
    }

    /// These settings with the installation's name in all that they have a call say.
    pub(super) fn in_the_name_of(&self, brand: &InstallationBrand) -> Cow<'_, Self> {
        let says_nothing = self.dtmf_gather.is_none() && self.about.in_language.is_none();
        if says_nothing || brand.product_name.is_none() {
            return Cow::Borrowed(self);
        }
        let mut named = self.clone();
        let asked = named.dtmf_gather.take();
        named.dtmf_gather = asked.map(|asked| asked.in_the_name_of(brand));
        if let Some(call) = &mut named.about.in_language {
            call.message = brand.text(&call.message).into_owned();
        }
        Cow::Owned(named)
    }

    /// The account messages go out on, by a name of its own.
    pub(super) fn account(&self) -> String {
        match &self.owner {
            ProviderOwner::Server => format!("{:?}", self.kind),
            ProviderOwner::Project {
                project_id,
                config_id,
            } => {
                let config = config_id.as_deref().unwrap_or("not saved");
                format!("{:?} {project_id} {config}", self.kind)
            }
        }
    }

    /// What no text that is shown or logged may hold.
    pub(super) fn secrets(&self) -> Vec<&str> {
        let sip_password = self
            .sip_override
            .as_ref()
            .and_then(|sip| sip.get("password"))
            .and_then(Value::as_str);
        [
            Some(self.api_key.as_str()),
            self.api_secret.as_deref(),
            self.webhook_secret.as_deref(),
            sip_password,
        ]
        .into_iter()
        .flatten()
        .chain(self.saved.secret_values())
        .map(str::trim)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn from_saved(
        kind: TelephonyProviderKind,
        settings: Value,
        secrets: Value,
    ) -> Option<AlternativeProviderConfig> {
        let object = |value: Value| value.as_object().cloned().unwrap_or_default();
        let saved = ProviderSettings::new(object(settings), object(secrets));
        AlternativeProviderConfig::from_saved(kind, ProviderOwner::Server, saved)
    }

    /// Each server a project names is read under the names the dashboard's form saves it with.
    #[test]
    fn the_server_a_project_names_is_read_from_its_settings() -> Result<(), &'static str> {
        let twilio = from_saved(TelephonyProviderKind::Twilio, json!({}), json!({}));
        assert!(twilio.is_none());

        let gateway = from_saved(
            TelephonyProviderKind::Gateway,
            json!({ "url": " https://gateway.example.com/hook ", "timeoutMs": "2500" }),
            json!({ "secret": " kept as it is " }),
        )
        .ok_or("a gateway")?;
        assert_eq!(gateway.base_url, "https://gateway.example.com/hook");
        assert_eq!(gateway.api_key, " kept as it is ");
        assert_eq!(gateway.timeout_ms, Some(2500));

        let smpp = from_saved(
            TelephonyProviderKind::Smpp,
            json!({
                "host": "smsc.example.com", "port": "2776", "systemId": "esme",
                "sourceAddr": "OneUptime", "fromNumber": "+15551110000",
                "useTls": "true", "rejectUnauthorized": false,
                "enquireLinkIntervalMs": 15000, "sourceAddrTon": 261,
            }),
            json!({ "password": " pw " }),
        )
        .ok_or("SMPP")?;
        assert_eq!(smpp.base_url, "smpp://smsc.example.com:2776");
        assert_eq!(
            (smpp.api_key.as_str(), smpp.from.as_str()),
            ("esme", "OneUptime")
        );
        assert_eq!(smpp.api_secret.as_deref(), Some(" pw "));
        assert_eq!(
            (smpp.use_tls, smpp.reject_unauthorized),
            (true, Some(false))
        );
        assert_eq!(smpp.smpp.enquire_link_interval_ms, Some(15_000));
        assert_eq!(smpp.smpp.source_addr_ton, Some(5));

        for (port, address) in [
            (json!(null), "snpp://pager.example.com:444"),
            (json!(1444), "snpp://pager.example.com:1444"),
            // The send refuses these in Node's words.
            (json!(99_999), "snpp://pager.example.com:0"),
            (json!(1.5), "snpp://pager.example.com:0"),
        ] {
            let snpp = from_saved(
                TelephonyProviderKind::Snpp,
                json!({ "host": "pager.example.com", "port": port, "loginId": "ops" }),
                json!({ "password": "pw" }),
            )
            .ok_or("SNPP")?;
            assert_eq!(snpp.base_url, address);
            assert_eq!(snpp.api_key, "ops");
        }

        let sip = from_saved(
            TelephonyProviderKind::SipVoiceGateway,
            json!({
                "gatewayUrl": "https://sip.example.com", "callerId": "+15551110001",
                "sipPbxHost": "pbx.example.com", "sipPbxPort": 5061, "sipTransport": "tls",
            }),
            json!({ "sharedSecret": "s", "sipPassword": "pw" }),
        )
        .ok_or("a SIP gateway")?;
        assert_eq!(sip.base_url, "https://sip.example.com");
        assert_eq!(
            (sip.api_key.as_str(), sip.from.as_str()),
            ("s", "+15551110001")
        );
        assert_eq!(
            sip.sip_override,
            Some(json!({
                "pbxHost": "pbx.example.com", "pbxPort": 5061, "transport": "tls",
                "password": "pw", "fromNumber": "+15551110001",
            }))
        );
        assert!(sip.secrets().contains(&"pw"));
        Ok(())
    }

    #[test]
    fn a_call_s_question_is_the_first_that_waits_for_a_key() {
        let ask = |digits: u32| TwimlStep::Gather {
            action_url: "https://oneuptime.example.com/gather".into(),
            num_digits: digits,
            timeout_seconds: 15,
            intro_message: "Press 1 to acknowledge".into(),
            no_input_message: Some("Goodbye".into()),
        };
        let say = TwimlStep::Say {
            message: "It is down.".into(),
        };
        for steps in [vec![], vec![say.clone()], vec![ask(0)]] {
            assert_eq!(AlternativeCallGather::of(&steps), None);
        }
        assert_eq!(
            AlternativeCallGather::of(&[say, ask(0), ask(1)]),
            Some(AlternativeCallGather {
                num_digits: 1,
                timeout_seconds: 15,
                action_url: Some("https://oneuptime.example.com/gather".to_owned()),
                intro_message: Some("Press 1 to acknowledge".to_owned()),
                no_input_message: Some("Goodbye".to_owned()),
            })
        );
    }

    /// They read one text out, so the question follows all that is said.
    #[test]
    fn other_providers_are_given_a_page_and_its_question_as_one_text() {
        let sentence = |text: &str| CallSentence {
            text: text.to_owned(),
            ..CallSentence::default()
        };
        let page = TwimlStep::SayAndAsk {
            sentences: vec![
                sentence("A new incident has been created: INC-42."),
                CallSentence {
                    is_after_question: true,
                    is_repeated: true,
                    ..sentence(" Checkout is down. ")
                },
                sentence(" "),
            ],
            question: "Press 1 to acknowledge.".to_owned(),
            action_url: "https://oneuptime.example.com/gather".to_owned(),
            timeout_seconds: 10,
            no_input_message: "You did not press a key.".to_owned(),
        };
        assert_eq!(
            AlternativeCallGather::of(&[page]),
            Some(AlternativeCallGather {
                num_digits: 1,
                timeout_seconds: 10,
                action_url: Some("https://oneuptime.example.com/gather".to_owned()),
                intro_message: Some(
                    "A new incident has been created: INC-42. Checkout is down. Press 1 to acknowledge."
                        .to_owned()
                ),
                no_input_message: Some("You did not press a key.".to_owned()),
            })
        );
    }

    fn asks(intro: &str) -> AlternativeCallGather {
        AlternativeCallGather {
            num_digits: 1,
            timeout_seconds: 0,
            action_url: Some(" ".to_owned()),
            intro_message: Some(intro.to_owned()),
            no_input_message: None,
        }
    }

    /// The steps of a page say all of it in the question, and a plain message says it too.
    #[test]
    fn a_question_is_asked_without_the_words_that_were_said() {
        for (intro, said, expected) in [
            ("It is down. Press 1.", "It is down.", Some("Press 1.")),
            ("Press 1.", "It is down.", Some("Press 1.")),
            ("It is down.", "It is down.", None),
            // Only whole words are the ones that were said.
            ("It is downhill.", "It is down", Some("It is downhill.")),
            ("  ", "It is down.", None),
        ] {
            let after = asks(intro).after(said);
            assert_eq!(after.intro_message.as_deref(), expected, "{intro}");
            assert_eq!(after.action_url, None);
            assert_eq!(after.wait_seconds(), 5);
        }
    }

    #[test]
    fn settings_are_made_ready_for_a_message() {
        let of_project = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Plivo,
            owner: ProviderOwner::Project {
                project_id: "p".to_owned(),
                config_id: Some("c".to_owned()),
            },
            ..AlternativeProviderConfig::default()
        };
        let message = OutgoingMessage {
            is_call: true,
            public_url: "https://oneuptime.example.com/",
            log: Some(("log-1".to_owned(), "tok")),
            language: "de-DE",
            ..OutgoingMessage::default()
        };
        let ready = of_project.for_message(message.clone());
        assert_eq!(
            ready.status_callback_url.as_deref(),
            Some("https://oneuptime.example.com/notification/call/plivo-status-callback/log-1/tok?providerConfig=project")
        );
        assert_eq!(
            ready.answer_url.as_deref(),
            Some("https://oneuptime.example.com/notification/call/plivo-answer/log-1/tok?providerConfig=project")
        );
        assert_eq!(ready.call_id.as_deref(), Some("log-1"));
        assert_eq!(ready.locale.as_deref(), Some("de-DE"));

        // A gateway of somebody's own is told where, and no report of it is waited for.
        let template = AlternativeProviderConfig {
            kind: TelephonyProviderKind::HttpTemplate,
            ..AlternativeProviderConfig::default()
        };
        let ready = template.clone().for_message(OutgoingMessage {
            is_call: false,
            language: "en",
            ..message
        });
        assert_eq!(ready.status_callback_url, None);
        assert_eq!(
            ready.template_callback_url.as_deref(),
            Some("https://oneuptime.example.com/notification/sms/status-callback/log-1/tok#rc=3&rp=ct,5xx")
        );
        assert_eq!((ready.locale, ready.answer_url), (None, None));

        // Nothing can be reported to an installation nobody reaches, and it has an ID all the same.
        let ready = template.for_message(OutgoingMessage::default());
        assert_eq!(ready.template_callback_url, None);
        assert!(ready.call_id.is_some_and(|id| !id.is_empty()));
    }
}

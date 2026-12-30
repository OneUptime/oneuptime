//! What a project's SMS and call settings must hold for the provider they name, so that a page
//! sent through them can arrive (the Dashboard's `CallAndSmsProviderType.ts` and
//! `CallAndSmsProviderConfig.ts` say the same). Twilio keeps its settings in columns of their own.

use super::*;
use ou_model_hooks::js;
use ou_notifications::email_settings::{is_aws_region, is_aws_role_arn};

const CALLS_AND_SMS: &str = "Calls and SMS";
const SMS_ONLY: &str = "SMS only";
const CALLS_ONLY: &str = "Calls only";

/// The webhook gateway of a project's own.
pub(super) const GATEWAY: &str = "Gateway";

const HTTP_METHODS: [&str; 3] = ["POST", "GET", "PUT"];
const SINCH_REGIONS: [&str; 5] = ["us", "eu", "au", "br", "ca"];

/// A provider of SMS and calls by its stored name (`CallAndSmsProviderType`):
/// its label, and whether it sends SMS and makes calls
/// (`CALL_AND_SMS_PROVIDER_CATALOG`).
fn call_and_sms_provider(name: &str) -> Option<(&'static str, bool, bool)> {
    Some(match name {
        "Twilio" => ("Twilio", true, true),
        "Gateway" => ("Custom Webhook Gateway", true, true),
        "HTTP Template" => ("HTTP Template (SMSEagle / Teltonika / Custom)", true, true),
        "SMPP" => ("SMPP", true, false),
        "SNPP" => ("SNPP (Pager)", true, false),
        "AWS End User Messaging" => ("AWS End User Messaging", true, true),
        "Amazon SNS" => ("Amazon SNS", true, false),
        "Telnyx" => ("Telnyx", true, true),
        "Vonage" => ("Vonage", true, true),
        "Plivo" => ("Plivo", true, true),
        "Azure Communication Services" => ("Azure Communication Services", true, true),
        "Sinch" => ("Sinch", true, true),
        "SIP Voice Gateway" => ("SIP Voice Gateway", false, true),
        _ => return None,
    })
}

/// The use a stored or sent text means: calls and SMS when it names none.
pub(super) fn use_of(used_for: &str) -> &'static str {
    match used_for {
        "SMS" | SMS_ONLY => SMS_ONLY,
        "Calls" | CALLS_ONLY => CALLS_ONLY,
        _ => CALLS_AND_SMS,
    }
}

/// What settings are used for that do not say it (`getDefaultUse`): all that their provider can
/// do, and SMS alone through an HTTP gateway of the project's own.
pub(super) fn default_use(provider: &str) -> &'static str {
    match call_and_sms_provider(provider) {
        Some((_, true, false)) => SMS_ONLY,
        Some((_, false, true)) => CALLS_ONLY,
        _ if provider == "HTTP Template" => SMS_ONLY,
        _ => CALLS_AND_SMS,
    }
}

/// Why `provider` cannot be used for `used_for`, or `None`.
pub(super) fn use_problem(provider: &str, used_for: &str) -> Option<String> {
    let (label, sends_sms, makes_calls) = call_and_sms_provider(provider)?;
    let only = match (sends_sms, makes_calls) {
        (true, false) if used_for != SMS_ONLY => "SMS",
        (false, true) if used_for != CALLS_ONLY => "voice calls",
        _ => return None,
    };
    Some(format!(
        "{label} supports {only} only and cannot be configured for \"{used_for}\"."
    ))
}

/// What the form calls the credential `key` of a provider that is reached at an address of the
/// project's own (`CallAndSmsProviderFormFields.ts`).
pub(super) fn credential_title(key: &str) -> Option<&'static str> {
    Some(match key {
        "authToken" => "API Token",
        "password" | "authPassword" => "Password",
        "oauth2ClientSecret" => "OAuth 2.0 Client Secret",
        "accessKey" => "Access Key",
        "sharedSecret" => "Shared Secret",
        "sipPassword" => "SIP Password",
        _ => return None,
    })
}

/// Settles the settings of a provider other than Twilio before they are saved: an AWS role needs
/// no access key, and an HTTP gateway that asks for no token no client secret, so none is kept,
/// and a gateway without a secret gets one. Settings that could not send what they are used for
/// are refused with what is missing, and outbound targets are checked against `webhooks`.
pub(super) async fn settle_settings(
    provider: &str,
    used_for: &str,
    config: &mut Map<String, Value>,
    secrets: &mut Map<String, Value>,
    webhooks: &WebhookAddresses,
) -> Result<(), DbError> {
    let is_aws = matches!(provider, "AWS End User Messaging" | "Amazon SNS");
    if is_aws && row_str(config, "authenticationType") == "IAM Role" {
        config.remove("accessKeyId");
        secrets.remove("secretAccessKey");
    }
    if provider == "HTTP Template" && ["", "none"].contains(&row_str(config, "tokenAuthMode")) {
        secrets.remove("oauth2ClientSecret");
    }
    if provider == GATEWAY
        && !row_str(config, "url").is_empty()
        && row_str(secrets, "secret").is_empty()
    {
        secrets.insert("secret".to_string(), json!(random_hex_secret_32()));
    }
    if is_aws && row_str(secrets, "webhookVerifyToken").is_empty() {
        secrets.insert(
            "webhookVerifyToken".to_string(),
            json!(random_hex_secret_32()),
        );
    }
    if provider == "Azure Communication Services" && row_str(secrets, "webhookSecret").is_empty() {
        secrets.insert("webhookSecret".to_string(), json!(random_hex_secret_32()));
    }
    let kinds = [
        (Sent::Sms, used_for != CALLS_ONLY),
        (Sent::Calls, used_for != SMS_ONLY),
    ];
    for (sent, _) in kinds.into_iter().filter(|(_, is_used)| *is_used) {
        let settings = Settings {
            sent,
            config,
            secrets,
        };
        if let Some(problem) = settings.problem(provider) {
            return Err(DbError::BadData(problem));
        }
    }
    for (label, address) in addresses(provider, config)? {
        webhooks.check_a_teams_target(label, &address).await?;
    }
    Ok(())
}

/// Credentials as their column keeps them: JSON text without the empty ones, or null when none
/// is left.
pub(super) fn secrets_to_store(secrets: &Map<String, Value>) -> Value {
    let filled: Map<String, Value> = secrets
        .iter()
        .filter(|(_, value)| match value {
            Value::Null => false,
            Value::String(text) => !text.trim().is_empty(),
            _ => true,
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if filled.is_empty() {
        Value::Null
    } else {
        row_to_json_string(&filled)
    }
}

/// Whether `host` holds a character that URL parsing could turn into userinfo, a path, a query,
/// a fragment, or a separator (`SSRFProtection.ts`'s `UNSAFE_TCP_HOST_PATTERN`).
fn has_unsafe_tcp_host_char(host: &str) -> bool {
    host.chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\\'))
}

fn tcp_port(config: &Map<String, Value>, default_port: u16) -> u16 {
    let number = match config.get("port") {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => {
            Some(js::string_to_number(text)).filter(|number| number.is_finite())
        }
        _ => None,
    };
    match number {
        Some(port) if port.fract() == 0.0 && (1.0..=65_535.0).contains(&port) => port as u16,
        _ => default_port,
    }
}

/// The addresses OneUptime connects to with these settings, each with the target label Node's
/// `ProjectCallSMSConfigService` passes to `SSRFProtection`.
fn addresses(
    provider: &str,
    config: &Map<String, Value>,
) -> Result<Vec<(&'static str, String)>, DbError> {
    let fields: &[&str] = match provider {
        "Gateway" => &["url"],
        "HTTP Template" => &["url", "callUrl", "tokenUrl"],
        "SIP Voice Gateway" => &["gatewayUrl"],
        "Azure Communication Services" => &["endpoint", "cognitiveServicesEndpoint"],
        "SMPP" | "SNPP" => {
            let host = row_str(config, "host");
            if host.is_empty() {
                return Ok(Vec::new());
            }
            if has_unsafe_tcp_host_char(host) {
                return Err(DbError::BadData("Server host is not valid.".to_string()));
            }
            let unwrapped = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(host);
            if unwrapped.is_empty() {
                return Err(DbError::BadData("Server host is not valid.".to_string()));
            }
            let (label, default_port) = if provider == "SMPP" {
                ("SMPP server", 2775)
            } else {
                ("SNPP server", 444)
            };
            let port = tcp_port(config, default_port);
            let url = if unwrapped.contains(':') {
                format!("https://[{unwrapped}]:{port}")
            } else {
                format!("https://{unwrapped}:{port}")
            };
            let parsed = Url::parse(&url)
                .map_err(|_| DbError::BadData("Server host is not valid.".to_string()))?;
            if !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.host_str().is_none()
            {
                return Err(DbError::BadData("Server host is not valid.".to_string()));
            }
            return Ok(vec![(label, url)]);
        }
        _ => &[],
    };
    Ok(fields
        .iter()
        .map(|field| ("Webhook URL", row_str(config, field).to_string()))
        .filter(|(_, address)| !address.is_empty())
        .collect())
}

fn is_http_url(text: &str) -> bool {
    Url::parse(text).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

/// What goes out through a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    Sms,
    Calls,
}

/// A project's settings of a provider, judged for one kind of what goes out through it.
struct Settings<'a> {
    sent: Sent,
    config: &'a Map<String, Value>,
    secrets: &'a Map<String, Value>,
}

/// The first of `problems` that is there, after the provider's name.
fn first_of<const N: usize>(provider: &str, problems: [(bool, &str); N]) -> Option<String> {
    let (_, problem) = problems.into_iter().find(|(is_there, _)| *is_there)?;
    Some(format!("{provider}: {problem}"))
}

impl Settings<'_> {
    /// Why they can never send it, or `None` (`validateProviderConfiguration`).
    fn problem(&self, provider: &str) -> Option<String> {
        match provider {
            "Gateway" => match self.config("url") {
                "" => Some("Gateway URL is required.".to_string()),
                url if is_http_url(url) => None,
                _ => Some("Gateway URL must be a valid http:// or https:// URL.".to_string()),
            },
            "HTTP Template" => {
                let (label, ..) = call_and_sms_provider(provider)?;
                self.http_template(label)
                    .or_else(|| self.http_template_token(label))
            }
            "SMPP" => first_of(
                provider,
                [
                    (self.lacks("host"), "Host is required."),
                    (
                        self.has_no_port_in("port"),
                        "Port must be an integer between 1 and 65535.",
                    ),
                    (self.lacks("systemId"), "System ID is required."),
                    (self.lacks_secret("password"), "Password is required."),
                    (
                        !["", "transceiver", "transmitter"].contains(&self.config("bindMode")),
                        "Bind Mode must be \"transceiver\" or \"transmitter\".",
                    ),
                ],
            ),
            "SNPP" => first_of(
                provider,
                [
                    (self.lacks("host"), "Host is required."),
                    (
                        self.has_no_port_in("port"),
                        "Port must be an integer between 1 and 65535.",
                    ),
                ],
            ),
            "Amazon SNS" => self.aws(provider),
            "AWS End User Messaging" => self.aws(provider).or_else(|| {
                let has_no_sender =
                    self.lacks("voiceOriginationIdentity") && self.lacks("originationIdentity");
                first_of(
                    provider,
                    [(
                        self.calls() && has_no_sender,
                        "Origination Identity (phone number ARN or pool ID) is required for voice calls.",
                    )],
                )
            }),
            "Telnyx" => self.telnyx(),
            "Vonage" => self.vonage(),
            "Plivo" => first_of(
                provider,
                [
                    (self.lacks("authId"), "Auth ID is required."),
                    (self.lacks_secret("authToken"), "Auth Token is required."),
                    (
                        self.sms() && self.lacks("smsPhoneNumbers") && self.lacks("fromNumber"),
                        "From Phone Number is required for SMS.",
                    ),
                    (
                        self.calls() && self.lacks("fromNumber"),
                        "From Phone Number is required for voice calls.",
                    ),
                ],
            ),
            "Azure Communication Services" => first_of(
                provider,
                [
                    (self.lacks("endpoint"), "Endpoint URL is required."),
                    (
                        !is_http_url(self.config("endpoint")),
                        "Endpoint must be a valid https:// URL.",
                    ),
                    (self.lacks_secret("accessKey"), "Access Key is required."),
                    (
                        self.lacks("fromNumber") && (self.calls() || self.lacks("smsPhoneNumbers")),
                        "From Phone Number is required.",
                    ),
                ],
            ),
            "Sinch" => self.sinch(),
            "SIP Voice Gateway" => first_of(
                provider,
                [
                    (self.lacks("gatewayUrl"), "Gateway URL is required."),
                    (
                        !is_http_url(self.config("gatewayUrl")),
                        "Gateway URL must be a valid http:// or https:// URL.",
                    ),
                    (
                        self.has_no_port_in("sipPbxPort"),
                        "SIP PBX Port must be an integer between 1 and 65535.",
                    ),
                ],
            ),
            _ => None,
        }
    }

    fn sms(&self) -> bool {
        self.sent == Sent::Sms
    }

    fn calls(&self) -> bool {
        self.sent == Sent::Calls
    }

    fn config(&self, field: &str) -> &str {
        row_str(self.config, field)
    }

    fn lacks(&self, field: &str) -> bool {
        self.config(field).is_empty()
    }

    fn lacks_secret(&self, name: &str) -> bool {
        row_str(self.secrets, name).is_empty()
    }

    /// Whether `field` holds a number that is no port. A text that is no number counts as left
    /// out, and the provider's own port is used.
    fn has_no_port_in(&self, field: &str) -> bool {
        let number = match self.config.get(field) {
            Some(Value::Number(number)) => number.as_f64(),
            Some(Value::String(text)) if !text.trim().is_empty() => {
                Some(js::string_to_number(text)).filter(|number| number.is_finite())
            }
            _ => None,
        };
        number.is_some_and(|port| port.fract() != 0.0 || !(1.0..=65_535.0).contains(&port))
    }

    fn http_template(&self, label: &str) -> Option<String> {
        let (url, call_url) = (self.config("url"), self.config("callUrl"));
        let auth = self.config("authType");
        first_of(
            label,
            [
                (
                    url.is_empty() && (self.sms() || call_url.is_empty()),
                    "Endpoint URL is required.",
                ),
                (
                    !url.is_empty() && !is_http_url(url),
                    "Endpoint URL must be a valid http:// or https:// URL.",
                ),
                (
                    !call_url.is_empty() && !is_http_url(call_url),
                    "Call Endpoint URL must be a valid http:// or https:// URL.",
                ),
                (
                    !self.lacks("method") && !HTTP_METHODS.contains(&self.config("method")),
                    "HTTP Method must be POST, GET, or PUT.",
                ),
                (
                    !["", "None", "Bearer", "Basic", "CustomHeader"].contains(&auth),
                    "Auth Type must be None, Bearer, Basic, or CustomHeader.",
                ),
                (
                    auth == "Bearer" && self.lacks_secret("authToken"),
                    "Bearer Token is required when Auth Type is Bearer.",
                ),
                (
                    auth == "Basic"
                        && (self.lacks("authUsername") || self.lacks_secret("authPassword")),
                    "Username and Password are required when Auth Type is Basic.",
                ),
                (
                    auth == "CustomHeader"
                        && (self.lacks("authHeaderName") || self.lacks_secret("authToken")),
                    "Header Name and Token are required when Auth Type is CustomHeader.",
                ),
                (
                    ![
                        "",
                        "application/json",
                        "application/x-www-form-urlencoded",
                        "text/plain",
                    ]
                    .contains(&self.config("contentType")),
                    "Content-Type must be application/json, application/x-www-form-urlencoded, or text/plain.",
                ),
            ],
        )
    }

    /// Why an HTTP gateway that wants a token first can never be asked for one.
    fn http_template_token(&self, label: &str) -> Option<String> {
        let (mode, url) = (self.config("tokenAuthMode"), self.config("tokenUrl"));
        let is_on = !["", "none"].contains(&mode);
        let method = self.config("tokenMethod").to_uppercase();
        let header = self.config("tokenHeaderName");
        let is_header_name = header
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
        let bad_header = format!("Token Header Name \"{header}\" is not a valid HTTP header name.");
        first_of(
            label,
            [
                (
                    is_on && !["oauth2-client-credentials", "custom-login"].contains(&mode),
                    "Token Auth Mode must be none, oauth2-client-credentials, or custom-login.",
                ),
                (
                    !url.is_empty() && !is_http_url(url),
                    "Token Endpoint URL must be a valid http:// or https:// URL.",
                ),
                (
                    !method.is_empty() && !HTTP_METHODS.contains(&method.as_str()),
                    "Token HTTP Method must be POST, GET, or PUT.",
                ),
                (
                    ![
                        "",
                        "application/x-www-form-urlencoded",
                        "application/json",
                    ]
                    .contains(&self.config("tokenContentType")),
                    "Token Content-Type must be application/x-www-form-urlencoded or application/json.",
                ),
                (!is_header_name, bad_header.as_str()),
                (
                    is_on && url.is_empty(),
                    "Token Endpoint URL is required when Token Auth Mode is enabled.",
                ),
                (
                    mode == "oauth2-client-credentials"
                        && (self.lacks("oauth2ClientId")
                            || self.lacks_secret("oauth2ClientSecret")),
                    "OAuth2 Client ID and Client Secret are required for oauth2-client-credentials authentication.",
                ),
            ],
        )
    }

    /// Why AWS would not take a request with this sign-in (`validateAwsAuth`, in a project).
    fn aws(&self, label: &str) -> Option<String> {
        let (region, role) = (self.config("region"), self.config("roleArn"));
        let sign_in = self.config("authenticationType");
        let has_key = ["", "Access Key"].contains(&sign_in);
        let bad_region = format!(
            "\"{region}\" is not a valid AWS Region code (for example us-east-1 or us-gov-west-1)."
        );
        first_of(
            label,
            [
                (region.is_empty(), "AWS Region is required."),
                (!is_aws_region(region), bad_region.as_str()),
                (
                    sign_in == "Server IAM Role",
                    "Project configs cannot use \"Server IAM Role\". Use \"Access Key\" or \"IAM Role\" with a Role ARN.",
                ),
                (
                    !has_key && sign_in != "IAM Role",
                    "Authentication Type must be \"Access Key\" or \"IAM Role\".",
                ),
                (
                    !has_key && role.is_empty(),
                    "IAM Role ARN is required when using IAM Role authentication.",
                ),
                (
                    !has_key && !is_aws_role_arn(role),
                    "IAM Role ARN is not valid (expected arn:aws:iam::<account>:role/<name>).",
                ),
                (
                    has_key && self.lacks("accessKeyId"),
                    "AWS Access Key ID is required when using Access Key authentication.",
                ),
                (
                    has_key && self.lacks_secret("secretAccessKey"),
                    "AWS Secret Access Key is required when using Access Key authentication.",
                ),
            ],
        )
    }

    fn telnyx(&self) -> Option<String> {
        let has_no_number = self.lacks("fromNumber");
        first_of(
            "Telnyx",
            [
                (self.lacks_secret("apiKey"), "API Key is required."),
                (
                    self.sms()
                        && has_no_number
                        && self.lacks("smsPhoneNumbers")
                        && self.lacks("messagingProfileId"),
                    "From Phone Number or Messaging Profile ID is required for SMS.",
                ),
                (
                    self.calls() && has_no_number,
                    "From Phone Number is required for voice calls.",
                ),
                (
                    self.calls() && self.lacks("texmlApplicationId") && self.lacks("connectionId"),
                    "TeXML Application ID (or Connection ID) is required for voice calls.",
                ),
            ],
        )
    }

    fn vonage(&self) -> Option<String> {
        // The Dashboard's form names the key `privateKeyPem`, the API `privateKey`.
        let has_no_application = self.lacks("applicationId")
            || (self.lacks_secret("privateKey") && self.lacks_secret("privateKeyPem"));
        let has_no_key = self.lacks("apiKey") || self.lacks_secret("apiSecret");
        first_of(
            "Vonage",
            [
                (
                    self.sms() && has_no_key && has_no_application,
                    "API Key & API Secret (or Application ID & Private Key) are required for SMS.",
                ),
                (
                    self.sms() && self.lacks("smsFrom") && self.lacks("fromNumber"),
                    "From Number or Sender ID is required for SMS.",
                ),
                (
                    self.calls() && has_no_application,
                    "Application ID and Private Key are required for voice calls.",
                ),
                (
                    self.calls() && self.lacks("fromNumber"),
                    "From Phone Number is required for voice calls.",
                ),
            ],
        )
    }

    fn sinch(&self) -> Option<String> {
        let region = self.config("region");
        first_of(
            "Sinch",
            [
                (
                    !region.is_empty() && !SINCH_REGIONS.contains(&region),
                    "Region must be one of us, eu, au, br, ca.",
                ),
                (
                    self.sms() && (self.lacks("servicePlanId") || self.lacks_secret("apiToken")),
                    "Service Plan ID and API Token are required for SMS.",
                ),
                (
                    self.sms() && self.lacks("smsFrom") && self.lacks("fromNumber"),
                    "From Number or Sender ID is required for SMS.",
                ),
                (
                    self.calls()
                        && (self.lacks("applicationKey") || self.lacks_secret("applicationSecret")),
                    "Application Key and Application Secret are required for voice calls.",
                ),
                (
                    self.calls() && self.lacks("fromNumber"),
                    "From Phone Number (CLI) is required for voice calls.",
                ),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::SsrfPolicy;
    use ou_model_hooks::{DnsLookup, SandboxError};
    use std::net::IpAddr;

    #[derive(Debug)]
    struct TestDns;

    #[async_trait]
    impl DnsLookup for TestDns {
        async fn lookup(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
            match host {
                "smpp.carrier.example" | "pager.carrier.example" | "gw.carrier.example" => {
                    Ok(vec![IpAddr::from([93, 184, 216, 34])])
                }
                "private.carrier.example" => Ok(vec![IpAddr::from([10, 20, 30, 40])]),
                "gke.carrier.example" => Ok(vec![IpAddr::from([34, 118, 237, 221])]),
                "loopback.carrier.example" => Ok(vec![IpAddr::from([127, 0, 0, 1])]),
                _ => Err(SandboxError::HttpError("no such host".to_string())),
            }
        }
    }

    fn webhooks(allow_private_networks: bool, opaque_errors: bool) -> WebhookAddresses {
        WebhookAddresses::new(SsrfPolicy {
            allow_private_networks,
            opaque_errors,
            ..SsrfPolicy::default()
        })
        .with_dns(Arc::new(TestDns))
    }

    #[test]
    fn smpp_and_snpp_addresses_reject_unsafe_host_characters() {
        for provider in ["SMPP", "SNPP"] {
            for bad_host in [
                "127.0.0.1@smpp.carrier.example",
                "smpp.carrier.example#x",
                "smpp.carrier.example/path",
                "smpp.carrier.example?q=1",
                "smpp.carrier.example\\x",
                "smpp carrier.example",
                "smpp\tcarrier.example",
                "smpp\ncarrier.example",
                "[]",
                "[::1",
                "127.0.0.1:2775",
            ] {
                let cfg = Map::from_iter([("host".to_string(), json!(bad_host))]);
                assert_eq!(
                    addresses(provider, &cfg),
                    Err(DbError::BadData("Server host is not valid.".to_string())),
                    "{provider}: {bad_host:?}"
                );
            }
        }
        assert_eq!(
            addresses("SMPP", &Map::from_iter([("host".into(), json!("fd00::1"))])),
            Ok(vec![("SMPP server", "https://[fd00::1]:2775".to_string())])
        );
        assert_eq!(
            addresses(
                "SNPP",
                &Map::from_iter([
                    ("host".into(), json!("[fd00::1]")),
                    ("port".into(), json!(1444))
                ])
            ),
            Ok(vec![("SNPP server", "https://[fd00::1]:1444".to_string())])
        );
    }

    #[tokio::test]
    async fn settle_settings_enforces_async_dns_and_ssrf_policy() -> Result<(), DbError> {
        let strict = webhooks(false, false);
        let billed = webhooks(false, true);
        let open = webhooks(true, false);

        for host in [
            "127.0.0.1",
            "169.254.169.254",
            "10.123.4.19",
            "34.118.224.1",
            "metadata.google.internal",
            "kubernetes.default.svc",
            "oneuptime-nginx",
            "private.carrier.example",
            "gke.carrier.example",
            "loopback.carrier.example",
            "missing.carrier.example",
        ] {
            let mut cfg = Map::from_iter([
                ("host".into(), json!(host)),
                ("systemId".into(), json!("esme")),
            ]);
            let mut sec = Map::from_iter([("password".into(), json!("secret"))]);
            assert!(
                settle_settings("SMPP", "SMS only", &mut cfg, &mut sec, &strict)
                    .await
                    .is_err(),
                "strict must refuse SMPP {host}"
            );
        }

        // Billed/opaque policy returns the same opaque error for private, loopback, and missing DNS.
        for host in [
            "private.carrier.example",
            "loopback.carrier.example",
            "missing.carrier.example",
        ] {
            let mut cfg = Map::from_iter([("host".into(), json!(host))]);
            let mut sec = Map::new();
            assert_eq!(
                settle_settings("SNPP", "SMS only", &mut cfg, &mut sec, &billed).await,
                Err(DbError::BadData(
                    "SNPP server could not be reached.".to_string()
                )),
                "billed opaque {host}"
            );
        }

        // Open self-hosted policy allows private IPs/DNS but still refuses loopback/metadata.
        let mut priv_cfg = Map::from_iter([("host".into(), json!("private.carrier.example"))]);
        let mut priv_sec = Map::new();
        settle_settings("SNPP", "SMS only", &mut priv_cfg, &mut priv_sec, &open).await?;
        let mut loop_cfg = Map::from_iter([("host".into(), json!("loopback.carrier.example"))]);
        let mut loop_sec = Map::new();
        assert!(
            settle_settings("SNPP", "SMS only", &mut loop_cfg, &mut loop_sec, &open)
                .await
                .is_err()
        );

        // Public host succeeds under strict and billed policies.
        let mut pub_cfg = Map::from_iter([
            ("host".into(), json!("smpp.carrier.example")),
            ("systemId".into(), json!("esme")),
        ]);
        let mut pub_sec = Map::from_iter([("password".into(), json!("secret"))]);
        settle_settings("SMPP", "SMS only", &mut pub_cfg, &mut pub_sec, &billed).await?;
        Ok(())
    }
}

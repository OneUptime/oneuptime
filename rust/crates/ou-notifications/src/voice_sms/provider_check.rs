//! Whether what is saved for a provider is enough to send with (Node
//! `validateProviderConfiguration`).

use http::HeaderName;
use url::Url;

use super::{ProviderSettings, TelephonyProviderKind};
use crate::email_settings::{is_aws_region, is_aws_role_arn};
use crate::router::alt_callbacks::{provider_kind_db_name, provider_label};

const HTTP_METHODS: [&str; 3] = ["POST", "GET", "PUT"];
const SINCH_REGIONS: [&str; 5] = ["us", "eu", "au", "br", "ca"];

const NO_PORT: &str = "Port must be an integer between 1 and 65535.";
const NO_GATEWAY_URL: &str = "Gateway URL is required.";
const BAD_GATEWAY_URL: &str = "Gateway URL must be a valid http:// or https:// URL.";
const NO_SMS_SENDER: &str = "From Number or Sender ID is required for SMS.";
const NO_CALL_NUMBER: &str = "From Phone Number is required for voice calls.";

/// Why no SMS, or no call when `is_call`, can go out through `kind` with what is `saved` for it
/// by a project, or by the server's administrator. `None` when nothing is missing or wrong.
pub(crate) fn settings_problem(
    kind: TelephonyProviderKind,
    saved: &ProviderSettings,
    is_projects: bool,
    is_call: bool,
) -> Option<String> {
    if !kind.can(is_call) {
        let sent = if is_call { "voice calls" } else { "SMS" };
        return Some(format!("{} does not support {sent}.", provider_label(kind)));
    }
    let check = Check {
        saved,
        is_projects,
        is_call,
    };
    let problem = match kind {
        TelephonyProviderKind::Twilio => None,
        // Its sentences name it.
        TelephonyProviderKind::Gateway => return check.gateway(),
        TelephonyProviderKind::HttpTemplate => check
            .http_template()
            .or_else(|| check.http_template_token()),
        TelephonyProviderKind::Smpp => check.smpp(),
        TelephonyProviderKind::Snpp => check.snpp(),
        TelephonyProviderKind::AmazonSns => check.aws(),
        TelephonyProviderKind::AwsEndUserMessaging => check.aws().or_else(|| check.aws_caller()),
        TelephonyProviderKind::Telnyx => check.telnyx(),
        TelephonyProviderKind::Vonage => check.vonage(),
        TelephonyProviderKind::Plivo => check.plivo(),
        TelephonyProviderKind::AzureAcs => check.azure(),
        TelephonyProviderKind::Sinch => check.sinch(),
        TelephonyProviderKind::SipVoiceGateway => check.sip(),
    }?;
    let name = match kind {
        TelephonyProviderKind::HttpTemplate => provider_label(kind),
        _ => provider_kind_db_name(kind),
    };
    Some(format!("{name}: {problem}"))
}

fn is_http_url(text: &str) -> bool {
    Url::parse(text).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

/// The sentence of the first of `problems` that is there.
fn first_of<const N: usize>(problems: [(bool, &str); N]) -> Option<String> {
    let (_, sentence) = problems.into_iter().find(|(is_there, _)| *is_there)?;
    Some(sentence.to_owned())
}

struct Check<'a> {
    saved: &'a ProviderSettings,
    is_projects: bool,
    is_call: bool,
}

impl Check<'_> {
    fn setting(&self, name: &str) -> String {
        self.saved.setting(name).unwrap_or_default()
    }

    fn lacks(&self, name: &str) -> bool {
        self.saved.setting(name).is_none()
    }

    fn lacks_all(&self, names: &[&str]) -> bool {
        self.saved.first_setting(names).is_none()
    }

    fn lacks_secret(&self, name: &str) -> bool {
        self.saved.secret(name).is_none()
    }

    /// Whether `name` is set to what is none of `known`.
    fn is_none_of(&self, name: &str, known: &[&str]) -> bool {
        self.saved
            .setting(name)
            .is_some_and(|value| !known.contains(&value.as_str()))
    }

    fn is_no_url(&self, name: &str) -> bool {
        self.saved
            .setting(name)
            .is_some_and(|url| !is_http_url(&url))
    }

    fn is_no_port(&self, name: &str) -> bool {
        self.saved
            .number(name)
            .is_some_and(|port| port.fract() != 0.0 || !(1.0..=65_535.0).contains(&port))
    }

    fn gateway(&self) -> Option<String> {
        first_of([
            (self.lacks("url"), NO_GATEWAY_URL),
            (self.is_no_url("url"), BAD_GATEWAY_URL),
        ])
    }

    fn http_template(&self) -> Option<String> {
        let auth = self.setting("authType");
        let has_no_url = self.lacks("url") && (!self.is_call || self.lacks("callUrl"));
        let has_no_password = self.lacks("authUsername") || self.lacks_secret("authPassword");
        let has_no_header = self.lacks("authHeaderName") || self.lacks_secret("authToken");
        let auth_types = ["None", "Bearer", "Basic", "CustomHeader"];
        let content_types = [
            "application/json",
            "application/x-www-form-urlencoded",
            "text/plain",
        ];
        first_of([
            (has_no_url, "Endpoint URL is required."),
            (
                self.is_no_url("url"),
                "Endpoint URL must be a valid http:// or https:// URL.",
            ),
            (
                self.is_no_url("callUrl"),
                "Call Endpoint URL must be a valid http:// or https:// URL.",
            ),
            (
                self.is_none_of("method", &HTTP_METHODS),
                "HTTP Method must be POST, GET, or PUT.",
            ),
            (
                self.is_none_of("authType", &auth_types),
                "Auth Type must be None, Bearer, Basic, or CustomHeader.",
            ),
            (
                auth == "Bearer" && self.lacks_secret("authToken"),
                "Bearer Token is required when Auth Type is Bearer.",
            ),
            (
                auth == "Basic" && has_no_password,
                "Username and Password are required when Auth Type is Basic.",
            ),
            (
                auth == "CustomHeader" && has_no_header,
                "Header Name and Token are required when Auth Type is CustomHeader.",
            ),
            (
                self.is_none_of("contentType", &content_types),
                "Content-Type must be application/json, application/x-www-form-urlencoded, or text/plain.",
            ),
        ])
    }

    /// The same for a gateway that wants a token first.
    fn http_template_token(&self) -> Option<String> {
        let mode = self.setting("tokenAuthMode");
        let is_on = !["", "none"].contains(&mode.as_str());
        let method = self.setting("tokenMethod").to_uppercase();
        let is_no_method = !method.is_empty() && !HTTP_METHODS.contains(&method.as_str());
        let header = self.setting("tokenHeaderName");
        let is_no_header = !header.is_empty() && HeaderName::try_from(header.as_str()).is_err();
        let no_header = format!("Token Header Name \"{header}\" is not a valid HTTP header name.");
        let has_no_client = self.lacks("oauth2ClientId") || self.lacks_secret("oauth2ClientSecret");
        let content_types = ["application/x-www-form-urlencoded", "application/json"];
        first_of([
            (
                is_on && !["oauth2-client-credentials", "custom-login"].contains(&mode.as_str()),
                "Token Auth Mode must be none, oauth2-client-credentials, or custom-login.",
            ),
            (
                self.is_no_url("tokenUrl"),
                "Token Endpoint URL must be a valid http:// or https:// URL.",
            ),
            (is_no_method, "Token HTTP Method must be POST, GET, or PUT."),
            (
                self.is_none_of("tokenContentType", &content_types),
                "Token Content-Type must be application/x-www-form-urlencoded or application/json.",
            ),
            (is_no_header, no_header.as_str()),
            (
                is_on && self.lacks("tokenUrl"),
                "Token Endpoint URL is required when Token Auth Mode is enabled.",
            ),
            (
                mode == "oauth2-client-credentials" && has_no_client,
                "OAuth2 Client ID and Client Secret are required for oauth2-client-credentials authentication.",
            ),
        ])
    }

    fn smpp(&self) -> Option<String> {
        first_of([
            (self.lacks("host"), "Host is required."),
            (self.is_no_port("port"), NO_PORT),
            (self.lacks("systemId"), "System ID is required."),
            (self.lacks_secret("password"), "Password is required."),
            (
                self.is_none_of("bindMode", &["transceiver", "transmitter"]),
                "Bind Mode must be \"transceiver\" or \"transmitter\".",
            ),
        ])
    }

    fn snpp(&self) -> Option<String> {
        first_of([
            (self.lacks("host"), "Host is required."),
            (self.is_no_port("port"), NO_PORT),
        ])
    }

    /// Why AWS would not take a request with this sign-in (Node `validateAwsAuth`).
    fn aws(&self) -> Option<String> {
        let (region, role) = (self.setting("region"), self.setting("roleArn"));
        let sign_in = self.setting("authenticationType");
        let has_key = ["", "Access Key"].contains(&sign_in.as_str());
        let has_role = self.is_projects && sign_in == "IAM Role";
        let is_servers = sign_in == "Server IAM Role";
        let no_region = format!(
            "\"{region}\" is not a valid AWS Region code (for example us-east-1 or us-gov-west-1)."
        );
        let sign_ins = if self.is_projects {
            "Authentication Type must be \"Access Key\" or \"IAM Role\"."
        } else {
            "Authentication Type must be \"Access Key\" or \"Server IAM Role\"."
        };
        first_of([
            (region.is_empty(), "AWS Region is required."),
            (!is_aws_region(&region), no_region.as_str()),
            (
                self.is_projects && is_servers,
                "Project configs cannot use \"Server IAM Role\". Use \"Access Key\" or \"IAM Role\" with a Role ARN.",
            ),
            (!has_key && !has_role && !is_servers, sign_ins),
            (
                has_role && role.is_empty(),
                "IAM Role ARN is required when using IAM Role authentication.",
            ),
            (
                has_role && !is_aws_role_arn(&role),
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
        ])
    }

    fn aws_caller(&self) -> Option<String> {
        let has_none = self.lacks_all(&["voiceOriginationIdentity", "originationIdentity"]);
        first_of([(
            self.is_call && has_none,
            "Origination Identity (phone number ARN or pool ID) is required for voice calls.",
        )])
    }

    fn telnyx(&self) -> Option<String> {
        let senders = ["fromNumber", "smsPhoneNumbers", "messagingProfileId"];
        let has_no_application = self.lacks_all(&["texmlApplicationId", "connectionId"]);
        first_of([
            (self.lacks_secret("apiKey"), "API Key is required."),
            (
                !self.is_call && self.lacks_all(&senders),
                "From Phone Number or Messaging Profile ID is required for SMS.",
            ),
            (self.is_call && self.lacks("fromNumber"), NO_CALL_NUMBER),
            (
                self.is_call && has_no_application,
                "TeXML Application ID (or Connection ID) is required for voice calls.",
            ),
        ])
    }

    fn vonage(&self) -> Option<String> {
        // The dashboard's form saves the key as `privateKeyPem`, the API as `privateKey`.
        let has_no_private_key = self
            .saved
            .first_secret(&["privateKeyPem", "privateKey"])
            .is_none();
        let has_no_application = self.lacks("applicationId") || has_no_private_key;
        let has_no_key = self.lacks("apiKey") || self.lacks_secret("apiSecret");
        first_of([
            (
                !self.is_call && has_no_key && has_no_application,
                "API Key & API Secret (or Application ID & Private Key) are required for SMS.",
            ),
            (
                !self.is_call && self.lacks_all(&["smsFrom", "fromNumber"]),
                NO_SMS_SENDER,
            ),
            (
                self.is_call && has_no_application,
                "Application ID and Private Key are required for voice calls.",
            ),
            (self.is_call && self.lacks("fromNumber"), NO_CALL_NUMBER),
        ])
    }

    fn plivo(&self) -> Option<String> {
        first_of([
            (self.lacks("authId"), "Auth ID is required."),
            (self.lacks_secret("authToken"), "Auth Token is required."),
            (
                !self.is_call && self.lacks_all(&["smsPhoneNumbers", "fromNumber"]),
                "From Phone Number is required for SMS.",
            ),
            (self.is_call && self.lacks("fromNumber"), NO_CALL_NUMBER),
        ])
    }

    fn azure(&self) -> Option<String> {
        let has_no_sender =
            self.lacks("fromNumber") && (self.is_call || self.lacks("smsPhoneNumbers"));
        first_of([
            (self.lacks("endpoint"), "Endpoint URL is required."),
            (
                self.is_no_url("endpoint"),
                "Endpoint must be a valid https:// URL.",
            ),
            (self.lacks_secret("accessKey"), "Access Key is required."),
            (has_no_sender, "From Phone Number is required."),
        ])
    }

    fn sinch(&self) -> Option<String> {
        let has_no_plan = self.lacks("servicePlanId") || self.lacks_secret("apiToken");
        let has_no_application =
            self.lacks("applicationKey") || self.lacks_secret("applicationSecret");
        first_of([
            (
                self.is_none_of("region", &SINCH_REGIONS),
                "Region must be one of us, eu, au, br, ca.",
            ),
            (
                !self.is_call && has_no_plan,
                "Service Plan ID and API Token are required for SMS.",
            ),
            (
                !self.is_call && self.lacks_all(&["smsFrom", "fromNumber"]),
                NO_SMS_SENDER,
            ),
            (
                self.is_call && has_no_application,
                "Application Key and Application Secret are required for voice calls.",
            ),
            (
                self.is_call && self.lacks("fromNumber"),
                "From Phone Number (CLI) is required for voice calls.",
            ),
        ])
    }

    fn sip(&self) -> Option<String> {
        first_of([
            (self.lacks("gatewayUrl"), NO_GATEWAY_URL),
            (self.is_no_url("gatewayUrl"), BAD_GATEWAY_URL),
            (
                self.is_no_port("sipPbxPort"),
                "SIP PBX Port must be an integer between 1 and 65535.",
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn problem(
        kind: TelephonyProviderKind,
        (settings, secrets): (Value, Value),
        is_projects: bool,
        is_call: bool,
    ) -> Option<String> {
        let object = |value: Value| value.as_object().cloned().unwrap_or_default();
        let saved = ProviderSettings::new(object(settings), object(secrets));
        settings_problem(kind, &saved, is_projects, is_call)
    }

    /// Each provider that has all it needs, and that lacks one thing of it, in Node's words.
    #[test]
    fn what_a_provider_lacks_is_named() {
        use TelephonyProviderKind as Kind;
        let aws_key = json!({ "secretAccessKey": "s" });
        for (kind, is_call, settings, secrets, lacking, sentence) in [
            (
                Kind::Gateway,
                false,
                json!({ "url": "https://gateway.example.com" }),
                json!({}),
                "url",
                "Gateway URL is required.",
            ),
            (
                Kind::HttpTemplate,
                true,
                json!({ "callUrl": "https://gateway.example.com/calls" }),
                json!({}),
                "callUrl",
                "HTTP Template (SMSEagle / Teltonika / Custom): Endpoint URL is required.",
            ),
            (
                Kind::HttpTemplate,
                false,
                json!({ "url": "https://gateway.example.com", "authType": "Bearer" }),
                json!({ "authToken": "t" }),
                "authToken",
                "HTTP Template (SMSEagle / Teltonika / Custom): Bearer Token is required when Auth Type is Bearer.",
            ),
            (
                Kind::Smpp,
                false,
                json!({ "host": "smsc.example.com", "systemId": "esme" }),
                json!({ "password": "p" }),
                "password",
                "SMPP: Password is required.",
            ),
            (
                Kind::Snpp,
                false,
                json!({ "host": "pager.example.com" }),
                json!({}),
                "host",
                "SNPP: Host is required.",
            ),
            (
                Kind::AmazonSns,
                false,
                json!({ "region": "us-east-1", "accessKeyId": "a" }),
                aws_key.clone(),
                "secretAccessKey",
                "Amazon SNS: AWS Secret Access Key is required when using Access Key authentication.",
            ),
            (
                Kind::AwsEndUserMessaging,
                true,
                json!({ "region": "us-east-1", "accessKeyId": "a", "originationIdentity": "+1" }),
                aws_key,
                "originationIdentity",
                "AWS End User Messaging: Origination Identity (phone number ARN or pool ID) is required for voice calls.",
            ),
            (
                Kind::Telnyx,
                false,
                json!({ "messagingProfileId": "m" }),
                json!({ "apiKey": "k" }),
                "apiKey",
                "Telnyx: API Key is required.",
            ),
            (
                Kind::Telnyx,
                true,
                json!({ "fromNumber": "+15551110000", "connectionId": "c" }),
                json!({ "apiKey": "k" }),
                "connectionId",
                "Telnyx: TeXML Application ID (or Connection ID) is required for voice calls.",
            ),
            (
                Kind::Vonage,
                true,
                json!({ "fromNumber": "+15551110000", "applicationId": "a" }),
                json!({ "privateKeyPem": "p" }),
                "privateKeyPem",
                "Vonage: Application ID and Private Key are required for voice calls.",
            ),
            (
                Kind::Plivo,
                false,
                json!({ "authId": "a", "smsPhoneNumbers": "+15551110000" }),
                json!({ "authToken": "t" }),
                "smsPhoneNumbers",
                "Plivo: From Phone Number is required for SMS.",
            ),
            (
                Kind::AzureAcs,
                false,
                json!({ "endpoint": "https://acs.example.com", "fromNumber": "+15551110000" }),
                json!({ "accessKey": "a" }),
                "endpoint",
                "Azure Communication Services: Endpoint URL is required.",
            ),
            (
                Kind::Sinch,
                false,
                json!({ "servicePlanId": "s", "fromNumber": "+15551110000" }),
                json!({ "apiToken": "t" }),
                "apiToken",
                "Sinch: Service Plan ID and API Token are required for SMS.",
            ),
            (
                Kind::SipVoiceGateway,
                true,
                json!({ "gatewayUrl": "https://sip.example.com" }),
                json!({}),
                "gatewayUrl",
                "SIP Voice Gateway: Gateway URL is required.",
            ),
        ] {
            for is_projects in [true, false] {
                let whole = (settings.clone(), secrets.clone());
                assert_eq!(problem(kind, whole, is_projects, is_call), None, "{kind:?}");
                let without = |of: &Value| {
                    let mut left = of.clone();
                    if let Some(left) = left.as_object_mut() {
                        left.remove(lacking);
                    }
                    left
                };
                let lacking = (without(&settings), without(&secrets));
                assert_eq!(
                    problem(kind, lacking, is_projects, is_call).as_deref(),
                    Some(sentence)
                );
            }
        }
    }

    #[test]
    fn a_provider_is_not_asked_for_what_it_cannot_do() {
        let nothing = || (json!({}), json!({}));
        for (kind, is_call, sentence) in [
            (
                TelephonyProviderKind::Snpp,
                true,
                "SNPP (Pager) does not support voice calls.",
            ),
            (
                TelephonyProviderKind::SipVoiceGateway,
                false,
                "SIP Voice Gateway does not support SMS.",
            ),
        ] {
            assert_eq!(
                problem(kind, nothing(), false, is_call).as_deref(),
                Some(sentence)
            );
        }
        assert_eq!(
            problem(TelephonyProviderKind::Twilio, nothing(), false, true),
            None
        );
    }

    /// The server's own role is the installation's: a project that names it would send on it.
    #[test]
    fn a_project_does_not_sign_in_to_aws_as_the_server() {
        let with = |sign_in: &str| {
            let settings = json!({
                "region": "us-east-1",
                "authenticationType": sign_in,
                "roleArn": "arn:aws:iam::123456789012:role/oneuptime",
            });
            (settings, json!({}))
        };
        let sns = TelephonyProviderKind::AmazonSns;
        assert_eq!(problem(sns, with("Server IAM Role"), false, false), None);
        assert_eq!(problem(sns, with("IAM Role"), true, false), None);
        assert_eq!(
            problem(sns, with("Server IAM Role"), true, false).as_deref(),
            Some("Amazon SNS: Project configs cannot use \"Server IAM Role\". Use \"Access Key\" or \"IAM Role\" with a Role ARN.")
        );
        assert_eq!(
            problem(sns, with("IAM Role"), false, false).as_deref(),
            Some("Amazon SNS: Authentication Type must be \"Access Key\" or \"Server IAM Role\".")
        );
    }
}

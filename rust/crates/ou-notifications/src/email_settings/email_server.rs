//! Project & posted `EmailServer` validation and conversion.

use super::*;

// ============================================================================
// The mail server an email is sent with (EmailServer)
// ============================================================================

/// What an email is sent with (Node's `EmailServer`): the server's own settings, or a
/// project's mail server (with its config's `id`). Texts are as Node passes them on:
/// the auth type and the OAuth provider type are whatever the settings name, and are
/// read where they are used.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EmailServer {
    /// The project's `ProjectSmtpConfig` it is, when it is one.
    pub id: Option<String>,
    pub transport_type: MailTransportType,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub secure: Option<bool>,
    pub from_email: String,
    pub from_name: String,
    pub auth_type: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub token_url: Option<String>,
    pub scope: Option<String>,
    pub oauth_provider_type: Option<String>,
    pub api_key: Option<String>,
    pub aws_authentication_type: Option<String>,
    pub aws_access_key_id: Option<String>,
    pub aws_secret_access_key: Option<String>,
    pub aws_region: Option<String>,
    pub aws_role_arn: Option<String>,
    pub aws_role_project_id: Option<String>,
    pub mailgun_domain: Option<String>,
    pub mailgun_region: Option<MailgunRegion>,
}

impl fmt::Debug for EmailServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailServer")
            .field("id", &self.id)
            .field("transport_type", &self.transport_type)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &secret(&self.password))
            .field("secure", &self.secure)
            .field("from_email", &self.from_email)
            .field("from_name", &self.from_name)
            .field("auth_type", &self.auth_type)
            .field("client_id", &self.client_id)
            .field("client_secret", &secret(&self.client_secret))
            .field("token_url", &self.token_url)
            .field("scope", &self.scope)
            .field("oauth_provider_type", &self.oauth_provider_type)
            .field("api_key", &secret(&self.api_key))
            .field("aws_authentication_type", &self.aws_authentication_type)
            .field("aws_access_key_id", &self.aws_access_key_id)
            .field(
                "aws_secret_access_key",
                &secret(&self.aws_secret_access_key),
            )
            .field("aws_region", &self.aws_region)
            .field("aws_role_arn", &self.aws_role_arn)
            .field("aws_role_project_id", &self.aws_role_project_id)
            .field("mailgun_domain", &self.mailgun_domain)
            .field("mailgun_region", &self.mailgun_region)
            .finish()
    }
}

/// Why a project's mail server posted with an email cannot send it.
pub const SMTP_CONFIG_NOT_VALID_MESSAGE: &str = "SMTP Config is not valid";

/// The text JavaScript writes of a posted value (`value.toString()`): an array is its
/// items' texts joined by `,`, a null item among them is empty, and an object is
/// `[object Object]`.
pub(crate) fn js_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_text).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// A posted field as Node reads it: its text (`obj[key]?.toString()`), `None` for a
/// field not posted or null.
pub(super) fn posted(body: &Map<String, Value>, key: &str) -> Option<String> {
    match body.get(key)? {
        Value::Null => None,
        value => Some(js_text(value)),
    }
}

/// Whether JavaScript reads a JSON value as true (`!value` is false).
pub(crate) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Whether a posted field is set, as JavaScript reads one (`!obj[key]` is false).
pub(super) fn posted_is_set(body: &Map<String, Value>, key: &str) -> bool {
    body.get(key).is_some_and(js_truthy)
}

/// Whether a project's mail server posted with an email can send it
/// (`MailService.isSMTPConfigValid`).
pub fn is_posted_email_server_valid(body: &Map<String, Value>) -> bool {
    let transport_type = MailTransportType::from_value(match body.get("SMTP_TRANSPORT_TYPE") {
        Some(Value::String(text)) => Some(text.as_str()),
        _ => None,
    });
    if !posted_is_set(body, "SMTP_EMAIL") {
        return false;
    }
    if !is_valid_email(&posted(body, "SMTP_EMAIL").unwrap_or_default()) {
        return false;
    }
    if !posted_is_set(body, "SMTP_FROM_NAME") {
        return false;
    }
    if transport_type.is_api_key() {
        return is_posted_api_provider_valid(body, transport_type);
    }
    if transport_type == MailTransportType::Smtp {
        if !posted_is_set(body, "SMTP_PORT")
            || !is_valid_port(&posted(body, "SMTP_PORT").unwrap_or_default())
        {
            return false;
        }
        if !posted_is_set(body, "SMTP_HOST")
            || !is_valid_hostname(&posted(body, "SMTP_HOST").unwrap_or_default())
        {
            return false;
        }
    }
    let auth_type = posted_auth_type(body, transport_type);
    if transport_type == MailTransportType::Smtp
        && auth_type != SMTP_AUTH_NONE
        && !posted_is_set(body, "SMTP_USERNAME")
    {
        return false;
    }
    if auth_type == SMTP_AUTH_USERNAME_AND_PASSWORD {
        return posted_is_set(body, "SMTP_PASSWORD");
    }
    if auth_type == SMTP_AUTH_OAUTH {
        return [
            "SMTP_CLIENT_ID",
            "SMTP_CLIENT_SECRET",
            "SMTP_TOKEN_URL",
            "SMTP_SCOPE",
        ]
        .iter()
        .all(|key| posted_is_set(body, key));
    }
    true
}

/// The auth type a posted mail server names: OAuth for Microsoft Graph, else what it
/// posts, else username and password.
pub(super) fn posted_auth_type(
    body: &Map<String, Value>,
    transport_type: MailTransportType,
) -> String {
    if transport_type == MailTransportType::MicrosoftGraph {
        return SMTP_AUTH_OAUTH.to_string();
    }
    match body.get("SMTP_AUTH_TYPE") {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        _ => SMTP_AUTH_USERNAME_AND_PASSWORD.to_string(),
    }
}

/// `isApiProviderConfigValid`.
pub(super) fn is_posted_api_provider_valid(
    body: &Map<String, Value>,
    transport_type: MailTransportType,
) -> bool {
    if transport_type == MailTransportType::AmazonSes {
        let keys: &[&str] = if posted_is_set(body, "SMTP_AWS_ROLE_ARN") {
            &[
                "SMTP_AWS_ROLE_ARN",
                "SMTP_AWS_ROLE_PROJECT_ID",
                "SMTP_ID",
                "SMTP_AWS_REGION",
            ]
        } else {
            &[
                "SMTP_AWS_ACCESS_KEY_ID",
                "SMTP_AWS_SECRET_ACCESS_KEY",
                "SMTP_AWS_REGION",
            ]
        };
        return keys.iter().all(|key| posted_is_set(body, key))
            && is_aws_region(&posted(body, "SMTP_AWS_REGION").unwrap_or_default());
    }
    if !posted_is_set(body, "SMTP_API_KEY") {
        return false;
    }
    transport_type != MailTransportType::Mailgun
        || matches!(body.get("SMTP_MAILGUN_DOMAIN"), Some(Value::String(domain)) if is_mailgun_domain(domain))
}

/// Whether an email's body posts a mail server of its own (`hasMailServerSettingsInBody`):
/// any field whose name starts with `SMTP_`.
pub fn posts_email_server(body: &Map<String, Value>) -> bool {
    body.keys().any(|key| key.starts_with("SMTP_"))
}

/// The project's mail server an email's body posts (`MailService.getEmailServer`), or
/// [`SMTP_CONFIG_NOT_VALID_MESSAGE`].
pub fn posted_email_server(body: &Map<String, Value>) -> Result<EmailServer, IncompleteSettings> {
    if !is_posted_email_server_valid(body) {
        return Err(IncompleteSettings(
            SMTP_CONFIG_NOT_VALID_MESSAGE.to_string(),
        ));
    }
    let transport_type = MailTransportType::from_value(match body.get("SMTP_TRANSPORT_TYPE") {
        Some(Value::String(text)) => Some(text.as_str()),
        _ => None,
    });
    // `obj[key]?.toString() || undefined`.
    let text = |key: &str| posted(body, key).filter(|text| !text.is_empty());
    // `obj[key] ? ... : undefined`: a field JavaScript reads as set.
    let set = |key: &str| {
        posted_is_set(body, key)
            .then(|| posted(body, key))
            .flatten()
    };
    let id = set("SMTP_ID");
    // `new Email(text)`: the address, valid by now, is kept lowercased.
    let from_email = posted(body, "SMTP_EMAIL")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let from_name = posted(body, "SMTP_FROM_NAME").unwrap_or_default();
    if transport_type.is_api_key() {
        let lower_trimmed = |key: &str| {
            text(key)
                .map(|value| value.trim_matches(is_js_space).to_lowercase())
                .filter(|value| !value.is_empty())
        };
        let trimmed_text = |key: &str| {
            text(key)
                .map(|value| value.trim_matches(is_js_space).to_string())
                .filter(|value| !value.is_empty())
        };
        let is_ses = transport_type == MailTransportType::AmazonSes;
        return Ok(EmailServer {
            id,
            transport_type,
            from_email,
            from_name,
            api_key: text("SMTP_API_KEY"),
            aws_access_key_id: text("SMTP_AWS_ACCESS_KEY_ID"),
            aws_secret_access_key: text("SMTP_AWS_SECRET_ACCESS_KEY"),
            aws_region: lower_trimmed("SMTP_AWS_REGION"),
            aws_role_arn: if is_ses {
                trimmed_text("SMTP_AWS_ROLE_ARN")
            } else {
                None
            },
            aws_role_project_id: if is_ses {
                trimmed_text("SMTP_AWS_ROLE_PROJECT_ID")
            } else {
                None
            },
            mailgun_domain: lower_trimmed("SMTP_MAILGUN_DOMAIN"),
            mailgun_region: (transport_type == MailTransportType::Mailgun).then(|| {
                MailgunRegion::from_setting(match body.get("SMTP_MAILGUN_REGION") {
                    Some(Value::String(region)) => Some(region.as_str()),
                    _ => None,
                })
            }),
            ..EmailServer::default()
        });
    }
    // `new Hostname`, `new Port` and `URL.fromString`, in the order Node's literal
    // reads them: the first refused names the error. Microsoft Graph's host and
    // port are read here and nowhere before.
    let host = set("SMTP_HOST")
        .map(|host| hostname_from_text(&host))
        .transpose()
        .map_err(IncompleteSettings)?;
    let port = set("SMTP_PORT")
        .map(|port| port_from_text(&port))
        .transpose()
        .map_err(IncompleteSettings)?;
    let token_url = set("SMTP_TOKEN_URL")
        .map(|url| url_from_string(&url))
        .transpose()
        .map_err(IncompleteSettings)?;
    Ok(EmailServer {
        id,
        transport_type,
        username: text("SMTP_USERNAME"),
        password: text("SMTP_PASSWORD"),
        host,
        port,
        from_email,
        from_name,
        secure: Some(
            matches!(body.get("SMTP_IS_SECURE"), Some(Value::Bool(true)))
                || matches!(body.get("SMTP_IS_SECURE"), Some(Value::String(flag)) if flag == "true"),
        ),
        auth_type: Some(posted_auth_type(body, transport_type)),
        client_id: text("SMTP_CLIENT_ID"),
        client_secret: text("SMTP_CLIENT_SECRET"),
        token_url,
        scope: text("SMTP_SCOPE"),
        oauth_provider_type: match body.get("SMTP_OAUTH_PROVIDER_TYPE") {
            Some(Value::String(kind)) if !kind.is_empty() => Some(kind.clone()),
            _ => None,
        },
        ..EmailServer::default()
    })
}

/// `ProjectAmazonSesAuthenticationType.IamRole`, as stored on `ProjectSMTPConfig`.
pub const PROJECT_AMAZON_SES_IAM_ROLE: &str = "IAM Role";

/// Refusal when a project's Amazon SES IAM Role ARN is missing or invalid
/// (`AMAZON_SES_ROLE_ARN_INVALID`).
pub const AMAZON_SES_ROLE_ARN_INVALID_MESSAGE: &str = "Enter the ARN of an IAM role in your AWS account, such as arn:aws:iam::123456789012:role/OneUptimeSes.";

/// Refusal when a project's Amazon SES IAM Role region is missing or invalid
/// (`AMAZON_SES_ROLE_REGION_REQUIRED`).
pub const AMAZON_SES_ROLE_REGION_REQUIRED_MESSAGE: &str =
    "Enter the AWS Region your sender's identity is verified in, such as us-east-1.";

/// Whether `value` is a valid AWS IAM role ARN (`Common/Types/Cloud/AwsRoleArn.ts`).
pub fn is_aws_role_arn(value: &str) -> bool {
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() != 6 || parts[0] != "arn" || parts[2] != "iam" {
        return false;
    }
    let partition = parts[1];
    let account_id = parts[4];
    let resource = parts[5];
    if !matches!(partition, "aws" | "aws-us-gov" | "aws-cn") {
        return false;
    }
    if !parts[3].is_empty() || account_id.len() != 12 {
        return false;
    }
    if !account_id.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Some(role_path) = resource.strip_prefix("role/") else {
        return false;
    };
    if role_path.is_empty() || resource.len() > 517 || resource.ends_with('/') {
        return false;
    }
    role_path.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'+' | b'=' | b',' | b'.' | b'@' | b'_' | b'-' | b'/')
    })
}

/// Unwraps a OneUptime wire object `{"_type": ..., "value": ...}` if present, else
/// returns `value` as-is.
pub(super) fn unwrap_wire_value(value: &Value) -> &Value {
    if let Some(obj) = value.as_object() {
        if obj.contains_key("_type") {
            if let Some(inner) = obj.get("value") {
                return inner;
            }
        }
    }
    value
}

pub(super) fn row_text(row: &Map<String, Value>, key: &str) -> Option<String> {
    let val = unwrap_wire_value(row.get(key)?);
    match val {
        Value::Null => None,
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(super) fn row_port(
    row: &Map<String, Value>,
    key: &str,
) -> Result<Option<u16>, IncompleteSettings> {
    let Some(raw) = row.get(key) else {
        return Ok(None);
    };
    let val = unwrap_wire_value(raw);
    match val {
        Value::Null => Ok(None),
        Value::Number(n) => {
            let text = n.to_string();
            port_from_text(&text).map(Some).map_err(IncompleteSettings)
        }
        Value::String(s) if !s.is_empty() => {
            port_from_text(s).map(Some).map_err(IncompleteSettings)
        }
        _ => Ok(None),
    }
}

pub(super) fn row_bool(row: &Map<String, Value>, key: &str) -> bool {
    row.get(key)
        .map(unwrap_wire_value)
        .is_some_and(|v| match v {
            Value::Bool(flag) => *flag,
            Value::String(s) => s.eq_ignore_ascii_case("true"),
            _ => false,
        })
}

/// Converts a decrypted `ProjectSMTPConfig` row from PostgreSQL into an [`EmailServer`],
/// matching Node's `ProjectSmtpConfigService.toEmailServer`.
pub fn project_smtp_config_to_email_server(
    row: &Map<String, Value>,
) -> Result<EmailServer, IncompleteSettings> {
    let id = row_text(row, "_id")
        .or_else(|| row_text(row, "id"))
        .ok_or_else(|| IncompleteSettings("Project SMTP config id is not set".to_string()))?;
    let transport_type = MailTransportType::from_value(row_text(row, "transportType").as_deref());
    let from_email = row_text(row, "fromEmail")
        .ok_or_else(|| IncompleteSettings("Project SMTP config from email is not set".to_string()))?
        .to_ascii_lowercase();
    let from_name = row_text(row, "fromName").ok_or_else(|| {
        IncompleteSettings("Project SMTP config from name is not set".to_string())
    })?;

    if transport_type.is_api_key() {
        let base = EmailServer {
            id: Some(id),
            transport_type,
            from_email,
            from_name,
            ..EmailServer::default()
        };
        let require_key = |col: &str, title: &str| -> Result<String, IncompleteSettings> {
            row_text(row, col)
                .map(|s| s.trim_matches(is_js_space).to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    IncompleteSettings(format!("Project SMTP config {title} is not set"))
                })
        };
        return match transport_type {
            MailTransportType::AmazonSes => {
                if row_text(row, "amazonSesAuthenticationType").as_deref()
                    == Some(PROJECT_AMAZON_SES_IAM_ROLE)
                {
                    let role_arn = row_text(row, "amazonSesRoleArn")
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default();
                    let region = row_text(row, "amazonSesRegion")
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    let project_id = row_text(row, "projectId").unwrap_or_default();
                    if !is_aws_role_arn(&role_arn) {
                        return Err(IncompleteSettings(
                            AMAZON_SES_ROLE_ARN_INVALID_MESSAGE.to_string(),
                        ));
                    }
                    if region.is_empty() || !is_aws_region(&region) {
                        return Err(IncompleteSettings(
                            AMAZON_SES_ROLE_REGION_REQUIRED_MESSAGE.to_string(),
                        ));
                    }
                    if project_id.is_empty() {
                        return Err(IncompleteSettings(
                            "This SMTP config was read without its project, so its Amazon SES role cannot be signed in to.".to_string(),
                        ));
                    }
                    return Ok(EmailServer {
                        aws_role_arn: Some(role_arn),
                        aws_role_project_id: Some(project_id),
                        aws_region: Some(region),
                        ..base
                    });
                }
                let access_key_id =
                    require_key("amazonSesAccessKeyId", "Amazon SES Access Key ID")?;
                let secret_access_key =
                    require_key("amazonSesSecretAccessKey", "Amazon SES Secret Access Key")?;
                let region = row_text(row, "amazonSesRegion")
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        IncompleteSettings(
                            "Project SMTP config Amazon SES Region is not set".to_string(),
                        )
                    })?;
                if !is_aws_region(&region) {
                    let short: String = region.chars().take(40).collect();
                    return Err(IncompleteSettings(format!(
                        "Project SMTP config Amazon SES Region \"{short}\" is not an AWS Region. Use a code such as us-east-1."
                    )));
                }
                Ok(EmailServer {
                    aws_access_key_id: Some(access_key_id),
                    aws_secret_access_key: Some(secret_access_key),
                    aws_region: Some(region),
                    ..base
                })
            }
            MailTransportType::SendGrid => Ok(EmailServer {
                api_key: Some(require_key("sendgridApiKey", "SendGrid API Key")?),
                ..base
            }),
            MailTransportType::Mailgun => {
                let api_key = require_key("mailgunApiKey", "Mailgun API Key")?;
                let domain = row_text(row, "mailgunDomain")
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        IncompleteSettings(
                            "Project SMTP config Mailgun Domain is not set".to_string(),
                        )
                    })?;
                if !is_mailgun_domain(&domain) {
                    let short: String = domain.chars().take(60).collect();
                    return Err(IncompleteSettings(format!(
                        "Project SMTP config Mailgun Domain \"{short}\" is not a domain. Use the sending domain as Mailgun lists it, such as mg.example.com."
                    )));
                }
                let region = MailgunRegion::from_setting(row_text(row, "mailgunRegion").as_deref());
                Ok(EmailServer {
                    api_key: Some(api_key),
                    mailgun_domain: Some(domain),
                    mailgun_region: Some(region),
                    ..base
                })
            }
            MailTransportType::Postmark => Ok(EmailServer {
                api_key: Some(require_key(
                    "postmarkServerToken",
                    "Postmark Server API Token",
                )?),
                ..base
            }),
            MailTransportType::Resend => Ok(EmailServer {
                api_key: Some(require_key("resendApiKey", "Resend API Key")?),
                ..base
            }),
            MailTransportType::Smtp | MailTransportType::MicrosoftGraph => {
                Err(IncompleteSettings(format!(
                    "Project SMTP config transport \"{}\" does not send through an HTTP API.",
                    transport_type.as_str()
                )))
            }
        };
    }

    let auth_type = if transport_type == MailTransportType::MicrosoftGraph {
        SMTP_AUTH_OAUTH.to_string()
    } else {
        row_text(row, "authType").unwrap_or_else(|| SMTP_AUTH_USERNAME_AND_PASSWORD.to_string())
    };

    let hostname = row_text(row, "hostname");
    let port = row_port(row, "port")?;

    if transport_type == MailTransportType::Smtp {
        if hostname.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config host is not set".to_string(),
            ));
        }
        if port.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config port is not set".to_string(),
            ));
        }
    }

    let username = row_text(row, "username");
    let password = row_text(row, "password");
    let client_id = row_text(row, "clientId");
    let client_secret = row_text(row, "clientSecret");
    let token_url_raw = row_text(row, "tokenUrl");
    let scope = row_text(row, "scope");

    if auth_type == SMTP_AUTH_USERNAME_AND_PASSWORD {
        if username.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config username is not set".to_string(),
            ));
        }
        if password.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config password is not set".to_string(),
            ));
        }
    } else if auth_type == SMTP_AUTH_OAUTH {
        if transport_type == MailTransportType::Smtp && username.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config username (email address) is not set for OAuth".to_string(),
            ));
        }
        if client_id.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config OAuth Client ID is not set".to_string(),
            ));
        }
        if client_secret.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config OAuth Client Secret is not set".to_string(),
            ));
        }
        if token_url_raw.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config OAuth Token URL is not set".to_string(),
            ));
        }
        if scope.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config OAuth Scope is not set".to_string(),
            ));
        }
    }

    let host = hostname
        .map(|h| hostname_from_text(&h))
        .transpose()
        .map_err(IncompleteSettings)?;
    let token_url = token_url_raw
        .map(|u| url_from_string(&u))
        .transpose()
        .map_err(IncompleteSettings)?;

    Ok(EmailServer {
        id: Some(id),
        transport_type,
        host,
        port,
        username,
        password,
        from_email,
        from_name,
        secure: Some(row_bool(row, "secure")),
        auth_type: Some(auth_type),
        client_id,
        client_secret,
        token_url,
        scope,
        oauth_provider_type: row_text(row, "oauthProviderType"),
        ..EmailServer::default()
    })
}

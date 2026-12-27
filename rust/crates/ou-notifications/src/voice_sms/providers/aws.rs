//! AWS End User Messaging and Amazon SNS (Node `Providers/Aws/*`).

use chrono::Utc;
use ou_http_kit::{sign_aws_request, AwsSignInput};
use percent_encoding::{utf8_percent_encode, AsciiSet};
use serde_json::{json, Value};

use super::asker::{signed_headers, Answer, Purpose};
use super::{missing, object, Message, Request};
use crate::aws_credentials::read_xml_element;
use crate::aws_sign_in::{Asked, AwsSignIn};
use crate::aws_sts::{is_valid_aws_iam_role_arn, AwsCredentials, AwsSignInError, AwsStsClient};
use crate::email_settings::is_aws_region;
use crate::voice_sms::{
    build_polly_ssml, resolve_polly_voice_id, AlternativeProviderConfig,
    AlternativeTelephonyDispatcher, ProviderOwner, TelephonyError, TelephonyProviderKind,
    PATH_SEGMENT,
};

/// What AWS wants escaped in a form: all but letters, digits, `-`, `_`, `.` and `~`.
const FORM_VALUE: &AsciiSet = &PATH_SEGMENT.remove(b'.');

/// A request to one of AWS's services, before it is signed.
struct Unsigned {
    service: &'static str,
    headers: Vec<(&'static str, String)>,
    body: String,
}

/// What AWS answers `message`. A request that it refused for its credentials did nothing, so a
/// call is asked for again too.
pub(super) async fn ask(
    dispatcher: &AlternativeTelephonyDispatcher,
    message: &Message<'_>,
    purpose: Purpose,
) -> Result<Answer, TelephonyError> {
    let (region, sign_in) = sign_in_of(message, &dispatcher.aws)?;
    let unsigned = match message.config.kind {
        TelephonyProviderKind::AmazonSns => sns(message)?,
        _ => end_user_messaging(message)?,
    };
    let (asker, region, unsigned) = (&dispatcher.asker, region.as_str(), &unsigned);
    let ask = |keys: AwsCredentials| async move {
        let outcome = match signed(message, region, &keys, unsigned) {
            Ok(request) => {
                super::ask(asker, message.config, message.is_call, purpose, request).await
            }
            Err(error) => Err(error),
        };
        let refusal = outcome.as_ref().ok().filter(|it| !it.status.is_success());
        Asked {
            refused_with: refusal.and_then(refusal_code).unwrap_or_default(),
            outcome,
        }
    };
    sign_in.ask(region, ask).await
}

/// The code AWS refuses a request with: End User Messaging says it in JSON, SNS in XML.
fn refusal_code(answer: &Answer) -> Option<String> {
    let json: Value = serde_json::from_str(&answer.text).unwrap_or_default();
    let Some(kind) = json.get("__type").and_then(Value::as_str) else {
        return read_xml_element(&answer.text, "Code");
    };
    // `com.amazon.coral.service#ExpiredTokenException`
    kind.rsplit('#').next().map(str::to_owned)
}

/// The Region a message is sent in, and what its request is signed with: the settings' own access
/// key, the project's role, or, for the server's settings alone, the server's own identity.
fn sign_in_of(
    message: &Message<'_>,
    sts: &AwsStsClient,
) -> Result<(String, AwsSignIn), TelephonyError> {
    let label = message.name();
    let refused = |why: &str| Err(TelephonyError::Validation(format!("{label}: {why}")));
    let Some(region) = message
        .setting("region")
        .map(|region| region.to_lowercase())
    else {
        return refused("AWS Region is required.");
    };
    if !is_aws_region(&region) {
        return refused(&format!("\"{region}\" is not a valid AWS Region code."));
    }
    let way = message.setting("authenticationType").unwrap_or_default();
    let role = message.setting("roleArn");
    let sign_in = match (way.as_str(), &message.config.owner, role) {
        ("Server IAM Role", ProviderOwner::Project { .. }, _) => {
            return refused(
                "Project configs cannot use \"Server IAM Role\". Use \"Access Key\" or \"IAM Role\" with a Role ARN.",
            );
        }
        ("Server IAM Role", ProviderOwner::Server, _)
        | ("IAM Role", ProviderOwner::Server, None) => AwsSignIn::Server(sts.clone()),
        ("IAM Role", ProviderOwner::Project { .. }, None) => {
            return refused("IAM Role ARN is required when using IAM Role authentication.");
        }
        ("IAM Role", _, Some(arn)) if !is_valid_aws_iam_role_arn(&arn) => {
            return refused("IAM Role ARN is not valid.");
        }
        ("IAM Role", ProviderOwner::Server, Some(_)) => {
            return refused(
                "Cross-account IAM Role ARN requires a project scope; use \"Server IAM Role\" for server-level credentials.",
            );
        }
        (
            "IAM Role",
            ProviderOwner::Project {
                project_id,
                config_id,
            },
            Some(role_arn),
        ) => AwsSignIn::ProjectRole {
            sts: sts.clone(),
            project_id: project_id.clone(),
            config_id: config_id.clone().unwrap_or_else(|| "default".to_owned()),
            role_arn,
            checks_afresh: false,
        },
        _ => {
            let key = message.setting("accessKeyId");
            let Some((access_key_id, secret_access_key)) =
                key.zip(message.secret("secretAccessKey"))
            else {
                return refused("AWS Access Key ID and Secret Access Key are required.");
            };
            AwsSignIn::AccessKey(AwsCredentials {
                access_key_id,
                secret_access_key,
                session_token: message.secret("sessionToken"),
                expires_at: None,
            })
        }
    };
    Ok((region, sign_in))
}

impl From<AwsSignInError> for TelephonyError {
    fn from(error: AwsSignInError) -> Self {
        let words = of_messages(&error.message);
        if error.is_retryable {
            Self::NotReached(words)
        } else {
            Self::Validation(words)
        }
    }
}

/// What is said of an IAM role that email goes out through, said of SMS and calls.
fn of_messages(sentence: &str) -> String {
    sentence
        .replace("send email through", "send messages through")
        .replace("project's email", "project's messages")
        .replace("Amazon SES", "AWS")
        .replace("email", "message")
}

/// `unsigned`, signed with `keys` for `region`.
fn signed(
    message: &Message<'_>,
    region: &str,
    keys: &AwsCredentials,
    unsigned: &Unsigned,
) -> Result<Request, TelephonyError> {
    let domain = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    let host = format!("{}.{region}.{domain}", unsigned.service);
    let headers: Vec<(&str, &str)> = unsigned
        .headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let signed = sign_aws_request(&AwsSignInput {
        method: "POST",
        host: &host,
        path: "/",
        query: &[],
        headers: &headers,
        body: unsigned.body.as_bytes(),
        access_key_id: &keys.access_key_id,
        secret_access_key: &keys.secret_access_key,
        session_token: keys.session_token.as_deref(),
        region,
        service: unsigned.service,
        now: Utc::now(),
    });
    let headers = signed_headers(message.name(), signed)?;
    Request::to(
        &format!("https://{host}/"),
        headers,
        Some(unsigned.body.clone()),
    )
}

/// The voice the settings choose for calls.
fn chosen_voice(config: &AlternativeProviderConfig) -> Option<String> {
    config.saved.first_setting(&["voiceId", "callVoice"])
}

/// Whether Polly reads out a call in `language`: it has a voice for it, and the settings choose
/// no other.
pub(super) fn has_voice_for(config: &AlternativeProviderConfig, language: &str) -> bool {
    let theirs = resolve_polly_voice_id(None, Some(language));
    let is_chosen = chosen_voice(config).is_none_or(|voice| voice.eq_ignore_ascii_case(&theirs));
    is_chosen && theirs != resolve_polly_voice_id(None, None)
}

/// An SMS or a call through AWS End User Messaging. Its reports come by way of the configuration
/// set, and name the message's log in their context.
fn end_user_messaging(message: &Message<'_>) -> Result<Unsigned, TelephonyError> {
    let saved = &message.config.saved;
    let context = |name: &str| {
        let log = message.config.call_id.as_deref()?;
        Some(object([(name, Some(json!(log)))]))
    };
    let configuration_set = message.setting("configurationSetName").map(Value::from);
    let (action, body) = if message.is_call {
        let sender = saved.first_setting(&["voiceOriginationIdentity", "originationIdentity"]);
        let Some(sender) = sender else {
            return Err(missing(
                "AWS End User Messaging: Origination Identity (phone number or pool ARN) is required for voice calls.",
            ));
        };
        let voice = chosen_voice(message.config);
        let body = object([
            ("DestinationPhoneNumber", Some(json!(message.to))),
            ("OriginationIdentity", Some(json!(sender))),
            ("MessageBody", Some(json!(build_polly_ssml(message.text)))),
            ("MessageBodyTextType", Some(json!("SSML"))),
            (
                "VoiceId",
                Some(json!(resolve_polly_voice_id(
                    voice.as_deref(),
                    Some(message.language())
                ))),
            ),
            ("ConfigurationSetName", configuration_set),
            (
                "MaxPricePerMinute",
                message.setting("maxPricePerMinute").map(Into::into),
            ),
            ("Context", context("oneuptimeCallLogId")),
        ]);
        ("SendVoiceMessage", body)
    } else {
        let kind = message.setting("messageType");
        let body = object([
            ("DestinationPhoneNumber", Some(json!(message.to))),
            ("MessageBody", Some(json!(message.text))),
            (
                "MessageType",
                Some(json!(kind.as_deref().unwrap_or("TRANSACTIONAL"))),
            ),
            (
                "OriginationIdentity",
                message.setting("originationIdentity").map(Into::into),
            ),
            ("ConfigurationSetName", configuration_set),
            ("MaxPrice", message.setting("maxPrice").map(Into::into)),
            ("Context", context("oneuptimeSmsLogId")),
        ]);
        ("SendTextMessage", body)
    };
    Ok(Unsigned {
        service: "sms-voice",
        headers: vec![
            ("Content-Type", "application/x-amz-json-1.0".to_owned()),
            ("X-Amz-Target", format!("PinpointSMSVoiceV2.{action}")),
        ],
        body: body.to_string(),
    })
}

/// An SMS through Amazon SNS. AWS sends one that names no kind as the account's default, which
/// is advertising unless somebody changed it.
fn sns(message: &Message<'_>) -> Result<Unsigned, TelephonyError> {
    if message.is_call {
        return Err(missing(
            "Amazon SNS supports SMS delivery only, not voice calls.",
        ));
    }
    let kind = message.setting("smsType");
    let attributes = [
        (
            "SMSType",
            "String",
            Some(kind.unwrap_or_else(|| "Transactional".to_owned())),
        ),
        ("SenderID", "String", message.setting("senderId")),
        ("MaxPrice", "Number", message.setting("maxPrice")),
    ];
    let mut parameters = vec![
        ("Action".to_owned(), "Publish".to_owned()),
        ("Version".to_owned(), "2010-03-31".to_owned()),
        ("PhoneNumber".to_owned(), message.to.to_owned()),
        ("Message".to_owned(), message.text.to_owned()),
    ];
    let given = attributes
        .into_iter()
        .filter_map(|(name, kind, value)| Some((name, kind, value?)));
    for (at, (name, kind, value)) in given.enumerate() {
        let entry = format!("MessageAttributes.entry.{}", at + 1);
        parameters.extend([
            (format!("{entry}.Name"), format!("AWS.SNS.SMS.{name}")),
            (format!("{entry}.Value.DataType"), kind.to_owned()),
            (format!("{entry}.Value.StringValue"), value),
        ]);
    }
    parameters.sort();
    let encoded = |text: &str| utf8_percent_encode(text, FORM_VALUE).to_string();
    let body = parameters
        .iter()
        .map(|(name, value)| format!("{}={}", encoded(name), encoded(value)))
        .collect::<Vec<_>>()
        .join("&");
    let form = "application/x-www-form-urlencoded; charset=utf-8";
    Ok(Unsigned {
        service: "sns",
        headers: vec![("Content-Type", form.to_owned())],
        body,
    })
}

/// The ID Amazon SNS gives an SMS in the XML it answers.
pub(super) fn message_id(answer: &str) -> Option<String> {
    let (_, after) = answer.split_once("<MessageId>")?;
    let (id, _) = after.split_once('<')?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aws_sts::{
        AMAZON_SES_ROLE_CHECK_FAILED, AMAZON_SES_ROLE_IN_SERVER_ACCOUNT,
        AMAZON_SES_ROLE_NO_SERVER_IDENTITY, AMAZON_SES_ROLE_SIGN_IN_RATE_LIMITED,
        AMAZON_SES_ROLE_WITHOUT_EXTERNAL_ID,
    };

    #[test]
    fn a_role_s_refusal_speaks_of_messages_and_not_of_email() {
        for (sentence, expected) in [
            (
                AMAZON_SES_ROLE_SIGN_IN_RATE_LIMITED,
                "AWS asked OneUptime to slow down while it signed in to this config's IAM role, so the message was not sent. OneUptime signs in again for the next message.",
            ),
            (
                AMAZON_SES_ROLE_CHECK_FAILED,
                "OneUptime could not check that this config's IAM role requires its external ID, so it does not send through it. Check that the Role ARN is right, then send a test message.",
            ),
            (
                AMAZON_SES_ROLE_NO_SERVER_IDENTITY,
                "This OneUptime has no AWS identity to sign in to a role with, so it cannot send through this config's IAM role. Sign in to AWS with an access key instead.",
            ),
            (
                AMAZON_SES_ROLE_WITHOUT_EXTERNAL_ID,
                "This role lets OneUptime sign in without this config's external ID, so any project that knows its ARN could send messages through your AWS account. OneUptime does not send through it until you add the sts:ExternalId condition of this config's trust policy to the role.",
            ),
            (
                AMAZON_SES_ROLE_IN_SERVER_ACCOUNT,
                "This role is in this OneUptime's own AWS account, which OneUptime never sends a project's messages through. Create the role in your own AWS account.",
            ),
        ] {
            assert_eq!(of_messages(sentence), expected);
        }
    }
}

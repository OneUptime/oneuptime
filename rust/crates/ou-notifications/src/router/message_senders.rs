//! What an SMS, or a call, posted to `/sms/send` or `/call/make-call` goes out through (Node's
//! `SmsService` and `CallService`): the account it was posted with, the project's configuration
//! it names, or else what the server's own messages go out through.

use std::sync::Arc;

use ou_db_pg::typed_values::refused_value;
use ou_db_pg::DbError;
use serde_json::Value;

use super::alt_callbacks::parse_custom_provider_config;
use super::stores::ProjectCallSmsConfigRecord;
use super::{body_wire_str, send_checks, unwrap_wire_string, NotificationRouterState};
use crate::telephony_config::{SentThrough, ServerTelephonyConfig};
use crate::twilio_numbers::{PassedOver, TwilioNumbers, TwilioUse};
use crate::voice_sms::{ProviderOwner, Sender, TwilioAccount, TwilioClient, TwilioSender};

/// Why a message goes out through nothing.
#[derive(Debug)]
pub(super) enum NoSender {
    /// What is said of it: in its log, on its page, and to whoever posted it.
    Because(String),
    /// The settings could not be read, so nobody knows.
    Unread(DbError),
}

impl From<String> for NoSender {
    fn from(why: String) -> Self {
        Self::Because(why)
    }
}

impl From<DbError> for NoSender {
    fn from(error: DbError) -> Self {
        Self::Unread(error)
    }
}

/// What the SMS to `to` that was posted as `body`, or the call, goes out through.
pub(super) async fn sender_of(
    state: &NotificationRouterState,
    body: &Value,
    to: &str,
    is_call: bool,
) -> Result<Sender, NoSender> {
    if let Some(custom) = parse_custom_provider_config(body) {
        return Ok(Sender::Other(Box::new(custom)));
    }
    let named = body_wire_str(
        body,
        &["projectCallSmsConfigId", "project_call_sms_config_id"],
    );
    let own = match (named, &state.data_store) {
        (Some(id), Some(store)) => store.find_call_sms_config(&id).await?,
        _ => None,
    };
    let own = match own {
        Some(own) => Some(own),
        None => posted_twilio_config(body)?,
    };
    let mut passed_over = None;
    if let Some(own) = own {
        if let Some(sender) = own.sender(to, is_call)? {
            return Ok(sender);
        }
        passed_over = Some(PassedOver {
            used_for: own.numbers().used_for,
            is_status_pages: body_wire_str(body, &["statusPageId", "status_page_id"]).is_some(),
        });
    }
    let server = match &state.data_store {
        Some(store) => store.load_server_telephony_config().await?,
        None => ServerTelephonyConfig::default(),
    };
    let mut sender = servers_sender(state, &server, to, is_call, passed_over)?;
    if let (true, Some(projects)) = (is_call, &state.project_sends) {
        let project_id = send_checks::project_of(body);
        projects
            .speak_for_project(&server, &mut sender, project_id.as_deref())
            .await;
    }
    Ok(sender)
}

/// What an SMS to `to`, or a call, goes out through on the server's own settings.
pub(super) fn servers_sender(
    state: &NotificationRouterState,
    server: &ServerTelephonyConfig,
    to: &str,
    is_call: bool,
    passed_over: Option<PassedOver>,
) -> Result<Sender, String> {
    let (SentThrough::Twilio, Some(stand_in)) = (server.channel(is_call), &state.twilio_client)
    else {
        return server.sender(to, is_call, passed_over);
    };
    Ok(Sender::Twilio(Box::new(TwilioSender {
        account: TwilioAccount {
            owner: ProviderOwner::Server,
            account_sid: stand_in.account_sid.clone(),
            auth_token: stand_in.auth_token.clone(),
            numbers: TwilioNumbers {
                primary: Some(stand_in.from_number.clone()),
                ..TwilioNumbers::default()
            },
            call_voice: None,
        },
        from: stand_in.from_number.clone(),
    })))
}

/// What asks Twilio for `sender`.
pub(super) fn twilio_client(
    state: &NotificationRouterState,
    sender: &TwilioSender,
) -> Arc<TwilioClient> {
    match &state.twilio_client {
        Some(stand_in) if sender.account.owner == ProviderOwner::Server => Arc::clone(stand_in),
        _ => Arc::new(sender.client(state.twilio_api_base_url_override.clone())),
    }
}

/// The project's own Twilio account a message was posted with (`TwilioConfigJSON.fromJSON`). One
/// that cannot be read is refused: on the server's account, the project would pay for a message
/// it chose its own account for.
fn posted_twilio_config(body: &Value) -> Result<Option<ProjectCallSmsConfigRecord>, String> {
    let posted = body
        .get("customTwilioConfig")
        .or_else(|| body.get("custom_twilio_config"));
    let Some(posted) = posted.filter(|posted| !posted.is_null()) else {
        return Ok(None);
    };
    let Some(posted) = posted.as_object() else {
        return Err("The Twilio config sent is not an object.".to_owned());
    };
    let text = |names: &[&str]| {
        let mut texts = names
            .iter()
            .map(|name| unwrap_wire_string(posted.get(*name)));
        texts.find_map(|text| text)
    };
    let list = |name: &str| match posted.get(name) {
        Some(Value::Array(numbers)) => {
            let numbers = numbers
                .iter()
                .filter_map(|number| unwrap_wire_string(Some(number)));
            Some(numbers.collect::<Vec<_>>().join(","))
        }
        one => unwrap_wire_string(one),
    };
    let used_for = text(&["use"]);
    if let Some(unknown) = used_for
        .as_deref()
        .filter(|used_for| TwilioUse::read(Some(used_for)).stored() != *used_for)
    {
        return Err(format!(
            "The Twilio config sent says it is used for \"{}\", which is not one of \"Calls and \
             SMS\", \"SMS only\" or \"Calls only\".",
            refused_value(unknown)
        ));
    }
    let config = ProjectCallSmsConfigRecord {
        id: text(&["projectCallSmsConfigId"]).unwrap_or_default(),
        project_id: send_checks::project_of(body).unwrap_or_default(),
        used_for,
        twilio_account_sid: text(&["accountSid", "accountSID"]),
        twilio_auth_token: text(&["authToken"]),
        twilio_primary_phone_number: text(&["primaryPhoneNumber", "phoneNumber"]),
        twilio_secondary_phone_numbers: list("secondaryPhoneNumbers"),
        twilio_sms_phone_numbers: list("smsPhoneNumbers"),
        twilio_call_voice: text(&["callVoice"]),
        ..ProjectCallSmsConfigRecord::default()
    };
    let numbers = config.numbers();
    let has_account = config.twilio_account_sid.is_some() && config.twilio_auth_token.is_some();
    if !has_account || (numbers.used_for != TwilioUse::SmsOnly && numbers.primary.is_none()) {
        return Err(
            "The Twilio config sent has no account SID, auth token or primary phone number."
                .to_owned(),
        );
    }
    if !numbers.are_enough() {
        return Err(
            "The Twilio config sent is used for SMS only and has no SMS phone numbers.".to_owned(),
        );
    }
    Ok(Some(config))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_posted_twilio_account_is_read_whole_or_refused() -> Result<(), String> {
        assert!(posted_twilio_config(&json!({ "to": "+14155550100" }))?.is_none());
        assert!(posted_twilio_config(&json!({ "customTwilioConfig": null }))?.is_none());
        let posted = |config: Value| posted_twilio_config(&json!({ "customTwilioConfig": config }));
        let read = posted(json!({
            "accountSid": "AC1",
            "authToken": "token",
            "use": "SMS only",
            "smsPhoneNumbers": ["+14155550123", { "_type": "Phone", "value": "+447700900123" }],
        }))?
        .ok_or("no config")?;
        let sender = read.sender("+447911123456", false)?.ok_or("no sender")?;
        assert!(sender.is_projects());
        assert_eq!(
            sender.from_number("+447911123456", false).as_deref(),
            Some("+447700900123")
        );
        assert!(read.sender("+447911123456", true)?.is_none());

        // An older sender writes a list as one text.
        let read = posted(json!({
            "accountSid": "AC1",
            "authToken": "token",
            "primaryPhoneNumber": "+14155550100",
            "secondaryPhoneNumbers": "+447700900123,+4915112345678",
        }))?
        .ok_or("no config")?;
        assert_eq!(read.numbers().secondary.len(), 2);

        for (config, why) in [
            (json!("AC1"), "is not an object."),
            (
                json!({ "accountSid": "AC1", "authToken": "token" }),
                "has no account SID, auth token or primary phone number.",
            ),
            (
                json!({ "accountSid": "AC1", "authToken": "token", "use": "SMS only" }),
                "is used for SMS only and has no SMS phone numbers.",
            ),
            (
                json!({ "accountSid": "AC1", "authToken": "token", "use": "pagers" }),
                "says it is used for \"pagers\", which is not one of \"Calls and SMS\", \"SMS only\" or \"Calls only\".",
            ),
        ] {
            let refused = posted(config).err();
            assert_eq!(refused, Some(format!("The Twilio config sent {why}")));
        }
        Ok(())
    }
}

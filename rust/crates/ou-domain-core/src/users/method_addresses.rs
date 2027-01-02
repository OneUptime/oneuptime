//! The email address or phone number an administrator writes down for somebody else's
//! notification method, checked before anything is written (Node's
//! `UserNotificationMethodAdminService.addMethodForUser` and `replaceMethodForUser`).

use super::*;
use ou_config::js;
use ou_db_pg::typed_values;

/// Whose notification method it is, and in which project.
#[derive(Clone, Copy)]
pub(super) struct MethodOwner<'a> {
    pub(super) project_id: &'a str,
    pub(super) user_id: &'a str,
}

/// The address the request gives a method of `kind`, as the method keeps it. One that is none is
/// refused, and one that looks like another the person has: an administrator sees them masked and
/// could not tell the two apart. `replaced` is the method whose address it takes the place of.
pub(super) async fn read_new_address(
    state: &CoreDomainState,
    payload: &Map<String, Value>,
    kind: VerificationChannelKind,
    label: &str,
    person: MethodOwner<'_>,
    replaced: Option<&str>,
) -> Result<String, DomainError> {
    let typed = payload
        .get("value")
        .or_else(|| payload.get("address"))
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| DomainError::BadData("value is required.".to_string()))?;
    let is_email = kind == VerificationChannelKind::Email;
    let address = if is_email {
        typed_values::email(typed)
    } else {
        typed_values::phone(typed)
    }
    .map_err(DomainError::BadData)?;

    let mask = mask_identifier(&address, is_email);
    let standing = state
        .store
        .list_notification_channels_for_user(person.project_id, person.user_id)
        .await?;
    let looks_the_same = standing.iter().any(|method| {
        method.kind == kind
            && !replaced.is_some_and(|id| method.id.eq_ignore_ascii_case(id))
            && mask_identifier(&method.address, is_email) == mask
    });
    if looks_the_same {
        let another = if replaced.is_some() { "another" } else { "a" };
        return Err(DomainError::BadData(format!(
            "This user already has {another} {label} notification method that looks like {mask}."
        )));
    }
    Ok(address)
}

/// Refuses the code that is sent to `method` once an administrator saved it, where it cannot be
/// sent or not so soon: the address it has waits for its next code as long as when that is asked
/// for. A new one is sent a code at once, and is counted with those the person adds themselves
/// (`ou_base_api`'s `NotificationMethodAddLimit`).
pub(super) async fn assert_code_may_be_sent_now(
    state: &CoreDomainState,
    method: &NotificationChannelRecord,
    is_new_address: bool,
    client_ip: &str,
) -> Result<(), DomainError> {
    assert_code_can_be_sent(state, method).await?;
    if !is_new_address {
        let sent_at_ms = method.verification_code_sent_at_ms;
        let asked = "requesting another verification code";
        return assert_resend_cooldown_is_over(state, sent_at_ms, state.now_ms(), asked);
    }
    let channel = method.kind.route_prefix();
    let channel_key =
        VerificationCodeRateLimit::resolve_channel_key(channel, Some(&method.project_id));
    let bucket = VerificationCodeRateLimitBucket::Add;
    count_verification(state, bucket, &channel_key, &method.user_id, client_ip).await
}

/// Refuses a method no code can be sent to as its project stands (`onBeforeCreate` of Node's
/// `UserSmsService` and the services like it). Asked before the method is written: nobody could
/// verify it.
pub(super) async fn assert_code_can_be_sent(
    state: &CoreDomainState,
    method: &NotificationChannelRecord,
) -> Result<(), DomainError> {
    match compute_cannot_send_reason(state, method).await? {
        Some(reason) => Err(DomainError::BadData(reason)),
        None => Ok(()),
    }
}

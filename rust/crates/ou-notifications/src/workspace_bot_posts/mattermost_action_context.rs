//! HMAC-SHA256 signed context for Mattermost interactive buttons, menus, and dialogs
//! (Node's `MattermostActionContext.ts`).
//!
//! Mattermost strips `integration.context` before sending posts to clients and POSTs it back
//! unsigned when a button is pressed or a dialog is submitted. Signing the context with a
//! purpose-derived key (`TokenSigningKey.deriveKey("mattermost-integration-action-context")`)
//! bound to `teamId` (and `channelId` for direct messages) prevents forged interactive requests.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_crypto::{constant_time_eq_bytes, derive_purpose_key, hmac_sha256_bytes};
use serde_json::{json, Map, Value};

const CONTEXT_VERSION: u64 = 1;
const SIGNING_KEY_LABEL: &str = "mattermost-integration-action-context";
/// Maximum actions carried in one signed Mattermost action context (`MAX_ACTIONS_PER_CONTEXT`).
pub const MAX_MATTERMOST_ACTIONS_PER_CONTEXT: usize = 25;
const MAX_ACTION_ID_LENGTH: usize = 100;
const MAX_ACTION_VALUE_LENGTH: usize = 2000;

/// One signed action carried on a Mattermost button or menu option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MattermostAction {
    /// Action identifier matching Slack/Teams buttons (e.g. `AcknowledgeIncident`, `AddIncidentNote`).
    pub action_id: String,
    /// Action payload value (typically the record UUID).
    pub value: String,
}

/// Signed payload embedded in a Mattermost button/menu `integration.context` or dialog `state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MattermostSignedActions {
    /// 26-character Mattermost team ID the message belongs to.
    pub team_id: String,
    /// Optional 26-character Mattermost DM channel ID (for direct messages outside a team).
    pub channel_id: Option<String>,
    /// 1..=25 signed actions.
    pub actions: Vec<MattermostAction>,
}

/// Verified action extracted from an inbound `/api/mattermost/interactive` or `/dialog` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MattermostPressedAction {
    /// 26-character Mattermost team ID bound to the signature.
    pub team_id: String,
    /// Optional 26-character DM channel ID bound to the signature.
    pub channel_id: Option<String>,
    /// Verified action identifier.
    pub action_id: String,
    /// Verified action value.
    pub value: String,
}

/// Whether `value` is a canonical 26-character lowercase alphanumeric Mattermost ID.
pub fn is_valid_mattermost_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn validate_actions(actions: &[MattermostAction]) -> Result<(), &'static str> {
    if actions.is_empty() || actions.len() > MAX_MATTERMOST_ACTIONS_PER_CONTEXT {
        return Err("A Mattermost action context holds 1 to 25 actions.");
    }
    for action in actions {
        if action.action_id.is_empty()
            || action.action_id.len() > MAX_ACTION_ID_LENGTH
            || action.value.len() > MAX_ACTION_VALUE_LENGTH
        {
            return Err("A Mattermost action is not valid.");
        }
    }
    Ok(())
}

fn sign_actions(token_signing_key: &str, data: &MattermostSignedActions) -> String {
    let pairs: Vec<Value> = data
        .actions
        .iter()
        .map(|a| json!([a.action_id, a.value]))
        .collect();
    let mut fields = vec![json!(CONTEXT_VERSION), json!(data.team_id), json!(pairs)];
    if let Some(ch) = data.channel_id.as_deref() {
        fields.push(json!(ch));
    }
    let payload = Value::Array(fields).to_string();
    let derived = derive_purpose_key(token_signing_key, SIGNING_KEY_LABEL);
    let mac = hmac_sha256_bytes(&derived, payload.as_bytes());
    URL_SAFE_NO_PAD.encode(mac)
}

/// Builds a signed `integration.context` JSON object for Mattermost buttons/menus
/// (`MattermostActionContext.toContext`).
pub fn sign_mattermost_action_context(
    token_signing_key: &str,
    data: &MattermostSignedActions,
) -> Result<Value, &'static str> {
    if token_signing_key.is_empty() {
        return Err("Token signing key is empty.");
    }
    validate_actions(&data.actions)?;
    if !is_valid_mattermost_id(&data.team_id) {
        return Err("Invalid Mattermost team ID.");
    }
    if let Some(ch) = data.channel_id.as_deref() {
        if !is_valid_mattermost_id(ch) {
            return Err("Invalid Mattermost channel ID.");
        }
    }
    let sig = sign_actions(token_signing_key, data);
    let mut obj = Map::new();
    obj.insert("v".to_owned(), json!(CONTEXT_VERSION));
    obj.insert("teamId".to_owned(), json!(data.team_id));
    obj.insert(
        "actions".to_owned(),
        Value::Array(
            data.actions
                .iter()
                .map(|a| json!({ "actionId": a.action_id, "value": a.value }))
                .collect(),
        ),
    );
    obj.insert("signature".to_owned(), json!(sig));
    if let Some(ch) = data.channel_id.as_deref() {
        obj.insert("channelId".to_owned(), json!(ch));
    }
    Ok(Value::Object(obj))
}

fn read_signed_context(
    token_signing_key: &str,
    context: &Map<String, Value>,
) -> Option<MattermostSignedActions> {
    if token_signing_key.is_empty() {
        return None;
    }
    if context.get("v").and_then(Value::as_u64) != Some(CONTEXT_VERSION) {
        return None;
    }
    let team_id = context.get("teamId").and_then(Value::as_str)?;
    if !is_valid_mattermost_id(team_id) {
        return None;
    }
    let channel_id = match context.get("channelId") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_valid_mattermost_id(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let raw_actions = context.get("actions").and_then(Value::as_array)?;
    let signature = context.get("signature").and_then(Value::as_str)?;
    let mut actions = Vec::with_capacity(raw_actions.len());
    for item in raw_actions {
        let obj = item.as_object()?;
        let action_id = obj.get("actionId").and_then(Value::as_str)?;
        let value = obj.get("value").and_then(Value::as_str)?;
        actions.push(MattermostAction {
            action_id: action_id.to_owned(),
            value: value.to_owned(),
        });
    }
    if validate_actions(&actions).is_err() {
        return None;
    }
    let signed = MattermostSignedActions {
        team_id: team_id.to_owned(),
        channel_id,
        actions,
    };
    let expected = sign_actions(token_signing_key, &signed);
    if !constant_time_eq_bytes(expected.as_bytes(), signature.as_bytes()) {
        return None;
    }
    Some(signed)
}

/// Verifies an inbound Mattermost interactive button/menu press against `token_signing_key`,
/// `team_id`, and `channel_id` (`MattermostActionContext.readPress`).
pub fn verify_mattermost_action_press(
    token_signing_key: &str,
    context: Option<&Value>,
    team_id: Option<&str>,
    channel_id: Option<&str>,
) -> Option<MattermostPressedAction> {
    let ctx_obj = context?.as_object()?;
    let signed = read_signed_context(token_signing_key, ctx_obj)?;

    if let Some(ref signed_ch) = signed.channel_id {
        if Some(signed_ch.as_str()) != channel_id {
            return None;
        }
    } else if Some(signed.team_id.as_str()) != team_id {
        return None;
    }

    let action = if signed.actions.len() == 1 {
        signed.actions.first()?
    } else {
        let opt = ctx_obj.get("selected_option").and_then(Value::as_str)?;
        if opt.is_empty() || opt.len() > 3 || !opt.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let idx: usize = opt.parse().ok()?;
        signed.actions.get(idx)?
    };

    Some(MattermostPressedAction {
        team_id: signed.team_id,
        channel_id: signed.channel_id,
        action_id: action.action_id.clone(),
        value: action.value.clone(),
    })
}

/// Encodes a signed Mattermost interactive dialog `state` string
/// (`MattermostActionContext.toDialogState`).
pub fn encode_mattermost_dialog_state(
    token_signing_key: &str,
    action: &MattermostPressedAction,
) -> Result<String, &'static str> {
    let context = sign_mattermost_action_context(
        token_signing_key,
        &MattermostSignedActions {
            team_id: action.team_id.clone(),
            channel_id: action.channel_id.clone(),
            actions: vec![MattermostAction {
                action_id: action.action_id.clone(),
                value: action.value.clone(),
            }],
        },
    )?;
    Ok(URL_SAFE_NO_PAD.encode(context.to_string().as_bytes()))
}

/// Verifies a signed Mattermost interactive dialog `state` string
/// (`MattermostActionContext.readDialogState`).
pub fn verify_mattermost_dialog_state(
    token_signing_key: &str,
    state: Option<&str>,
    team_id: Option<&str>,
    channel_id: Option<&str>,
) -> Option<MattermostPressedAction> {
    let raw = state.filter(|s| !s.is_empty())?;
    let decoded = URL_SAFE_NO_PAD.decode(raw).ok()?;
    let context: Value = serde_json::from_slice(&decoded).ok()?;
    let actions = context.get("actions").and_then(Value::as_array)?;
    if actions.len() != 1 {
        return None;
    }
    verify_mattermost_action_press(token_signing_key, Some(&context), team_id, channel_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const TEAM: &str = "abcdefghijklmnopqrstuvwxyz";
    const OTHER_TEAM: &str = "zyxwvutsrqponmlkjihgfedcba";
    const DM_CHAN: &str = "1234567890abcdefghijklmnop";

    #[test]
    fn signs_and_verifies_button_menu_dm_and_dialog_contexts() -> Result<(), &'static str> {
        let ctx = sign_mattermost_action_context(
            KEY,
            &MattermostSignedActions {
                team_id: TEAM.to_owned(),
                channel_id: None,
                actions: vec![MattermostAction {
                    action_id: "AcknowledgeIncident".to_owned(),
                    value: "inc-1".to_owned(),
                }],
            },
        )?;
        let verified = verify_mattermost_action_press(KEY, Some(&ctx), Some(TEAM), None);
        assert_eq!(
            verified,
            Some(MattermostPressedAction {
                team_id: TEAM.to_owned(),
                channel_id: None,
                action_id: "AcknowledgeIncident".to_owned(),
                value: "inc-1".to_owned(),
            })
        );
        // Wrong team or wrong key or tampered value is rejected.
        assert!(verify_mattermost_action_press(KEY, Some(&ctx), Some(OTHER_TEAM), None).is_none());
        assert!(
            verify_mattermost_action_press("wrong-key", Some(&ctx), Some(TEAM), None).is_none()
        );
        let mut tampered = ctx.clone();
        tampered["actions"][0]["value"] = json!("inc-2");
        assert!(verify_mattermost_action_press(KEY, Some(&tampered), Some(TEAM), None).is_none());

        // DM button bound to channelId ignores empty team_id and rejects other channelId.
        let dm_ctx = sign_mattermost_action_context(
            KEY,
            &MattermostSignedActions {
                team_id: TEAM.to_owned(),
                channel_id: Some(DM_CHAN.to_owned()),
                actions: vec![MattermostAction {
                    action_id: "ResolveAlert".to_owned(),
                    value: "alert-9".to_owned(),
                }],
            },
        )?;
        assert!(
            verify_mattermost_action_press(KEY, Some(&dm_ctx), Some(""), Some(DM_CHAN)).is_some()
        );
        assert!(verify_mattermost_action_press(
            KEY,
            Some(&dm_ctx),
            Some(TEAM),
            Some("wrongchannelid123456789012")
        )
        .is_none());

        // Dialog state round-trip
        let action = MattermostPressedAction {
            team_id: TEAM.to_owned(),
            channel_id: None,
            action_id: "SubmitIncidentNote".to_owned(),
            value: "inc-1".to_owned(),
        };
        let state = encode_mattermost_dialog_state(KEY, &action)?;
        assert_eq!(
            verify_mattermost_dialog_state(KEY, Some(&state), Some(TEAM), None),
            Some(action)
        );
        assert!(
            verify_mattermost_dialog_state(KEY, Some(&state), Some(OTHER_TEAM), None).is_none()
        );
        Ok(())
    }
}

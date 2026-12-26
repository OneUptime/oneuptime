//! Why Slack, Microsoft Teams, Mattermost or Matrix refused what OneUptime asked, in words
//! a person can act on (Node's `WorkspaceRefusal`, `Common/Utils/Workspace/WorkspaceRefusal.ts`).
//!
//! Each refusal is one or two short sentences - what happened, then what to do - with the
//! workspace's own answer after them, the detail support asks for:
//!
//! > The Slack channel is archived. Unarchive it in Slack, or pick another channel. Slack
//! > said: is_archived.
//!
//! "Slack said:" (or "Microsoft Teams said:", "Mattermost said:", "Matrix said:") is where the
//! reason ends and the detail starts: the Workspace Logs table shows the one and keeps the
//! other a click away.

use ou_db_pg::workspace_messaging::WorkspaceType;

use crate::slack::SlackError;
use crate::teams::TeamsError;
use crate::workspace_app_health::aadsts_code_in;

/// A kind of refusal: OneUptime's words for it, and the answers it is given with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefusalFamily {
    /// What happened, then what to do.
    pub reason: &'static str,
    /// The codes (Mattermost: error ids) it is answered with.
    pub codes: &'static [&'static str],
    /// The ends of the Mattermost error ids whose start changed across its versions.
    pub code_ends: &'static [&'static str],
    /// The HTTP statuses that name it for a code of no family.
    pub statuses: &'static [u16],
}

/// The ways a Slack refusal reads (`SLACK_REFUSALS`).
pub const SLACK_REFUSALS: &[RefusalFamily] = &[
    // `SLACK_CHANNEL_NOT_FOUND_REFUSAL`
    RefusalFamily {
        reason: "The Slack channel was not found. If it is private, invite OneUptime's bot to it in Slack. If it was deleted, pick another channel.",
        codes: &["channel_not_found", "duplicate_channel_not_found"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_BOT_NOT_IN_CHANNEL_REFUSAL`
    RefusalFamily {
        reason: "OneUptime's bot is not in the Slack channel. Invite the bot to the channel in Slack, then try again.",
        codes: &["not_in_channel"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_CHANNEL_ARCHIVED_REFUSAL`
    RefusalFamily {
        reason: "The Slack channel is archived. Unarchive it in Slack, or pick another channel.",
        codes: &["is_archived"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_CHANNEL_ALREADY_ARCHIVED_REFUSAL`
    RefusalFamily {
        reason: "The Slack channel is archived already, so there was nothing to do.",
        codes: &["already_archived"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_NOT_CONNECTED_REFUSAL`
    RefusalFamily {
        reason: "OneUptime's connection to Slack no longer works. Please ask a Project Admin to reconnect Slack in Project Settings > Workspace > Slack.",
        codes: &["invalid_auth", "not_authed", "account_inactive", "token_revoked", "token_expired", "not_allowed_token_type"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_MISSING_PERMISSION_REFUSAL`
    RefusalFamily {
        reason: "OneUptime's Slack app is missing a permission this needs. Please ask a Project Admin to reconnect Slack in Project Settings > Workspace > Slack, which grants it.",
        codes: &["missing_scope", "no_permission"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_WORKSPACE_NOT_ADDED_REFUSAL`
    RefusalFamily {
        reason: "OneUptime is not added to this workspace of your Slack organization. Add it in Slack's organization settings, or pick another workspace.",
        codes: &["team_access_not_granted"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_RATE_LIMITED_REFUSAL`
    RefusalFamily {
        reason: "Slack asked OneUptime to slow down. Wait a minute, then try again.",
        codes: &["ratelimited", "rate_limited", "message_limit_exceeded", "http_429"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_MESSAGE_TOO_LONG_REFUSAL`
    RefusalFamily {
        reason: "The message is too long for Slack. Shorten its longest part, such as a note or a description, then try again.",
        codes: &["msg_too_long", "too_many_attachments", "attachment_payload_limit_exceeded", "metadata_too_large", "view_too_large"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_UNREADABLE_REQUEST_REFUSAL`
    RefusalFamily {
        reason: "Slack could not read what OneUptime sent. This is a problem in OneUptime: please report it to support with Slack's answer.",
        codes: &["invalid_blocks", "invalid_blocks_format", "invalid_attachments", "no_text", "invalid_arguments", "invalid_arg_name", "invalid_array_arg", "invalid_charset", "invalid_form_data", "invalid_post_type", "missing_post_type", "invalid_json", "json_not_object", "invalid_metadata_format", "invalid_metadata_schema", "invalid_cursor", "invalid_ts_latest", "invalid_ts_oldest"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_RESTRICTED_REFUSAL`
    RefusalFamily {
        reason: "A Slack setting does not let OneUptime's bot do this here, such as who may post in the channel. Ask a Slack admin to allow it, or pick another channel.",
        codes: &["restricted_action", "restricted_action_read_only_channel", "restricted_action_thread_only_channel", "restricted_action_non_threadable_channel", "restricted_action_thread_locked", "posting_to_general_channel_denied", "cannot_reply_to_message", "ekm_access_denied", "enterprise_is_restricted", "access_denied", "not_allowed", "messages_tab_disabled", "slack_connect_file_link_sharing_blocked", "slack_connect_canvas_sharing_blocked"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_NAME_TAKEN_REFUSAL`
    RefusalFamily {
        reason: "A Slack channel with this name exists already, maybe archived. Rename it in Slack, or change the channel name prefix of the rule.",
        codes: &["name_taken"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_INVALID_NAME_REFUSAL`
    RefusalFamily {
        reason: "Slack does not take this channel name. A name holds lowercase letters, numbers, hyphens and underscores, up to 80 characters.",
        codes: &["invalid_name", "invalid_name_required", "invalid_name_punctuation", "invalid_name_maxlength", "invalid_name_specials", "no_channel"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_ACCOUNT_NOT_FOUND_REFUSAL`
    RefusalFamily {
        reason: "Slack could not find this person's account, or it is deactivated. Ask them to connect their Slack account in OneUptime's User Settings.",
        codes: &["user_not_found", "users_not_found", "no_user", "user_disabled", "invalid_users", "user_not_visible"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_CANNOT_JOIN_REFUSAL`
    RefusalFamily {
        reason: "Slack does not let this person join the channel: a guest account, or a workspace setting, limits them. Ask a Slack admin to add them.",
        codes: &["user_is_restricted", "user_is_ultra_restricted", "ura_max_channels", "cant_invite", "cant_invite_self"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_UNAVAILABLE_REFUSAL`
    RefusalFamily {
        reason: "Slack could not answer just now. Try again in a few minutes.",
        codes: &["service_unavailable", "internal_error", "fatal_error", "request_timeout", "team_added_to_org", "org_login_required", "no_answer"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_MESSAGE_GONE_REFUSAL`
    RefusalFamily {
        reason: "The Slack message was not found. Someone may have deleted it.",
        codes: &["message_not_found", "thread_not_found"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_MESSAGE_LOCKED_REFUSAL`
    RefusalFamily {
        reason: "Slack no longer lets OneUptime change or delete this message.",
        codes: &["cant_update_message", "edit_window_closed", "cant_delete_message", "compliance_exports_prevent_deletion"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_EXPIRED_REFUSAL`
    RefusalFamily {
        reason: "The Slack form or button had expired by the time OneUptime answered. Try again in Slack.",
        codes: &["expired_trigger_id", "invalid_trigger_id", "exchanged_trigger_id", "expired_url", "used_url"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_CHANNEL_KIND_REFUSAL`
    RefusalFamily {
        reason: "Slack does not allow this in this kind of channel, such as a direct message or #general. Pick another channel.",
        codes: &["method_not_supported_for_channel_type", "cant_archive_general", "cant_archive_required", "cant_kick_from_general"],
        code_ends: &[],
        statuses: &[],
    },
    // `SLACK_OUTDATED_REFUSAL`
    RefusalFamily {
        reason: "OneUptime asked Slack for something Slack no longer offers. Update OneUptime, or report it to support with Slack's answer.",
        codes: &["deprecated_endpoint", "method_deprecated", "unknown_method"],
        code_ends: &[],
        statuses: &[],
    },
];

/// What a Slack refusal of no family above reads as.
pub const SLACK_UNKNOWN_REFUSAL_REASON: &str =
    "Slack refused the request. If it keeps happening, report it to support with Slack's answer.";

/// The ways a Microsoft Teams refusal reads (`MICROSOFT_TEAMS_REFUSALS`).
pub const MICROSOFT_TEAMS_REFUSALS: &[RefusalFamily] = &[
    // `MICROSOFT_TEAMS_APP_NOT_IN_TEAM_REFUSAL`
    RefusalFamily {
        reason: "The OneUptime app is not in this Microsoft Teams team or channel. Add it to the team in Microsoft Teams (Manage team > Apps), then try again.",
        codes: &["BotNotInConversationRoster"],
        code_ends: &[],
        statuses: &[],
    },
    // `MICROSOFT_TEAMS_BLOCKED_BY_USER_REFUSAL`
    RefusalFamily {
        reason: "This person blocked OneUptime's bot in Microsoft Teams. They can unblock it in their chat with OneUptime.",
        codes: &["ConversationBlockedByUser"],
        code_ends: &[],
        statuses: &[],
    },
    // `MICROSOFT_TEAMS_APP_DISABLED_REFUSAL`
    RefusalFamily {
        reason: "A Microsoft Teams admin turned off the OneUptime app. Ask them to allow it in the Teams admin center.",
        codes: &["BotDisabledByAdmin"],
        code_ends: &[],
        statuses: &[],
    },
    // `MICROSOFT_TEAMS_NOT_CONNECTED_REFUSAL`
    RefusalFamily {
        reason: "OneUptime's connection to Microsoft Teams no longer works. Please ask a Project Admin to reconnect Microsoft Teams in Project Settings > Workspace > Microsoft Teams.",
        codes: &["Unauthorized", "InvalidAuthenticationToken", "AuthenticationError", "BotNotRegistered"],
        code_ends: &[],
        statuses: &[401],
    },
    // `MICROSOFT_TEAMS_MISSING_PERMISSION_REFUSAL`
    RefusalFamily {
        reason: "Microsoft Teams did not let OneUptime do this: the app is missing a permission here. Please ask a Project Admin to reconnect Microsoft Teams in Project Settings > Workspace > Microsoft Teams.",
        codes: &["Forbidden", "Authorization_RequestDenied", "AccessDenied", "NotEnoughPermissions", "ForbiddenOperationException"],
        code_ends: &[],
        statuses: &[403],
    },
    // `MICROSOFT_TEAMS_MESSAGE_GONE_REFUSAL`
    RefusalFamily {
        reason: "The Microsoft Teams message was not found. Someone may have deleted it.",
        codes: &["ActivityNotFoundInConversation"],
        code_ends: &[],
        statuses: &[],
    },
    // `MICROSOFT_TEAMS_NOT_FOUND_REFUSAL`
    RefusalFamily {
        reason: "Microsoft Teams could not find the team, channel or chat. It may have been deleted, or the OneUptime app was removed from it.",
        codes: &["NotFound", "ConversationNotFound", "ItemNotFound", "ResourceNotFound"],
        code_ends: &[],
        statuses: &[404],
    },
    // `MICROSOFT_TEAMS_NAME_TAKEN_REFUSAL`
    RefusalFamily {
        reason: "A Microsoft Teams channel with this name exists already in the team, maybe one deleted in the last 30 days. Change the channel name prefix of the rule.",
        codes: &["NameAlreadyExists", "Conflict"],
        code_ends: &[],
        statuses: &[409],
    },
    // `MICROSOFT_TEAMS_MESSAGE_TOO_LARGE_REFUSAL`
    RefusalFamily {
        reason: "The message is too large for Microsoft Teams. Shorten its longest part, such as a note or a description, then try again.",
        codes: &["MessageSizeTooBig", "RequestEntityTooLarge"],
        code_ends: &[],
        statuses: &[413],
    },
    // `MICROSOFT_TEAMS_RATE_LIMITED_REFUSAL`
    RefusalFamily {
        reason: "Microsoft Teams asked OneUptime to slow down. Wait a minute, then try again.",
        codes: &["Throttled", "TooManyRequests", "activityLimitReached"],
        code_ends: &[],
        statuses: &[429],
    },
    // `MICROSOFT_TEAMS_UNAVAILABLE_REFUSAL`
    RefusalFamily {
        reason: "Microsoft Teams could not answer just now. Try again in a few minutes.",
        codes: &["ServiceError", "InternalServerError", "ServiceUnavailable", "GatewayTimeout", "generalException", "serviceNotAvailable", "REQUEST_SEND_ERROR", "ETIMEDOUT", "ECONNRESET", "ECONNREFUSED", "ENOTFOUND", "EAI_AGAIN"],
        code_ends: &[],
        statuses: &[500, 502, 503, 504],
    },
];

/// What a Microsoft Teams refusal of no family above reads as.
pub const MICROSOFT_TEAMS_UNKNOWN_REFUSAL_REASON: &str = "Microsoft Teams refused the request. If it keeps happening, report it to support with Microsoft Teams' answer.";

/// The ways a Mattermost refusal reads (`MATTERMOST_REFUSALS`).
pub const MATTERMOST_REFUSALS: &[RefusalFamily] = &[
    // `MATTERMOST_NOT_CONNECTED_REFUSAL`
    RefusalFamily {
        reason: "OneUptime's Mattermost bot token no longer works: it was revoked, or the bot was deactivated. Please ask a Project Admin to reconnect Mattermost in Project Settings > Workspace > Mattermost.",
        codes: &["api.context.session_expired.app_error"],
        code_ends: &[],
        statuses: &[401],
    },
    // `MATTERMOST_CHANNEL_ARCHIVED_REFUSAL`
    RefusalFamily {
        reason: "The Mattermost channel is archived. Unarchive it in Mattermost, or pick another channel.",
        codes: &["api.post.create_post.can_not_post_to_deleted.error"],
        code_ends: &[],
        statuses: &[],
    },
    // `MATTERMOST_NAME_TAKEN_REFUSAL`
    RefusalFamily {
        reason: "A Mattermost channel with this name exists already in the team, maybe archived. Rename it in Mattermost, or change the channel name prefix of the rule.",
        codes: &["store.sql_channel.save_channel.exists.app_error"],
        code_ends: &[],
        statuses: &[],
    },
    // `MATTERMOST_NOT_IN_TEAM_REFUSAL`
    RefusalFamily {
        reason: "This person is not in the channel's Mattermost team. Add them to the team in Mattermost, then try again.",
        codes: &["api.channel.add_user.to.channel.failed.deleted.app_error"],
        code_ends: &["team.get_member.missing.app_error"],
        statuses: &[],
    },
    // `MATTERMOST_ACCOUNT_NOT_FOUND_REFUSAL`
    RefusalFamily {
        reason: "Mattermost could not find this person's account, or it is deactivated. Ask them to connect their Mattermost account in OneUptime's User Settings.",
        codes: &["app.channel.add_member.deleted_user.app_error"],
        code_ends: &["user.missing_account.const"],
        statuses: &[],
    },
    // `MATTERMOST_NOT_ALLOWED_REFUSAL`
    RefusalFamily {
        reason: "OneUptime's bot is not allowed to do this in Mattermost. Add the bot to the channel and its team in Mattermost, then try again.",
        codes: &["api.context.permissions.app_error"],
        code_ends: &[],
        statuses: &[403],
    },
    // `MATTERMOST_NOT_FOUND_REFUSAL`
    RefusalFamily {
        reason: "Mattermost could not find the channel or team. It may have been deleted, or OneUptime's bot was removed from it.",
        codes: &[],
        code_ends: &[],
        statuses: &[404],
    },
    // `MATTERMOST_MESSAGE_TOO_LONG_REFUSAL`
    RefusalFamily {
        reason: "The message is too long for Mattermost. Shorten its longest part, such as a note or a description, then try again.",
        codes: &["model.post.is_valid.msg.app_error"],
        code_ends: &[],
        statuses: &[413],
    },
    // `MATTERMOST_RATE_LIMITED_REFUSAL`
    RefusalFamily {
        reason: "Mattermost asked OneUptime to slow down. Wait a minute, then try again.",
        codes: &[],
        code_ends: &[],
        statuses: &[429],
    },
    // `MATTERMOST_UNAVAILABLE_REFUSAL`
    RefusalFamily {
        reason: "The Mattermost server could not answer just now. Check that it is running, then try again in a few minutes.",
        codes: &[],
        code_ends: &[],
        statuses: &[500, 502, 503, 504],
    },
];

/// What a Mattermost refusal of no family above reads as.
pub const MATTERMOST_UNKNOWN_REFUSAL_REASON: &str = "Mattermost refused the request. If it keeps happening, report it to support with Mattermost's answer.";

/// The ways a Matrix refusal reads (`MATRIX_REFUSALS`).
pub const MATRIX_REFUSALS: &[RefusalFamily] = &[
    // `MATRIX_NOT_CONNECTED_REFUSAL`
    RefusalFamily {
        reason: "OneUptime's connection to Matrix no longer works. Ask a Project Admin to reconnect Matrix in Project Settings > Workspace > Matrix with a fresh bot access token.",
        codes: &["M_UNKNOWN_TOKEN", "M_MISSING_TOKEN"],
        code_ends: &[],
        statuses: &[401],
    },
    // `MATRIX_FORBIDDEN_REFUSAL`
    RefusalFamily {
        reason: "OneUptime's bot is not allowed to do this in the Matrix room. Invite the bot to the room and grant it permission to post, then try again.",
        codes: &["M_FORBIDDEN"],
        code_ends: &[],
        statuses: &[403],
    },
    // `MATRIX_NOT_FOUND_REFUSAL`
    RefusalFamily {
        reason: "Matrix could not find the room or user. Check that the room exists and OneUptime's bot has been invited to it.",
        codes: &["M_NOT_FOUND"],
        code_ends: &[],
        statuses: &[404],
    },
    // `MATRIX_ROOM_IN_USE_REFUSAL`
    RefusalFamily {
        reason: "A Matrix room with this alias exists already. Rename the room alias prefix on the notification rule or pick another name.",
        codes: &["M_ROOM_IN_USE"],
        code_ends: &[],
        statuses: &[],
    },
    // `MATRIX_TOO_LARGE_REFUSAL`
    RefusalFamily {
        reason: "The message is too large for the Matrix homeserver. Shorten its longest part, such as a note or description, then try again.",
        codes: &["M_TOO_LARGE"],
        code_ends: &[],
        statuses: &[413],
    },
    // `MATRIX_RATE_LIMITED_REFUSAL`
    RefusalFamily {
        reason: "The Matrix homeserver asked OneUptime to slow down. Wait a moment, then try again.",
        codes: &["M_LIMIT_EXCEEDED"],
        code_ends: &[],
        statuses: &[429],
    },
    // `MATRIX_UNAVAILABLE_REFUSAL`
    RefusalFamily {
        reason: "The Matrix homeserver could not answer just now. Check that it is running and reachable, then try again in a few minutes.",
        codes: &[],
        code_ends: &[],
        statuses: &[500, 502, 503, 504],
    },
];

/// What a Matrix refusal of no family above reads as.
pub const MATRIX_UNKNOWN_REFUSAL_REASON: &str =
    "Matrix refused the request. If it keeps happening, report it to support with Matrix's answer.";

/// Where `SLACK_UNAVAILABLE_REFUSAL` is in [`SLACK_REFUSALS`].
const SLACK_UNAVAILABLE: usize = 15;
/// Where `MICROSOFT_TEAMS_APP_NOT_IN_TEAM_REFUSAL` is in [`MICROSOFT_TEAMS_REFUSALS`].
const MICROSOFT_TEAMS_APP_NOT_IN_TEAM: usize = 0;
/// Where `MICROSOFT_TEAMS_UNAVAILABLE_REFUSAL` is in [`MICROSOFT_TEAMS_REFUSALS`].
const MICROSOFT_TEAMS_UNAVAILABLE: usize = 10;
/// Where `MATTERMOST_UNAVAILABLE_REFUSAL` is in [`MATTERMOST_REFUSALS`].
const MATTERMOST_UNAVAILABLE: usize = 9;
/// Where `MATRIX_UNAVAILABLE_REFUSAL` is in [`MATRIX_REFUSALS`].
const MATRIX_UNAVAILABLE: usize = 6;

/// What the Bot Framework says when OneUptime's bot is not in the team or the channel it
/// posts to: a 403 whose code may not say so (`Forbidden`).
const MICROSOFT_TEAMS_ROSTER_WORDS: [&str; 2] = [
    "not part of the conversation roster",
    "bot is not part of the conversation",
];

/// What ends a sentence, for a detail that brings its own (`SENTENCE_END`).
const SENTENCE_ENDS: [char; 9] = ['.', '!', '?', '…', '。', '！', '？', '؟', '।'];

/// A workspace's name, as people read it (`getWorkspaceTypeDisplayName`).
pub const fn workspace_display_name(workspace_type: WorkspaceType) -> &'static str {
    match workspace_type {
        WorkspaceType::Slack => "Slack",
        WorkspaceType::MicrosoftTeams => "Microsoft Teams",
        WorkspaceType::Mattermost => "Mattermost",
        WorkspaceType::Matrix => "Matrix",
    }
}

/// Why no message goes to somebody whose own account is not connected to `workspace`
/// (`getWorkspaceAccountNotConnectedLine`). The Dashboard knows this sentence, and the next one,
/// by their words: it shows them in the reader's language, with a link to the settings.
pub fn account_not_connected_line(workspace: &str) -> String {
    format!("This account is not connected to {workspace}. Please go to User Settings and connect the account.")
}

/// Why no message goes to anybody in a project that is not connected to `workspace`
/// (`getWorkspaceProjectNotConnectedLine`).
pub fn project_not_connected_line(workspace: &str) -> String {
    format!("This project is not connected to {workspace}. Please go to Project Settings and connect the account.")
}

/// A reason with the workspace's answer after it (`WorkspaceRefusal.withDetail`); no answer,
/// the reason alone.
pub fn with_detail(reason: &str, workspace_type: WorkspaceType, detail: &str) -> String {
    let reason = reason.trim();
    let detail = detail.trim();
    if detail.is_empty() {
        return reason.to_string();
    }
    let end = if detail.ends_with(SENTENCE_ENDS) {
        ""
    } else {
        "."
    };
    format!(
        "{reason} {} said: {detail}{end}",
        workspace_display_name(workspace_type)
    )
}

/// The words of a refusal OneUptime has none of its own for: the workspace's
/// (`WorkspaceRefusal.getRefusedWithWords`).
fn refused_with_words(workspace_type: WorkspaceType, words: &str) -> String {
    let words = words.trim();
    let end = if words.ends_with(SENTENCE_ENDS) {
        ""
    } else {
        "."
    };
    format!(
        "{} refused the request: {words}{end}",
        workspace_display_name(workspace_type)
    )
}

/// The family among `families` an HTTP status names; `unavailable` takes every other 5xx.
fn family_of_status(
    families: &'static [RefusalFamily],
    status: u16,
    unavailable: usize,
) -> Option<&'static RefusalFamily> {
    families
        .iter()
        .enumerate()
        .find(|(at, family)| {
            family.statuses.contains(&status) || (*at == unavailable && status >= 500)
        })
        .map(|(_, family)| family)
}

/// The family of a Slack code (`getSlackFamily`).
pub fn slack_family(code: &str) -> Option<&'static RefusalFamily> {
    let code = code.trim();
    if code.is_empty() {
        return None;
    }
    if let Some(family) = SLACK_REFUSALS
        .iter()
        .find(|family| family.codes.contains(&code))
    {
        return Some(family);
    }
    // An HTTP answer that was no Slack JSON: its status says which.
    let status: u16 = code
        .strip_prefix("http_")
        .filter(|status| status.len() == 3)?
        .parse()
        .ok()?;
    (status >= 500).then(|| &SLACK_REFUSALS[SLACK_UNAVAILABLE])
}

/// What a Slack refusal is said as (`describeSlackRefusal`): OneUptime's words, then Slack's
/// code. A refusal with no code at all is the unknown one, with nothing after it.
pub fn describe_slack_refusal(code: &str) -> String {
    let reason = slack_family(code).map_or(SLACK_UNKNOWN_REFUSAL_REASON, |family| family.reason);
    with_detail(reason, WorkspaceType::Slack, code)
}

/// Whether words are a code as Slack writes one (`SLACK_CODE`).
fn is_slack_code(words: &str) -> bool {
    words
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// What a Slack call that failed is said as (`SlackRefusal.describe`).
pub fn describe_slack_error(error: &SlackError) -> String {
    match error {
        SlackError::Api { code, .. } => {
            let code = code.trim();
            // An HTTP answer without a Slack code is said by its status, as `http_503`; what is
            // no code at all is a call that had no answer.
            match code.strip_prefix("HTTP ") {
                Some(status) => describe_slack_refusal(&format!("http_{}", status.trim())),
                None if is_slack_code(code) => describe_slack_refusal(code),
                None => describe_slack_refusal("no_answer"),
            }
        }
        SlackError::Transport(why) => why.clone(),
        SlackError::Validation(_) => error.to_string(),
    }
}

/// The family of a Microsoft Teams answer (`getMicrosoftTeamsFamily`): by the roster's words,
/// by its code, else by its status.
pub fn microsoft_teams_family(
    status: Option<u16>,
    code: &str,
    message: &str,
) -> Option<&'static RefusalFamily> {
    let message = message.to_lowercase();
    if MICROSOFT_TEAMS_ROSTER_WORDS
        .iter()
        .any(|words| message.contains(words))
    {
        return Some(&MICROSOFT_TEAMS_REFUSALS[MICROSOFT_TEAMS_APP_NOT_IN_TEAM]);
    }
    let code = code.trim();
    if !code.is_empty() {
        if let Some(family) = MICROSOFT_TEAMS_REFUSALS
            .iter()
            .find(|family| family.codes.contains(&code))
        {
            return Some(family);
        }
    }
    family_of_status(
        MICROSOFT_TEAMS_REFUSALS,
        status?,
        MICROSOFT_TEAMS_UNAVAILABLE,
    )
}

/// What a Microsoft Teams refusal is said as (`describeMicrosoftTeamsRefusal`): OneUptime's
/// words, then Teams' answer - "403 ConversationBlockedByUser: User blocked the conversation
/// with the bot."
pub fn describe_microsoft_teams_refusal(status: Option<u16>, code: &str, message: &str) -> String {
    let family = microsoft_teams_family(status, code, message);
    let status = status.map(|status| status.to_string()).unwrap_or_default();
    let answer = [status.as_str(), code.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let message = message.trim();
    let Some(family) = family else {
        if !message.is_empty() && message != answer {
            return with_detail(
                &refused_with_words(WorkspaceType::MicrosoftTeams, message),
                WorkspaceType::MicrosoftTeams,
                &answer,
            );
        }
        let detail = if answer.is_empty() { message } else { &answer };
        return with_detail(
            MICROSOFT_TEAMS_UNKNOWN_REFUSAL_REASON,
            WorkspaceType::MicrosoftTeams,
            detail,
        );
    };
    let detail = if !answer.is_empty() && !message.is_empty() && message != answer {
        format!("{answer}: {message}")
    } else if answer.is_empty() {
        message.to_string()
    } else {
        answer
    };
    with_detail(family.reason, WorkspaceType::MicrosoftTeams, &detail)
}

/// Microsoft's own words in an answer's body: Graph's and the Bot Framework's
/// `{"error": {"code", "message"}}`, else the body as it is.
fn microsoft_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|parsed| {
            parsed
                .pointer("/error/message")
                .or_else(|| parsed.get("message"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| {
            // A page that is no JSON says nothing a person can read.
            if body.trim_start().starts_with(['<', '{', '[']) {
                String::new()
            } else {
                body.to_string()
            }
        })
}

/// What a Microsoft Teams call that failed is said as (`MicrosoftTeamsRefusal.describe`):
/// Microsoft's refusal in OneUptime's words; anything else as it reads. Of a sign-in Microsoft
/// Entra ID refused, only its code is said: its answer names the app and the request.
pub fn describe_teams_error(error: &TeamsError) -> String {
    match error {
        TeamsError::Api {
            status_code,
            code,
            message,
        } => describe_microsoft_teams_refusal(
            Some(*status_code),
            code.as_deref().unwrap_or_default(),
            &microsoft_message(message),
        ),
        TeamsError::Transport(why) | TeamsError::SignInNotReached(why) => why.clone(),
        TeamsError::TokenExchange(said) | TeamsError::SignInNotAnswered(said) => {
            let code = aadsts_code_in(said);
            let code = code.as_deref().unwrap_or("REQUEST_SEND_ERROR");
            describe_microsoft_teams_refusal(None, code, "")
        }
        other => other.to_string(),
    }
}

/// The family of a Mattermost answer (`getMattermostFamily`): by its error's id, else by its
/// status.
pub fn mattermost_family(status: Option<u16>, error_id: &str) -> Option<&'static RefusalFamily> {
    let error_id = error_id.trim();
    if !error_id.is_empty() {
        if let Some(family) = MATTERMOST_REFUSALS.iter().find(|family| {
            family.codes.contains(&error_id)
                || family.code_ends.iter().any(|end| error_id.ends_with(end))
        }) {
            return Some(family);
        }
    }
    family_of_status(MATTERMOST_REFUSALS, status?, MATTERMOST_UNAVAILABLE)
}

/// What a Mattermost refusal is said as (`describeMattermostRefusal`): OneUptime's words, then
/// what Mattermost said, in its server's words.
pub fn describe_mattermost_refusal(status: Option<u16>, error_id: &str, message: &str) -> String {
    let message = message.trim();
    let status_text = status
        .map(|status| format!("HTTP {status}"))
        .unwrap_or_default();
    let Some(family) = mattermost_family(status, error_id) else {
        if !message.is_empty() {
            let detail = [status_text.as_str(), error_id.trim()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            return with_detail(
                &refused_with_words(WorkspaceType::Mattermost, message),
                WorkspaceType::Mattermost,
                &detail,
            );
        }
        return with_detail(
            MATTERMOST_UNKNOWN_REFUSAL_REASON,
            WorkspaceType::Mattermost,
            &status_text,
        );
    };
    let detail = if message.is_empty() {
        &status_text
    } else {
        message
    };
    with_detail(family.reason, WorkspaceType::Mattermost, detail)
}

/// The family of a Matrix homeserver's answer (`getMatrixFamily`): by its `errcode`, else by
/// its status.
pub fn matrix_family(status: Option<u16>, errcode: &str) -> Option<&'static RefusalFamily> {
    let errcode = errcode.trim();
    if !errcode.is_empty() {
        if let Some(family) = MATRIX_REFUSALS
            .iter()
            .find(|family| family.codes.contains(&errcode))
        {
            return Some(family);
        }
    }
    family_of_status(MATRIX_REFUSALS, status?, MATRIX_UNAVAILABLE)
}

/// What a Matrix refusal is said as (`describeMatrixRefusal`).
pub fn describe_matrix_refusal(status: Option<u16>, errcode: &str, message: &str) -> String {
    let message = message.trim();
    let answer = [
        status
            .map(|status| format!("HTTP {status}"))
            .unwrap_or_default(),
        errcode.trim().to_string(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    let Some(family) = matrix_family(status, errcode) else {
        if !message.is_empty() {
            return with_detail(
                &refused_with_words(WorkspaceType::Matrix, message),
                WorkspaceType::Matrix,
                &answer,
            );
        }
        return with_detail(
            MATRIX_UNKNOWN_REFUSAL_REASON,
            WorkspaceType::Matrix,
            &answer,
        );
    };
    let detail = if !answer.is_empty() && !message.is_empty() && message != answer {
        format!("{answer}: {message}")
    } else if message.is_empty() {
        answer
    } else {
        message.to_string()
    };
    with_detail(family.reason, WorkspaceType::Matrix, &detail)
}

/// Why a channel named by its name was not posted in: it could not be found
/// (`WorkspaceChannelNotFound.getReason`) - the same words in the Error row of a rule's or a
/// summary's Notification Logs and in what Test Rule refuses.
pub fn channel_not_found_reason(workspace_type: WorkspaceType, channel_name: &str) -> String {
    let name = channel_name.trim();
    match workspace_type {
        WorkspaceType::Slack => format!(
            "The Slack channel #{} was not found. If it is a private channel, invite OneUptime's bot to it in Slack.",
            name.trim_start_matches('#')
        ),
        WorkspaceType::Mattermost => format!(
            "The Mattermost channel {name} was not found. If it is a private channel, add OneUptime's bot to it in Mattermost."
        ),
        WorkspaceType::Matrix => format!(
            "The Matrix room {name} was not found. Invite OneUptime's bot to it in Matrix."
        ),
        WorkspaceType::MicrosoftTeams => format!(
            "Channel \"{name}\" was not found in this Microsoft Teams team. It may have been renamed or deleted."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slack_refusal_says_what_to_do_then_slacks_code() {
        assert_eq!(
            describe_slack_refusal("is_archived"),
            "The Slack channel is archived. Unarchive it in Slack, or pick another channel. Slack said: is_archived."
        );
        assert_eq!(
            describe_slack_refusal("a_new_code"),
            "Slack refused the request. If it keeps happening, report it to support with Slack's answer. Slack said: a_new_code."
        );
        assert_eq!(
            describe_slack_refusal(""),
            "Slack refused the request. If it keeps happening, report it to support with Slack's answer."
        );
        assert_eq!(
            describe_slack_error(&SlackError::Api {
                code: "HTTP 503".to_string(),
                message: String::new(),
            }),
            "Slack could not answer just now. Try again in a few minutes. Slack said: http_503."
        );
        assert_eq!(
            describe_slack_error(&SlackError::Api {
                code: "ratelimited".to_string(),
                message: "ratelimited".to_string(),
            }),
            "Slack asked OneUptime to slow down. Wait a minute, then try again. Slack said: ratelimited."
        );
    }

    #[test]
    fn a_teams_refusal_is_read_by_the_rosters_words_its_code_then_its_status() {
        assert_eq!(
            describe_microsoft_teams_refusal(
                Some(403),
                "ConversationBlockedByUser",
                "User blocked the conversation with the bot."
            ),
            "This person blocked OneUptime's bot in Microsoft Teams. They can unblock it in their chat with OneUptime. Microsoft Teams said: 403 ConversationBlockedByUser: User blocked the conversation with the bot."
        );
        assert_eq!(
            describe_teams_error(&TeamsError::Api {
                status_code: 403,
                code: Some("Forbidden".to_string()),
                message: r#"{"error":{"code":"Forbidden","message":"The bot is not part of the conversation roster."}}"#.to_string(),
            }),
            "The OneUptime app is not in this Microsoft Teams team or channel. Add it to the team in Microsoft Teams (Manage team > Apps), then try again. Microsoft Teams said: 403 Forbidden: The bot is not part of the conversation roster."
        );
        assert_eq!(
            describe_microsoft_teams_refusal(Some(502), "", ""),
            "Microsoft Teams could not answer just now. Try again in a few minutes. Microsoft Teams said: 502."
        );
        assert_eq!(
            describe_microsoft_teams_refusal(Some(400), "BadRequest", "Channel name is not valid"),
            "Microsoft Teams refused the request: Channel name is not valid. Microsoft Teams said: 400 BadRequest."
        );
        let sign_in =
            |said: &str| describe_teams_error(&TeamsError::SignInNotAnswered(said.into()));
        assert_eq!(
            sign_in("HTTP 401: AADSTS7000222: The secret of app 'made-up-app' is expired."),
            "Microsoft Teams refused the request. If it keeps happening, report it to support with Microsoft Teams' answer. Microsoft Teams said: AADSTS7000222."
        );
        assert_eq!(
            sign_in("HTTP 503: the made-up answer of a proxy"),
            "Microsoft Teams could not answer just now. Try again in a few minutes. Microsoft Teams said: REQUEST_SEND_ERROR."
        );
        // Nobody answered: that is said, and not that Microsoft did.
        let why = "Microsoft Entra ID could not be reached: its host name was not found.";
        assert_eq!(
            describe_teams_error(&TeamsError::SignInNotReached(why.to_owned())),
            why
        );
    }

    #[test]
    fn a_mattermost_or_matrix_refusal_keeps_what_the_server_said() {
        assert_eq!(
            describe_mattermost_refusal(
                Some(403),
                "api.context.permissions.app_error",
                "You do not have the appropriate permissions."
            ),
            "OneUptime's bot is not allowed to do this in Mattermost. Add the bot to the channel and its team in Mattermost, then try again. Mattermost said: You do not have the appropriate permissions."
        );
        assert_eq!(
            describe_mattermost_refusal(Some(418), "", "I am a teapot"),
            "Mattermost refused the request: I am a teapot. Mattermost said: HTTP 418."
        );
        assert_eq!(
            describe_matrix_refusal(Some(403), "M_FORBIDDEN", "You are not in the room."),
            "OneUptime's bot is not allowed to do this in the Matrix room. Invite the bot to the room and grant it permission to post, then try again. Matrix said: HTTP 403 M_FORBIDDEN: You are not in the room."
        );
    }

    #[test]
    fn a_channel_not_found_is_named_as_its_workspace_writes_it() {
        assert_eq!(
            channel_not_found_reason(WorkspaceType::Slack, "##costs"),
            "The Slack channel #costs was not found. If it is a private channel, invite OneUptime's bot to it in Slack."
        );
        assert_eq!(
            channel_not_found_reason(WorkspaceType::MicrosoftTeams, "Ops"),
            "Channel \"Ops\" was not found in this Microsoft Teams team. It may have been renamed or deleted."
        );
    }
}

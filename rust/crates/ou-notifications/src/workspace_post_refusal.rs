//! What a refused post says: that the project's connection no longer takes posts, or that one
//! channel doesn't (Node's `WorkspacePostRefusal`, #12939; Mattermost's #13055).
//!
//! Slack answers a refused call with a code. Of those:
//!
//! - the connection's: the app was uninstalled or its token revoked or expired
//!   ([`SLACK_NOT_CONNECTED_ERRORS`]: `token_revoked`, `invalid_auth`, `account_inactive`,
//!   `missing_scope`, ...). Every post fails until a Project Admin connects Slack again;
//! - one channel's: archived (`is_archived`), deleted or out of the bot's sight
//!   (`channel_not_found`), without the bot (`not_in_channel`), or in a workspace of an Enterprise
//!   organization OneUptime is no longer added to (`team_access_not_granted`) - the connection
//!   still works in the organization's other workspaces;
//! - neither: Slack could not answer now ([`SLACK_UNAVAILABLE_ERRORS`], an HTTP 5xx or 429), and
//!   any code not listed. Nothing is marked for it.
//!
//! Microsoft Teams answers with an HTTP status and a code: a 401 from Microsoft Graph, or a 403
//! that is no single conversation's - the app turned off by a Teams admin (`BotDisabledByAdmin`),
//! a permission it lacks - is the connection's; a team the app is not in, a chat whose person
//! blocked the bot, a channel that is gone (404) is that channel's. Microsoft Entra refusing the
//! server's own app credentials (`AADSTS7000222`: its client secret expired) is neither: it stops
//! every project at once, and is the server's to put right, not each project's to reconnect. So
//! is the Bot Framework refusing the bot itself, with a 401 or `BotNotRegistered` (#13054): every
//! project posts as the one bot the server's settings name, so it is the server's app's
//! ([`RefusalScope::App`]), which OneUptime Health says, and no project's connection is marked
//! for it.
//!
//! Mattermost answers with an HTTP status and the id of its error: a 401 - the bot's access token
//! revoked, the bot account deactivated - is the connection's; an archived channel, a 403 (a
//! private channel the bot is not in, a team it was taken out of) or a 404 (a channel deleted) is
//! that channel's. Mattermost not answering now - a 429, a 5xx, no answer at all - marks nothing,
//! as for Slack. Each project connects a bot of its own, so no refusal is the server's. Matrix
//! answers as Mattermost does, with its `errcode` for the error's id.
//!
//! Anything else: nothing.

use crate::slack::SlackError;
use crate::teams::TeamsError;
use crate::workspace_refusal::{
    matrix_family, mattermost_family, microsoft_teams_family, RefusalFamily, MATRIX_REFUSALS,
    MATTERMOST_REFUSALS, MICROSOFT_TEAMS_REFUSALS,
};

/// Whose a refusal is (`WorkspacePostRefusalScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalScope {
    /// The project's connection: every post through it fails.
    Connection,
    /// One channel or chat: the connection still works elsewhere.
    Channel,
    /// The server's own app: every project's posts fail, and no project can put it right
    /// (#13054).
    App,
}

/// What a refused post says (`WorkspacePostRefusal`): whose the refusal is, and the workspace's
/// own words for it - `token_revoked`, `403 BotDisabledByAdmin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostRefusal {
    /// Whose it is.
    pub scope: RefusalScope,
    /// What the workspace answered.
    pub code: String,
}

impl PostRefusal {
    /// A refusal of one channel.
    pub fn of_channel(code: &str) -> Self {
        Self {
            scope: RefusalScope::Channel,
            code: code.to_string(),
        }
    }
}

/// Slack's answer for a call made in a workspace of an Enterprise organization that OneUptime is
/// not added to, or no longer is (`SLACK_WORKSPACE_NOT_ADDED_ERROR`).
pub const SLACK_WORKSPACE_NOT_ADDED_ERROR: &str = "team_access_not_granted";

/// Slack's answers that mean the project's connection to Slack no longer works
/// (`SLACK_NOT_CONNECTED_ERRORS`).
pub const SLACK_NOT_CONNECTED_ERRORS: [&str; 8] = [
    "invalid_auth",
    "not_authed",
    "account_inactive",
    "token_revoked",
    "token_expired",
    SLACK_WORKSPACE_NOT_ADDED_ERROR,
    "missing_scope",
    "not_allowed_token_type",
];

/// Slack's answers that mean it could not answer now: ask again in a minute
/// (`SLACK_UNAVAILABLE_ERRORS`).
pub const SLACK_UNAVAILABLE_ERRORS: [&str; 9] = [
    "ratelimited",
    "rate_limited",
    "service_unavailable",
    "internal_error",
    "fatal_error",
    "request_timeout",
    "team_added_to_org",
    "org_login_required",
    "no_answer",
];

/// Slack's answers that mean one channel took no post (`SLACK_CHANNEL_REFUSED_ERRORS`).
pub const SLACK_CHANNEL_REFUSED_ERRORS: [&str; 4] = [
    "channel_not_found",
    "is_archived",
    "not_in_channel",
    SLACK_WORKSPACE_NOT_ADDED_ERROR,
];

/// The longest code kept: the column holds 500 characters, with the channel's name
/// (`MAX_CODE_LENGTH`).
const MAX_CODE_LENGTH: usize = 200;

/// Where Microsoft Teams' families are in [`MICROSOFT_TEAMS_REFUSALS`]: the app not in the team,
/// a person who blocked the bot, the app turned off by an admin, the connection's token refused,
/// a permission missing, and a team, channel or chat not found.
const TEAMS_APP_NOT_IN_TEAM: usize = 0;
const TEAMS_BLOCKED_BY_USER: usize = 1;
const TEAMS_APP_DISABLED: usize = 2;
const TEAMS_NOT_CONNECTED: usize = 3;
const TEAMS_MISSING_PERMISSION: usize = 4;
const TEAMS_NOT_FOUND: usize = 6;

/// Where Mattermost's are in [`MATTERMOST_REFUSALS`]: the bot's token refused, a channel archived.
const MATTERMOST_NOT_CONNECTED: usize = 0;
const MATTERMOST_CHANNEL_ARCHIVED: usize = 1;

/// Where Matrix's are in [`MATRIX_REFUSALS`]: the bot's token refused, a room forbidden, a room
/// not found.
const MATRIX_NOT_CONNECTED: usize = 0;
const MATRIX_FORBIDDEN: usize = 1;
const MATRIX_NOT_FOUND: usize = 2;

/// Whether `family` is the one at `at` of `families`.
fn is(family: &RefusalFamily, families: &[RefusalFamily], at: usize) -> bool {
    families.get(at) == Some(family)
}

/// A code as kept: at most [`MAX_CODE_LENGTH`] characters.
fn kept(code: &str) -> String {
    code.chars().take(MAX_CODE_LENGTH).collect()
}

/// A status and the workspace's own code, as one answer: `403 BotDisabledByAdmin`.
fn answer_of(status: Option<u16>, code: &str) -> String {
    let status = status.map(|status| status.to_string()).unwrap_or_default();
    [status.as_str(), code.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a Slack code says (`ofSlackCode`), or none when it says nothing about the connection or a
/// channel.
pub fn of_slack_code(code: &str) -> Option<PostRefusal> {
    let code = code.trim();
    if code.is_empty() || SLACK_UNAVAILABLE_ERRORS.contains(&code) || code.starts_with("http_") {
        return None;
    }
    // Checked first: it is one of the not-connected answers too.
    let scope = if SLACK_CHANNEL_REFUSED_ERRORS.contains(&code) {
        RefusalScope::Channel
    } else if SLACK_NOT_CONNECTED_ERRORS.contains(&code) {
        RefusalScope::Connection
    } else {
        return None;
    };
    Some(PostRefusal {
        scope,
        code: code.to_string(),
    })
}

/// What a Slack call that failed says (`ofSlack`): by the code Slack answered. An HTTP answer
/// without one (`HTTP 503`), and a call Slack never answered, say nothing.
pub fn of_slack(error: &SlackError) -> Option<PostRefusal> {
    match error {
        SlackError::Api { code, .. } if !code.trim().starts_with("HTTP ") => of_slack_code(code),
        _ => None,
    }
}

/// Whether words are Microsoft Entra's own error: `AADSTS7000222` (`ENTRA_ERROR`).
fn is_entra_error(words: &str) -> bool {
    words.match_indices("AADSTS").any(|(at, found)| {
        words[at + found.len()..]
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_digit())
    })
}

/// Whose a Microsoft Teams refusal of `family` is: the server's app for the Bot Framework refusing
/// the bot itself, else the connection's or one channel's.
fn teams_scope(family: &RefusalFamily, is_bot_framework: bool) -> Option<RefusalScope> {
    let of = |at: usize| is(family, MICROSOFT_TEAMS_REFUSALS, at);
    if of(TEAMS_NOT_CONNECTED) && is_bot_framework {
        return Some(RefusalScope::App);
    }
    if of(TEAMS_NOT_CONNECTED) || of(TEAMS_APP_DISABLED) || of(TEAMS_MISSING_PERMISSION) {
        return Some(RefusalScope::Connection);
    }
    if of(TEAMS_APP_NOT_IN_TEAM) || of(TEAMS_BLOCKED_BY_USER) || of(TEAMS_NOT_FOUND) {
        return Some(RefusalScope::Channel);
    }
    None
}

/// What a Microsoft Teams call that failed says (`ofMicrosoftTeams`): Microsoft Graph's refusal,
/// or the Bot Framework's when `is_bot_framework` - whose 401 and `BotNotRegistered` are the
/// server's app's (#13054). Microsoft Entra refusing the app's credentials, and a call Microsoft
/// never answered, say nothing.
pub fn of_microsoft_teams(error: &TeamsError, is_bot_framework: bool) -> Option<PostRefusal> {
    let TeamsError::Api {
        status_code,
        code,
        message,
    } = error
    else {
        return None;
    };
    // The server's own app credentials: not one project's connection.
    if is_entra_error(message) {
        return None;
    }
    let code = code.as_deref().unwrap_or_default().trim();
    let family = microsoft_teams_family(Some(*status_code), code, message)?;
    let scope = teams_scope(family, is_bot_framework)?;
    Some(PostRefusal {
        scope,
        code: kept(&answer_of(Some(*status_code), code)),
    })
}

/// What OneUptime's own words for a post Microsoft Teams refused say (`ofMicrosoftTeams` of an
/// exception that carries no answer): only the roster's refusal of a team the app is not in, said
/// in Microsoft's words within them, names a family - that channel's.
pub fn of_microsoft_teams_words(words: &str) -> Option<PostRefusal> {
    if is_entra_error(words) {
        return None;
    }
    let family = microsoft_teams_family(None, "", words)?;
    let scope = teams_scope(family, false)?;
    Some(PostRefusal {
        scope,
        code: kept(family.codes.first().copied().unwrap_or_default()),
    })
}

/// What a Mattermost call that failed says (`ofMattermost`): by its status, or by its error's id
/// where the status says less - an archived channel is a 400. In Mattermost's own words: `401
/// api.context.session_expired.app_error`. A call Mattermost never answered says nothing.
pub fn of_mattermost(status: Option<u16>, error_id: &str) -> Option<PostRefusal> {
    let status = status?;
    let family = mattermost_family(Some(status), error_id);
    let of = |at: usize| family.is_some_and(|family| is(family, MATTERMOST_REFUSALS, at));
    let scope = if status == 401 || of(MATTERMOST_NOT_CONNECTED) {
        RefusalScope::Connection
    } else if matches!(status, 403 | 404) || of(MATTERMOST_CHANNEL_ARCHIVED) {
        RefusalScope::Channel
    } else {
        return None;
    };
    Some(PostRefusal {
        scope,
        code: kept(&answer_of(Some(status), error_id)),
    })
}

/// What a Matrix homeserver's refusal says (`ofMatrix`): by its status, or by its `errcode` -
/// `401 M_UNKNOWN_TOKEN`. A call the homeserver never answered says nothing.
pub fn of_matrix(status: Option<u16>, errcode: &str) -> Option<PostRefusal> {
    let status = status?;
    let family = matrix_family(Some(status), errcode);
    let of = |at: usize| family.is_some_and(|family| is(family, MATRIX_REFUSALS, at));
    let scope = if status == 401 || of(MATRIX_NOT_CONNECTED) {
        RefusalScope::Connection
    } else if matches!(status, 403 | 404) || of(MATRIX_FORBIDDEN) || of(MATRIX_NOT_FOUND) {
        RefusalScope::Channel
    } else {
        return None;
    };
    Some(PostRefusal {
        scope,
        code: kept(&answer_of(Some(status), errcode)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(refusal: Option<PostRefusal>) -> Option<(RefusalScope, String)> {
        refusal.map(|refusal| (refusal.scope, refusal.code))
    }

    fn slack(code: &str) -> SlackError {
        SlackError::Api {
            code: code.to_string(),
            message: String::new(),
        }
    }

    fn teams(status_code: u16, code: Option<&str>, message: &str) -> TeamsError {
        TeamsError::Api {
            status_code,
            code: code.map(str::to_string),
            message: message.to_string(),
        }
    }

    #[test]
    fn a_slack_code_is_the_connections_or_one_channels() {
        use RefusalScope::{Channel, Connection};
        let of = |code: &str| scope(of_slack(&slack(code)));
        assert_eq!(
            of("token_revoked"),
            Some((Connection, "token_revoked".into()))
        );
        assert_eq!(
            of("missing_scope"),
            Some((Connection, "missing_scope".into()))
        );
        assert_eq!(of("is_archived"), Some((Channel, "is_archived".into())));
        assert_eq!(
            of("not_in_channel"),
            Some((Channel, "not_in_channel".into()))
        );
        // An organization's workspace OneUptime left: the channel's, though not connected there.
        assert_eq!(
            of("team_access_not_granted"),
            Some((Channel, "team_access_not_granted".into()))
        );
        // Slack not answering now, an HTTP answer, a code of no list: nothing.
        assert_eq!(of("ratelimited"), None);
        assert_eq!(of("HTTP 503"), None);
        assert_eq!(scope(of_slack_code("http_503")), None);
        assert_eq!(of("msg_too_long"), None);
        assert_eq!(of(""), None);
        assert_eq!(
            scope(of_slack(&SlackError::Transport("reset".into()))),
            None
        );
    }

    #[test]
    fn a_graph_refusal_is_the_connections_and_the_bot_frameworks_refusal_of_the_bot_the_apps() {
        use RefusalScope::{App, Channel, Connection};
        let graph = |error: TeamsError| scope(of_microsoft_teams(&error, false));
        let bot = |error: TeamsError| scope(of_microsoft_teams(&error, true));
        assert_eq!(
            graph(teams(401, Some("InvalidAuthenticationToken"), "{}")),
            Some((Connection, "401 InvalidAuthenticationToken".into()))
        );
        assert_eq!(bot(teams(401, None, "{}")), Some((App, "401".into())));
        assert_eq!(
            bot(teams(403, Some("BotNotRegistered"), "{}")),
            Some((App, "403 BotNotRegistered".into()))
        );
        assert_eq!(
            bot(teams(403, Some("BotDisabledByAdmin"), "{}")),
            Some((Connection, "403 BotDisabledByAdmin".into()))
        );
        assert_eq!(
            bot(teams(403, Some("ConversationBlockedByUser"), "{}")),
            Some((Channel, "403 ConversationBlockedByUser".into()))
        );
        assert_eq!(
            bot(teams(
                403,
                Some("Forbidden"),
                r#"{"error":{"message":"The bot is not part of the conversation roster."}}"#
            )),
            Some((Channel, "403 Forbidden".into()))
        );
        assert_eq!(
            graph(teams(404, Some("NotFound"), "{}")),
            Some((Channel, "404 NotFound".into()))
        );
        // Entra refusing the server's credentials, Teams not answering now: nothing.
        assert_eq!(
            graph(teams(401, None, "AADSTS7000222: the secret expired")),
            None
        );
        assert_eq!(bot(teams(503, None, "{}")), None);
        assert_eq!(bot(teams(429, Some("Throttled"), "{}")), None);
        assert_eq!(bot(TeamsError::Transport("reset".into())), None);
        assert_eq!(bot(TeamsError::TokenExchange("AADSTS".into())), None);
    }

    #[test]
    fn oneuptimes_words_name_the_channel_only_for_the_rosters_refusal() {
        assert_eq!(
            scope(of_microsoft_teams_words(
                "Microsoft Teams refused the message to \"ops\" because the OneUptime bot is not a member of that conversation. Microsoft's response was: \"The bot is not part of the conversation roster.\""
            )),
            Some((RefusalScope::Channel, "BotNotInConversationRoster".into()))
        );
        assert_eq!(
            scope(of_microsoft_teams_words(
                "The OneUptime app is not installed in the Microsoft Teams team that owns \"ops\"."
            )),
            None
        );
    }

    #[test]
    fn a_mattermost_or_matrix_refusal_is_the_connections_or_the_channels_by_its_status() {
        use RefusalScope::{Channel, Connection};
        assert_eq!(
            scope(of_mattermost(
                Some(401),
                "api.context.session_expired.app_error"
            )),
            Some((
                Connection,
                "401 api.context.session_expired.app_error".into()
            ))
        );
        assert_eq!(
            scope(of_mattermost(
                Some(400),
                "api.post.create_post.can_not_post_to_deleted.error"
            )),
            Some((
                Channel,
                "400 api.post.create_post.can_not_post_to_deleted.error".into()
            ))
        );
        assert_eq!(
            scope(of_mattermost(Some(403), "")),
            Some((Channel, "403".into()))
        );
        assert_eq!(
            scope(of_mattermost(Some(404), "x")),
            Some((Channel, "404 x".into()))
        );
        assert_eq!(scope(of_mattermost(Some(429), "")), None);
        assert_eq!(scope(of_mattermost(Some(503), "")), None);
        assert_eq!(scope(of_mattermost(None, "")), None);
        assert_eq!(
            scope(of_matrix(Some(401), "M_UNKNOWN_TOKEN")),
            Some((Connection, "401 M_UNKNOWN_TOKEN".into()))
        );
        assert_eq!(
            scope(of_matrix(Some(403), "M_FORBIDDEN")),
            Some((Channel, "403 M_FORBIDDEN".into()))
        );
        assert_eq!(scope(of_matrix(Some(429), "M_LIMIT_EXCEEDED")), None);
        assert_eq!(scope(of_matrix(None, "")), None);
    }

    #[test]
    fn the_families_are_found_where_they_are_listed() {
        let has = |families: &[RefusalFamily], at: usize, code: &str| {
            families
                .get(at)
                .is_some_and(|family| family.codes.contains(&code))
        };
        assert!(has(
            MICROSOFT_TEAMS_REFUSALS,
            TEAMS_APP_NOT_IN_TEAM,
            "BotNotInConversationRoster"
        ));
        assert!(has(
            MICROSOFT_TEAMS_REFUSALS,
            TEAMS_BLOCKED_BY_USER,
            "ConversationBlockedByUser"
        ));
        assert!(has(
            MICROSOFT_TEAMS_REFUSALS,
            TEAMS_APP_DISABLED,
            "BotDisabledByAdmin"
        ));
        assert!(has(
            MICROSOFT_TEAMS_REFUSALS,
            TEAMS_NOT_CONNECTED,
            "BotNotRegistered"
        ));
        assert!(has(
            MICROSOFT_TEAMS_REFUSALS,
            TEAMS_MISSING_PERMISSION,
            "Forbidden"
        ));
        assert!(has(MICROSOFT_TEAMS_REFUSALS, TEAMS_NOT_FOUND, "NotFound"));
        assert!(has(
            MATTERMOST_REFUSALS,
            MATTERMOST_NOT_CONNECTED,
            "api.context.session_expired.app_error"
        ));
        assert!(has(
            MATTERMOST_REFUSALS,
            MATTERMOST_CHANNEL_ARCHIVED,
            "api.post.create_post.can_not_post_to_deleted.error"
        ));
        assert!(has(
            MATRIX_REFUSALS,
            MATRIX_NOT_CONNECTED,
            "M_UNKNOWN_TOKEN"
        ));
        assert!(has(MATRIX_REFUSALS, MATRIX_FORBIDDEN, "M_FORBIDDEN"));
        assert!(has(MATRIX_REFUSALS, MATRIX_NOT_FOUND, "M_NOT_FOUND"));
    }

    #[test]
    fn a_long_code_is_cut() {
        let long = "x".repeat(300);
        assert_eq!(
            of_mattermost(Some(401), &long).map(|refusal| refusal.code.chars().count()),
            Some(MAX_CODE_LENGTH)
        );
    }
}

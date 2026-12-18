//! Who is in a Slack channel, who somebody is in Slack, and inviting somebody into one (Node's
//! `SlackChannelMembers` and `SlackAccountByEmail`).
//!
//! What OneUptime asks of Slack's Web API, each a scope the app asks for already:
//!
//! - `conversations.info`: is the channel private, archived (`channels:read`, `groups:read`);
//! - `conversations.members`: who is in it (`channels:read`, `groups:read`);
//! - `users.info`: a name for somebody OneUptime does not know, and whether they are a bot
//!   (`users:read`; their email with `users:read.email`);
//! - `users.lookupByEmail`: the account of a member who has not connected theirs
//!   (`users:read.email`);
//! - `conversations.invite`: one person a request, so each gets an answer of their own;
//! - `conversations.join`: a public channel the app was taken out of, joined before it invites.
//!
//! A private channel can be read and invited into only while the app is in it: Slack answers
//! `channel_not_found` for one it was removed from, as for one deleted. One try each, no retries:
//! a person is waiting on the page for the answer, and a refusal is told to them as it is.

use std::time::Duration;

use serde_json::Value;
use uuid::Uuid;

use super::{ChannelMembers, ChannelState};

/// Slackbot is in no channel's list as a bot: it is left out by its id.
pub(super) const SLACKBOT_USER_ID: &str = "USLACKBOT";

/// How many member ids are read a page, as Slack recommends.
const MEMBERS_PAGE_SIZE: usize = 200;

/// Slack's answer for a call made in a workspace of an Enterprise organization that OneUptime is
/// not added to, or no longer is.
const WORKSPACE_NOT_ADDED: &str = "team_access_not_granted";

/// Slack's answers that mean the project's connection to Slack no longer works.
const NOT_CONNECTED: [&str; 8] = [
    "invalid_auth",
    "not_authed",
    "account_inactive",
    "token_revoked",
    "token_expired",
    WORKSPACE_NOT_ADDED,
    "missing_scope",
    "not_allowed_token_type",
];

/// Slack's answers that mean it could not answer now: ask again in a minute.
const UNAVAILABLE: [&str; 9] = [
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

/// What OneUptime remembers of who has an email address in Slack, per project and member.
const ACCOUNT_CACHE_NAMESPACE: &str = "workspace-slack-account-by-email";

/// An account is remembered for an hour, no account for ten minutes.
const ACCOUNT_CACHE_TIME: Duration = Duration::from_secs(60 * 60);
const NO_ACCOUNT_CACHE_TIME: Duration = Duration::from_secs(10 * 60);

/// What the cache holds for a member nobody in Slack has the address of: never a Slack id, which is
/// upper-case letters and digits.
const NO_ACCOUNT: &str = "-";

/// After a guest's Slack id in the cache.
const GUEST_SUFFIX: &str = ":guest";

/// What Slack answered when it refused a call: its code (`is_archived`), or how the call failed -
/// `no_answer` when it did not answer, `http_503` for an answer with no code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SlackRefusal(pub(super) String);

impl SlackRefusal {
    pub(super) fn code(&self) -> &str {
        &self.0
    }

    /// The channel is out of OneUptime's sight: deleted, or private with the app no longer in it.
    pub(super) fn is_channel_gone(&self) -> bool {
        self.0 == "channel_not_found"
    }

    /// The channel's workspace no longer has OneUptime: an Enterprise organization's installation
    /// removed from it. The project's connection still works in its other workspaces.
    pub(super) fn is_workspace_not_added(&self) -> bool {
        self.0 == WORKSPACE_NOT_ADDED
    }

    /// The project's connection to Slack no longer works.
    pub(super) fn is_not_connected(&self) -> bool {
        NOT_CONNECTED.contains(&self.0.as_str())
    }

    /// Slack could not answer now.
    pub(super) fn is_unavailable(&self) -> bool {
        UNAVAILABLE.contains(&self.0.as_str())
            || self.0.starts_with("http_5")
            || self.0 == "http_429"
    }

    /// What a failed read or write of a channel says about the channel (`getChannelStateOfError`).
    pub(super) fn channel_state(&self) -> ChannelState {
        if self.is_channel_gone() {
            ChannelState::Unreachable
        } else if self.is_workspace_not_added() {
            ChannelState::WorkspaceNotAdded
        } else if self.is_not_connected() {
            ChannelState::NotConnected
        } else {
            ChannelState::Unavailable
        }
    }
}

/// A channel, as `conversations.info` tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SlackChannel {
    pub(super) name: String,
    pub(super) is_private: bool,
    pub(super) is_archived: bool,
}

/// A Slack account, as `users.info` and `users.lookupByEmail` tell it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SlackPerson {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) email: String,
    pub(super) is_bot: bool,
    pub(super) is_deactivated: bool,
    pub(super) is_guest: bool,
}

/// The Slack account with a member's email address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SlackEmailAccount {
    pub(super) slack_user_id: String,
    /// A guest's account: Slack keeps guests out of most channels.
    pub(super) is_guest: bool,
}

impl SlackEmailAccount {
    fn to_cache_value(&self) -> String {
        if self.is_guest {
            format!("{}{GUEST_SUFFIX}", self.slack_user_id)
        } else {
            self.slack_user_id.clone()
        }
    }

    fn from_cache_value(value: &str) -> Self {
        match value.strip_suffix(GUEST_SUFFIX) {
            Some(id) => Self {
                slack_user_id: id.to_string(),
                is_guest: true,
            },
            None => Self {
                slack_user_id: value.to_string(),
                is_guest: false,
            },
        }
    }
}

/// A Slack user's name, as Slack shows it in a channel (`readName`): their display name, else
/// their real name, else their handle.
fn read_name(user: &Value) -> String {
    let profile = &user["profile"];
    [
        &profile["display_name"],
        &profile["real_name"],
        &user["real_name"],
        &user["name"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|name| !name.is_empty())
    .unwrap_or_default()
    .to_string()
}

/// A Slack user object (`toPersonFacts`); none without an id.
fn person_of(user: &Value) -> Option<SlackPerson> {
    let id = user["id"].as_str().filter(|id| !id.is_empty())?;
    let is = |key: &str| user[key].as_bool() == Some(true);
    Some(SlackPerson {
        id: id.to_string(),
        name: read_name(user),
        email: user["profile"]["email"]
            .as_str()
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        is_bot: is("is_bot") || is("is_app_user") || id == SLACKBOT_USER_ID,
        is_deactivated: is("deleted"),
        is_guest: is("is_restricted") || is("is_ultra_restricted"),
    })
}

impl ChannelMembers {
    /// One Web API call: its answer when Slack says ok, what it refused with otherwise.
    async fn slack_call(
        &self,
        token: &str,
        method: &str,
        form: &[(&str, String)],
    ) -> Result<Value, SlackRefusal> {
        let url = format!(
            "{}/{method}",
            self.posts.slack_client().api_base_url.trim_end_matches('/')
        );
        let response = self
            .posts
            .http()
            .post(url)
            .bearer_auth(token)
            .form(form)
            .send()
            .await
            .map_err(|error| {
                tracing::debug!(method, error = %error.without_url(), "Slack did not answer.");
                SlackRefusal("no_answer".to_string())
            })?;
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        let code = body["error"].as_str().unwrap_or_default();
        if !status.is_success() {
            return Err(SlackRefusal(if code.is_empty() {
                format!("http_{}", status.as_u16())
            } else {
                code.to_string()
            }));
        }
        if body["ok"].as_bool() != Some(true) {
            return Err(SlackRefusal(if code.is_empty() {
                "unknown_error".to_string()
            } else {
                code.to_string()
            }));
        }
        Ok(body)
    }

    /// A channel's name, kind and state (`getChannel`).
    pub(super) async fn slack_channel(
        &self,
        token: &str,
        channel_id: &str,
    ) -> Result<SlackChannel, SlackRefusal> {
        let body = self
            .slack_call(
                token,
                "conversations.info",
                &[("channel", channel_id.to_string())],
            )
            .await?;
        let channel = &body["channel"];
        let is = |key: &str| channel[key].as_bool() == Some(true);
        Ok(SlackChannel {
            name: channel["name"].as_str().unwrap_or_default().to_string(),
            is_private: is("is_private") || (is("is_group") && !is("is_mpim")),
            is_archived: is("is_archived"),
        })
    }

    /// The ids of the people and apps in a channel, page by page, up to `max` (`getMemberIds`).
    pub(super) async fn slack_member_ids(
        &self,
        token: &str,
        channel_id: &str,
        max: usize,
    ) -> Result<Vec<String>, SlackRefusal> {
        let mut ids: Vec<String> = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut form = vec![
                ("channel", channel_id.to_string()),
                ("limit", MEMBERS_PAGE_SIZE.to_string()),
            ];
            if !cursor.is_empty() {
                form.push(("cursor", cursor.clone()));
            }
            let body = self
                .slack_call(token, "conversations.members", &form)
                .await?;
            for member in body["members"].as_array().into_iter().flatten() {
                if let Some(member) = member.as_str().filter(|id| !id.is_empty()) {
                    if !ids.iter().any(|known| known == member) {
                        ids.push(member.to_string());
                    }
                }
            }
            cursor = body["response_metadata"]["next_cursor"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            if cursor.is_empty() || ids.len() >= max {
                break;
            }
        }
        ids.truncate(max);
        Ok(ids)
    }

    /// Who an account is, by a method that answers with one (`readPerson`); none when Slack
    /// answers that it knows nobody so.
    async fn slack_person_by(
        &self,
        token: &str,
        method: &str,
        form: &[(&str, String)],
        not_found: &[&str],
    ) -> Result<Option<SlackPerson>, SlackRefusal> {
        match self.slack_call(token, method, form).await {
            Ok(body) => Ok(person_of(&body["user"])),
            Err(refusal) if not_found.contains(&refusal.code()) => Ok(None),
            Err(refusal) => Err(refusal),
        }
    }

    /// Who a Slack account is (`getPerson`); none when Slack knows no such account.
    pub(super) async fn slack_person(
        &self,
        token: &str,
        slack_user_id: &str,
    ) -> Result<Option<SlackPerson>, SlackRefusal> {
        self.slack_person_by(
            token,
            "users.info",
            &[("user", slack_user_id.to_string())],
            &["user_not_found", "users_not_found"],
        )
        .await
    }

    /// The Slack account with this email address (`findPersonByEmail`); none when there is none. An
    /// app installed before it asked for `users:read.email` finds nobody this way.
    async fn slack_person_by_email(
        &self,
        token: &str,
        email: &str,
    ) -> Result<Option<SlackPerson>, SlackRefusal> {
        self.slack_person_by(
            token,
            "users.lookupByEmail",
            &[("email", email.to_string())],
            &["users_not_found", "user_not_found", "missing_scope"],
        )
        .await
    }

    /// Invites one person; what Slack answered when it refuses (`invite`).
    pub(super) async fn slack_invite(
        &self,
        token: &str,
        channel_id: &str,
        slack_user_id: &str,
    ) -> Result<(), SlackRefusal> {
        self.slack_call(
            token,
            "conversations.invite",
            &[
                ("channel", channel_id.to_string()),
                ("users", slack_user_id.to_string()),
            ],
        )
        .await
        .map(|_| ())
    }

    /// The app joins a public channel (`join`).
    pub(super) async fn slack_join(
        &self,
        token: &str,
        channel_id: &str,
    ) -> Result<(), SlackRefusal> {
        self.slack_call(
            token,
            "conversations.join",
            &[("channel", channel_id.to_string())],
        )
        .await
        .map(|_| ())
    }

    /// The Slack account with a member's email address (`SlackAccountByEmail.find`): none when there
    /// is none, and for a deactivated account or a bot, which are nobody to add. With `use_cache`
    /// an earlier answer stands; without it Slack is asked. What Slack answered is remembered per
    /// project and member - an hour for an account, ten minutes for none - and a cache that cannot
    /// be read or written asks Slack every time.
    pub(super) async fn slack_account_by_email(
        &self,
        project_id: Uuid,
        token: &str,
        user_id: Uuid,
        email: &str,
        use_cache: bool,
    ) -> Result<Option<SlackEmailAccount>, SlackRefusal> {
        let email = email.trim().to_lowercase();
        if email.is_empty() {
            return Ok(None);
        }
        let key = format!("{project_id}:{user_id}");
        if use_cache {
            match self.read_cache(ACCOUNT_CACHE_NAMESPACE, &key).await {
                Some(cached) if cached == NO_ACCOUNT => return Ok(None),
                Some(cached) if !cached.is_empty() => {
                    return Ok(Some(SlackEmailAccount::from_cache_value(&cached)))
                }
                _ => {}
            }
        }
        let person = self.slack_person_by_email(token, &email).await?;
        let account = person
            .filter(|person| !person.is_deactivated && !person.is_bot)
            .map(|person| SlackEmailAccount {
                slack_user_id: person.id,
                is_guest: person.is_guest,
            });
        let (value, time) = match &account {
            Some(account) => (account.to_cache_value(), ACCOUNT_CACHE_TIME),
            None => (NO_ACCOUNT.to_string(), NO_ACCOUNT_CACHE_TIME),
        };
        self.write_cache(ACCOUNT_CACHE_NAMESPACE, &key, value, time)
            .await;
        Ok(account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_answer_says_what_it_says_of_the_channel() {
        let state = |code: &str| SlackRefusal(code.to_string()).channel_state();
        assert_eq!(state("channel_not_found"), ChannelState::Unreachable);
        assert_eq!(
            state("team_access_not_granted"),
            ChannelState::WorkspaceNotAdded
        );
        assert_eq!(state("token_revoked"), ChannelState::NotConnected);
        assert_eq!(state("missing_scope"), ChannelState::NotConnected);
        assert_eq!(state("ratelimited"), ChannelState::Unavailable);
        assert_eq!(state("no_answer"), ChannelState::Unavailable);
        assert!(SlackRefusal("http_503".to_string()).is_unavailable());
        assert!(SlackRefusal("http_429".to_string()).is_unavailable());
        assert!(!SlackRefusal("http_404".to_string()).is_unavailable());
        assert!(SlackRefusal("team_access_not_granted".to_string()).is_not_connected());
    }

    #[test]
    fn a_person_is_named_as_slack_shows_them_in_a_channel() {
        let person = person_of(&json!({
            "id": "U1",
            "name": "ada",
            "real_name": "Ada L",
            "profile": { "display_name": " ", "real_name": "Ada Lovelace", "email": " ada@x.test " },
            "is_restricted": true
        }));
        assert_eq!(
            person,
            Some(SlackPerson {
                id: "U1".to_string(),
                name: "Ada Lovelace".to_string(),
                email: "ada@x.test".to_string(),
                is_bot: false,
                is_deactivated: false,
                is_guest: true,
            })
        );
        let slackbot = person_of(&json!({ "id": SLACKBOT_USER_ID, "name": "slackbot" }));
        assert_eq!(slackbot.map(|person| person.is_bot), Some(true));
        assert_eq!(person_of(&json!({ "name": "nobody" })), None);
    }

    #[test]
    fn a_guest_s_account_is_remembered_as_one() {
        let guest = SlackEmailAccount {
            slack_user_id: "U0GUEST".to_string(),
            is_guest: true,
        };
        assert_eq!(guest.to_cache_value(), "U0GUEST:guest");
        assert_eq!(SlackEmailAccount::from_cache_value("U0GUEST:guest"), guest);
        assert_eq!(
            SlackEmailAccount::from_cache_value("U0ADA"),
            SlackEmailAccount {
                slack_user_id: "U0ADA".to_string(),
                is_guest: false,
            }
        );
    }
}

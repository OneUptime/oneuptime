//! ON-CALL USER GROUPS: a Slack user group, or a Microsoft Teams tag, that
//! follows one or more on-call schedules (`WorkspaceUserGroup`). OneUptime
//! keeps its members equal to whoever is on call in them right now - at
//! every hand-off, override, skip and layer edit - so anyone can @mention it
//! to reach them (Node's `Types/Workspace/WorkspaceUserGroup.ts`,
//! `Server/Utils/Workspace/UserGroups/*`).
//!
//! - [`engine`]: keeping the groups in step (`WorkspaceUserGroupSync`): the
//!   worker job's round, a schedule's roster changing, a person pressing
//!   Try again.
//! - [`slack`] and [`teams`]: what keeping one group in step asks of Slack's
//!   Web API (`SlackUserGroups`) and of Microsoft Graph and the Bot Connector
//!   (`MicrosoftTeamsTags`).
//! - [`manager`]: what the on-call schedule page's card asks
//!   (`WorkspaceUserGroupManager`): the groups that follow a schedule, the
//!   Connect form's list, connecting, disconnecting and Try again.
//! - [`organization`]: Slack installed for a whole Enterprise organization,
//!   as its connection stores it (`SlackOrganization`).
//!
//! Linking a group replaces whoever was in it. Unlinking it from its last
//! schedule leaves it as it is: OneUptime stops changing it. When nobody is
//! on call in any schedule a group follows, Slack cannot hold an empty user
//! group, so OneUptime turns the group off until somebody is on call again,
//! and turns it back on then. A Microsoft Teams tag is emptied the same way.

pub mod engine;
pub mod manager;
pub mod organization;
pub mod slack;
pub mod teams;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use engine::{
    groups_following_schedules, request_sync_for_groups, request_sync_for_schedules,
    TeamsAppCredentials, WorkspaceUserGroupSync, WORKSPACE_USER_GROUP_SYNC_BATCH_SIZE,
};
pub use manager::{ManagerError, WorkspaceUserGroupManager};

/// The table of on-call user groups.
pub const WORKSPACE_USER_GROUP_TABLE: &str = "WorkspaceUserGroup";

/// The join table of the schedules a group follows.
pub const WORKSPACE_USER_GROUP_SCHEDULE_TABLE: &str = "WorkspaceUserGroupOnCallDutyPolicySchedule";

/// How often OneUptime looks at a group that is in step, to undo hand edits
/// (`WORKSPACE_USER_GROUP_CHECK_EVERY_MINUTES`).
pub const WORKSPACE_USER_GROUP_CHECK_EVERY_MINUTES: i64 = 15;

/// How soon OneUptime tries again after the workspace did not answer, or
/// asked it to slow down (`WORKSPACE_USER_GROUP_RETRY_UNAVAILABLE_MINUTES`).
pub const WORKSPACE_USER_GROUP_RETRY_UNAVAILABLE_MINUTES: i64 = 2;

/// How soon it tries again after a refusal somebody has to fix: a plan, a
/// permission, a setting (`WORKSPACE_USER_GROUP_RETRY_REFUSED_MINUTES`).
pub const WORKSPACE_USER_GROUP_RETRY_REFUSED_MINUTES: i64 = 60;

/// What OneUptime accepts as a Slack user group's handle: Slack documents
/// no length; past this it decides.
pub const SLACK_USER_GROUP_HANDLE_MAX_LENGTH: usize = 80;

/// A Slack user group's name, at most.
pub const SLACK_USER_GROUP_NAME_MAX_LENGTH: usize = 100;

/// A Microsoft Teams tag's name holds 40 characters.
pub const MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH: usize = 40;

/// A Microsoft Teams tag holds 200 people.
pub const MICROSOFT_TEAMS_TAG_MAX_MEMBERS: usize = 200;

/// A new Microsoft Teams tag starts with 25 people at most.
pub const MICROSOFT_TEAMS_TAG_MAX_MEMBERS_ON_CREATE: usize = 25;

/// The product's name where an installation names it nothing else.
pub const ONEUPTIME_PRODUCT_NAME: &str = "OneUptime";

/// The workspaces a group can be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupWorkspace {
    /// A Slack user group.
    Slack,
    /// A Microsoft Teams tag.
    MicrosoftTeams,
}

impl GroupWorkspace {
    /// The workspace a stored or sent `workspaceType` names; none for any
    /// other workspace.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Slack" => Some(Self::Slack),
            "MicrosoftTeams" => Some(Self::MicrosoftTeams),
            _ => None,
        }
    }

    /// As stored (`WorkspaceType`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "MicrosoftTeams",
        }
    }

    /// As people read it (`getWorkspaceTypeDisplayName`).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
        }
    }

    /// Slack first, then Microsoft Teams: the order every list of them uses.
    const fn order(self) -> u8 {
        match self {
            Self::Slack => 0,
            Self::MicrosoftTeams => 1,
        }
    }
}

/// Why the last sync of a group could not keep it in step
/// (`WorkspaceUserGroupProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Problem {
    /// The project is not connected to the workspace any more.
    NotConnected,
    /// Slack: user groups need a paid Slack plan.
    PaidPlanNeeded,
    /// Slack: OneUptime's app was installed before it asked to manage user
    /// groups (`usergroups:read` and `usergroups:write`).
    MissingScope,
    /// Slack: only workspace owners and admins may change user groups there.
    AdminsOnly,
    /// Microsoft Teams: the tenant has not let OneUptime manage tags
    /// (`TeamworkTag.ReadWrite.All`).
    MissingPermission,
    /// The user group, or the tag, is gone from the workspace.
    Gone,
    /// Microsoft Teams: the team is gone, or OneUptime's app is not in it.
    TeamGone,
    /// Slack: somebody turned the user group off; OneUptime keeps its
    /// members up to date but leaves it off.
    TurnedOffInWorkspace,
    /// The workspace did not answer, or asked OneUptime to slow down.
    Unavailable,
    /// Anything else the workspace refused; `problemDetail` holds its words.
    Refused,
}

impl Problem {
    /// Every problem, in Node's order.
    pub const ALL: [Self; 10] = [
        Self::NotConnected,
        Self::PaidPlanNeeded,
        Self::MissingScope,
        Self::AdminsOnly,
        Self::MissingPermission,
        Self::Gone,
        Self::TeamGone,
        Self::TurnedOffInWorkspace,
        Self::Unavailable,
        Self::Refused,
    ];

    /// As stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotConnected => "NotConnected",
            Self::PaidPlanNeeded => "PaidPlanNeeded",
            Self::MissingScope => "MissingScope",
            Self::AdminsOnly => "AdminsOnly",
            Self::MissingPermission => "MissingPermission",
            Self::Gone => "Gone",
            Self::TeamGone => "TeamGone",
            Self::TurnedOffInWorkspace => "TurnedOffInWorkspace",
            Self::Unavailable => "Unavailable",
            Self::Refused => "Refused",
        }
    }

    /// The problem a stored value names; none for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|problem| problem.as_str() == value)
    }

    /// Whether a sync that met it still went through: the group holds the
    /// right people (none, or somebody turned the group off in Slack).
    pub const fn is_in_step(problem: Option<Self>) -> bool {
        matches!(problem, None | Some(Self::TurnedOffInWorkspace))
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why somebody on call is not in the group
/// (`WorkspaceUserGroupLeftOutReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeftOutReason {
    /// OneUptime cannot find them in the workspace.
    NotFound,
    /// A guest: Slack does not put guests in user groups.
    Guest,
    /// Their account in the workspace is deactivated.
    Deactivated,
    /// Microsoft Teams: not a member of the team the tag is in.
    NotInTeam,
}

impl LeftOutReason {
    /// The reason a stored value names; none for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::NotFound,
            Self::Guest,
            Self::Deactivated,
            Self::NotInTeam,
        ]
        .into_iter()
        .find(|reason| reason.as_str() == value)
    }

    /// As stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "NotFound",
            Self::Guest => "Guest",
            Self::Deactivated => "Deactivated",
            Self::NotInTeam => "NotInTeam",
        }
    }
}

/// Somebody OneUptime put in a group: who they are, and who in the
/// workspace (`WorkspaceUserGroupMember`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    /// Their OneUptime user id.
    pub user_id: String,
    /// Their Slack user id, or Microsoft Entra object id.
    pub workspace_user_id: String,
}

/// Somebody on call who is not in the group, and why
/// (`WorkspaceUserGroupLeftOut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOut {
    /// Their OneUptime user id.
    pub user_id: String,
    /// Why they are not in it.
    pub reason: LeftOutReason,
}

/// What the last sync of a group came to (`WorkspaceUserGroup.syncState`,
/// `WorkspaceUserGroupSyncState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    /// Who OneUptime put in the group.
    pub members: Vec<Member>,
    /// Who is on call in a schedule it follows but could not be put in it.
    pub left_out: Vec<LeftOut>,
    /// Nobody was on call, so OneUptime turned the Slack user group off, or
    /// emptied the Microsoft Teams tag, until somebody is.
    pub is_turned_off: bool,
    /// What stopped the last sync; none when nothing did.
    pub problem: Option<Problem>,
    /// For `Refused`: what the workspace said (`invalid_users`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem_detail: Option<String>,
    /// When OneUptime last looked at the group (ISO 8601).
    pub checked_at: String,
}

impl SyncState {
    /// The state as the row stores it.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// A stored sync state as it is (`readWorkspaceUserGroupSyncState`): what a
/// row holds that is not one comes back as "never synced", and nothing is
/// trusted further than its shape.
pub fn read_sync_state(value: Option<&Value>) -> Option<SyncState> {
    let json = value?.as_object()?;
    let text = |key: &str| json.get(key).and_then(Value::as_str);
    let members = json
        .get("members")
        .and_then(Value::as_array)
        .map(|members| {
            members
                .iter()
                .filter_map(|member| {
                    Some(Member {
                        user_id: member.get("userId")?.as_str()?.to_string(),
                        workspace_user_id: member.get("workspaceUserId")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let left_out = json
        .get("leftOut")
        .and_then(Value::as_array)
        .map(|people| {
            people
                .iter()
                .filter_map(|person| {
                    Some(LeftOut {
                        user_id: person.get("userId")?.as_str()?.to_string(),
                        reason: LeftOutReason::parse(person.get("reason")?.as_str()?)?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(SyncState {
        members,
        left_out,
        is_turned_off: json.get("isTurnedOff") == Some(&Value::Bool(true)),
        problem: text("problem").and_then(Problem::parse),
        problem_detail: text("problemDetail")
            .filter(|detail| !detail.is_empty())
            .map(str::to_string),
        checked_at: text("checkedAt").unwrap_or_default().to_string(),
    })
}

/// A time as JavaScript's `toISOString` writes it.
pub fn iso_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// When to look at a group again (`getNextSyncAt`): in
/// [`WORKSPACE_USER_GROUP_CHECK_EVERY_MINUTES`] once it is in step, soon
/// after the workspace did not answer (or when it asked to wait longer), and
/// hourly after a refusal somebody has to fix.
pub fn next_sync_at(
    now: DateTime<Utc>,
    problem: Option<Problem>,
    retry_after_seconds: Option<u64>,
) -> DateTime<Utc> {
    let minutes = match problem {
        None | Some(Problem::TurnedOffInWorkspace) => WORKSPACE_USER_GROUP_CHECK_EVERY_MINUTES,
        Some(Problem::Unavailable) => {
            let asked =
                i64::try_from(retry_after_seconds.unwrap_or(0).div_ceil(60)).unwrap_or(i64::MAX);
            WORKSPACE_USER_GROUP_RETRY_UNAVAILABLE_MINUTES.max(asked)
        }
        Some(_) => WORKSPACE_USER_GROUP_RETRY_REFUSED_MINUTES,
    };
    now + ChronoDuration::minutes(minutes)
}

/// Whether Slack could take `handle` as a user group's handle
/// (`isValidSlackUserGroupHandle`): lower-case letters, digits, `.`, `_` and
/// `-`, starting with a letter or a digit.
pub fn is_valid_slack_user_group_handle(handle: &str) -> bool {
    if handle.is_empty() || handle.chars().count() > SLACK_USER_GROUP_HANDLE_MAX_LENGTH {
        return false;
    }
    handle.chars().enumerate().all(|(index, character)| {
        let is_letter_or_digit = character.is_ascii_lowercase() || character.is_ascii_digit();
        if index == 0 {
            return is_letter_or_digit;
        }
        is_letter_or_digit || matches!(character, '-' | '_' | '.')
    })
}

/// A handle as people type it (`readSlackUserGroupHandle`):
/// `@payments-oncall` is `payments-oncall`.
pub fn read_slack_user_group_handle(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .trim_start_matches('@')
        .to_string()
}

/// Two texts in the order JavaScript's `localeCompare` puts them in, near
/// enough for names: letters before their case, lower case first.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

/// The first `max` characters of `text` (JavaScript's `substring(0, max)`,
/// near enough: by characters, not UTF-16 units).
pub fn first_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// A workspace refused, or did not answer (`WorkspaceUserGroupError`): the
/// problem the card says, what the workspace said (an error code), and how
/// long it asked OneUptime to wait before trying again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserGroupError {
    /// What it means for the card.
    pub problem: Problem,
    /// The workspace's own words.
    pub detail: Option<String>,
    /// How long it asked to wait.
    pub retry_after_seconds: Option<u64>,
}

impl UserGroupError {
    /// `problem`, with nothing more said.
    pub fn new(problem: Problem) -> Self {
        Self {
            problem,
            detail: None,
            retry_after_seconds: None,
        }
    }

    /// `problem`, in the workspace's words `detail`.
    pub fn with_detail(problem: Problem, detail: impl Into<String>) -> Self {
        Self {
            problem,
            detail: Some(detail.into()),
            retry_after_seconds: None,
        }
    }

    /// The same, asking to wait `retry_after_seconds`.
    #[must_use]
    pub fn retry_after(mut self, retry_after_seconds: Option<u64>) -> Self {
        self.retry_after_seconds = retry_after_seconds;
        self
    }
}

impl fmt::Display for UserGroupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.detail {
            Some(detail) => write!(f, "{}: {detail}", self.problem),
            None => write!(f, "{}", self.problem),
        }
    }
}

impl std::error::Error for UserGroupError {}

/// Somebody on call, as the workspace is asked to find them
/// (`WorkspaceUserGroupPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    /// Their OneUptime user id.
    pub user_id: String,
    /// Their OneUptime email address, to find them by in the workspace.
    pub email: String,
    /// The workspace account they connected to OneUptime
    /// (`WorkspaceUserAuthToken`): a Slack user id, a Microsoft Entra object
    /// id. None when they have not.
    pub connected_workspace_user_id: Option<String>,
}

/// The group as a provider is handed it (`WorkspaceUserGroupTarget`).
#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    /// The project.
    pub project_id: String,
    /// The project's connection to the workspace.
    pub auth_token: String,
    /// Slack: the workspace (team) id - for an Enterprise organization's
    /// installation, its default workspace's. Microsoft Teams: the tenant id.
    pub workspace_project_id: String,
    /// The group's id in the workspace.
    pub workspace_group_id: String,
    /// Microsoft Teams: the team the tag is in. Slack installed for a whole
    /// Enterprise organization: the workspace the group is in.
    pub workspace_team_id: Option<String>,
    /// The group's name as OneUptime knows it (a Teams tag is made again by it).
    pub name: String,
}

/// The token is not printed.
impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Target")
            .field("project_id", &self.project_id)
            .field("workspace_project_id", &self.workspace_project_id)
            .field("workspace_group_id", &self.workspace_group_id)
            .field("workspace_team_id", &self.workspace_team_id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// What making a group hold the people on call came to
/// (`WorkspaceUserGroupProviderResult`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProviderResult {
    /// Who is in it.
    pub members: Vec<Member>,
    /// Who could not be put in it, and why.
    pub left_out: Vec<LeftOut>,
    /// Whether OneUptime turned it off (Slack) or emptied it (Teams).
    pub is_turned_off: bool,
    /// A problem the sync still went through with: somebody turned the group
    /// off in Slack.
    pub problem: Option<Problem>,
    /// The group as the workspace names it now, when it said.
    pub name: Option<String>,
    /// Its handle now, when the workspace said (`Some(None)`: none).
    pub handle: Option<Option<String>>,
    /// Microsoft Teams: the id of a tag OneUptime had to make again.
    pub workspace_group_id: Option<String>,
}

/// What one round of syncs reads once and shares
/// (`WorkspaceUserGroupSyncCache`): the workspace's groups, a team's roster
/// and its tags, by the workspace or team they are of.
#[derive(Debug, Default)]
pub struct SyncCache {
    slack_groups: HashMap<String, Vec<slack::SlackUserGroupInfo>>,
    teams_rosters: HashMap<String, Vec<teams::RosterMember>>,
    teams_tags: HashMap<String, Vec<teams::TagInfo>>,
}

/// The seconds a response's `Retry-After` header asks to wait, as RFC 9110
/// writes it (Node's `RetryAfter.secondsFromHeaders`): delay-seconds or an
/// HTTP-date, held from a second to an hour and rounded up to whole seconds.
/// None for anything else.
pub fn retry_after_seconds(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    retry_after_seconds_of(value, Utc::now())
}

/// [`retry_after_seconds`] of one header value, read at `now`.
pub fn retry_after_seconds_of(value: &str, now: DateTime<Utc>) -> Option<u64> {
    const MIN_MS: i64 = 1_000;
    const MAX_MS: i64 = 60 * 60 * 1_000;
    let text = value.trim_matches([' ', '\t']);
    if text.is_empty() {
        return None;
    }
    let wait_ms = if text.bytes().all(|byte| byte.is_ascii_digit()) {
        text.parse::<i64>()
            .map_or(i64::MAX, |seconds| seconds.saturating_mul(1_000))
    } else {
        crate::messaging_push::parse_http_date(text, now)? - now.timestamp_millis()
    };
    let held = wait_ms.max(MIN_MS).min(MAX_MS);
    u64::try_from(held).ok().map(|ms| ms.div_ceil(1_000))
}

/// A JSON object's text field, trimmed; empty for anything else.
pub(crate) fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// A JSON value as an object; none for anything else.
pub(crate) fn object_of(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_sync_state_is_stored_in_nodes_shape() {
        let state = SyncState {
            members: vec![Member {
                user_id: "u1".into(),
                workspace_user_id: "U0ANA".into(),
            }],
            left_out: vec![LeftOut {
                user_id: "u2".into(),
                reason: LeftOutReason::Guest,
            }],
            is_turned_off: false,
            problem: Some(Problem::Refused),
            problem_detail: Some("invalid_users".into()),
            checked_at: "2026-12-16T10:00:00.000Z".into(),
        };
        assert_eq!(
            state.to_json(),
            json!({
                "members": [{ "userId": "u1", "workspaceUserId": "U0ANA" }],
                "leftOut": [{ "userId": "u2", "reason": "Guest" }],
                "isTurnedOff": false,
                "problem": "Refused",
                "problemDetail": "invalid_users",
                "checkedAt": "2026-12-16T10:00:00.000Z",
            })
        );
        let mut none = state.clone();
        none.problem = None;
        none.problem_detail = None;
        assert_eq!(none.to_json()["problem"], Value::Null);
        assert!(none.to_json().get("problemDetail").is_none());
        assert_eq!(read_sync_state(Some(&state.to_json())), Some(state));
    }

    #[test]
    fn a_stored_state_is_trusted_no_further_than_its_shape() {
        assert_eq!(read_sync_state(None), None);
        assert_eq!(read_sync_state(Some(&json!([1]))), None);
        assert_eq!(read_sync_state(Some(&json!("x"))), None);
        let read = read_sync_state(Some(&json!({
            "members": [{ "userId": 1 }, { "userId": "a", "workspaceUserId": "U1" }],
            "leftOut": [{ "userId": "b", "reason": "Asleep" }, { "userId": "c", "reason": "NotFound" }],
            "isTurnedOff": "yes",
            "problem": "Sleepy",
            "problemDetail": "",
        })));
        assert_eq!(
            read,
            Some(SyncState {
                members: vec![Member {
                    user_id: "a".into(),
                    workspace_user_id: "U1".into()
                }],
                left_out: vec![LeftOut {
                    user_id: "c".into(),
                    reason: LeftOutReason::NotFound
                }],
                is_turned_off: false,
                problem: None,
                problem_detail: None,
                checked_at: String::new(),
            })
        );
    }

    #[test]
    fn the_next_look_is_due_as_node_spaces_them() -> Result<(), String> {
        let now = DateTime::parse_from_rfc3339("2026-10-14T10:00:00Z")
            .map_err(|e| e.to_string())?
            .with_timezone(&Utc);
        let minutes = |at: DateTime<Utc>| (at - now).num_minutes();
        assert_eq!(minutes(next_sync_at(now, None, None)), 15);
        assert_eq!(
            minutes(next_sync_at(now, Some(Problem::TurnedOffInWorkspace), None)),
            15
        );
        assert_eq!(
            minutes(next_sync_at(now, Some(Problem::Unavailable), None)),
            2
        );
        assert_eq!(
            minutes(next_sync_at(now, Some(Problem::Unavailable), Some(300))),
            5
        );
        assert_eq!(
            minutes(next_sync_at(now, Some(Problem::Unavailable), Some(61))),
            2
        );
        assert_eq!(
            minutes(next_sync_at(now, Some(Problem::Unavailable), Some(181))),
            4
        );
        assert_eq!(
            minutes(next_sync_at(now, Some(Problem::AdminsOnly), None)),
            60
        );
        Ok(())
    }

    #[test]
    fn retry_after_is_read_as_rfc_9110_writes_it() -> Result<(), String> {
        let now = DateTime::parse_from_rfc3339("2026-10-14T10:00:00Z")
            .map_err(|e| e.to_string())?
            .with_timezone(&Utc);
        assert_eq!(retry_after_seconds_of("300", now), Some(300));
        assert_eq!(retry_after_seconds_of(" 0 ", now), Some(1));
        assert_eq!(retry_after_seconds_of("99999", now), Some(3_600));
        assert_eq!(
            retry_after_seconds_of("Wed, 14 Oct 2026 10:10:00 GMT", now),
            Some(600)
        );
        assert_eq!(retry_after_seconds_of("1.5", now), None);
        assert_eq!(retry_after_seconds_of("-5", now), None);
        assert_eq!(retry_after_seconds_of("soon", now), None);
        assert_eq!(retry_after_seconds_of("", now), None);
        Ok(())
    }

    #[test]
    fn slack_handles_are_read_and_checked_as_node_reads_them() {
        assert_eq!(
            read_slack_user_group_handle(" @Payments-OnCall "),
            "payments-oncall"
        );
        assert_eq!(read_slack_user_group_handle("@@x"), "x");
        assert!(is_valid_slack_user_group_handle("payments-oncall"));
        assert!(is_valid_slack_user_group_handle("a.b_c-1"));
        assert!(!is_valid_slack_user_group_handle(""));
        assert!(!is_valid_slack_user_group_handle("-payments"));
        assert!(!is_valid_slack_user_group_handle("Payments"));
        assert!(!is_valid_slack_user_group_handle("pay ments"));
        assert!(!is_valid_slack_user_group_handle(&"a".repeat(81)));
        assert!(is_valid_slack_user_group_handle(&"a".repeat(80)));
    }

    #[test]
    fn problems_and_reasons_are_read_by_their_names() {
        for problem in Problem::ALL {
            assert_eq!(Problem::parse(problem.as_str()), Some(problem));
        }
        assert_eq!(Problem::parse("notconnected"), None);
        assert_eq!(
            LeftOutReason::parse("NotInTeam"),
            Some(LeftOutReason::NotInTeam)
        );
        assert_eq!(GroupWorkspace::parse("Slack"), Some(GroupWorkspace::Slack));
        assert_eq!(GroupWorkspace::parse("Mattermost"), None);
        assert!(Problem::is_in_step(None));
        assert!(Problem::is_in_step(Some(Problem::TurnedOffInWorkspace)));
        assert!(!Problem::is_in_step(Some(Problem::Gone)));
    }

    #[test]
    fn names_are_ordered_as_locale_compare_orders_them() {
        assert_eq!(locale_compare("apple", "Banana"), Ordering::Less);
        assert_eq!(locale_compare("a", "A"), Ordering::Less);
        assert_eq!(
            locale_compare("Payments Primary", "Payments Secondary"),
            Ordering::Less
        );
        assert_eq!(first_chars("héllo", 2), "hé");
    }
}

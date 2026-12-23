//! SLACK USER GROUPS, KEPT IN STEP WITH WHO IS ON CALL (Node's
//! `SlackUserGroups`).
//!
//! What OneUptime asks of Slack's Web API to keep a user group equal to the
//! people on call (the engine decides who they are):
//!
//! - `usergroups.list`: the workspace's groups: is ours there, is it turned
//!   off, what is it called now;
//! - `users.info`: a connected account: still a full member?
//! - `users.lookupByEmail`: anybody else, by their OneUptime email;
//! - `usergroups.users.list`: who the group holds now;
//! - `usergroups.users.update`: the people on call, when they differ;
//! - `usergroups.disable` / `usergroups.enable`: nobody on call: Slack
//!   cannot hold an empty user group, so it is turned off until somebody is
//!   on call, and turned back on then;
//! - `usergroups.create`: a new group, from the schedule's Connect form.
//!
//! They need the bot scopes `usergroups:read` and `usergroups:write`
//! (`users:read` and `users:read.email` for the people), all of which the
//! app asks for already. Each call is made once: a refusal becomes a
//! [`UserGroupError`] whose problem the schedule's card puts in plain words,
//! and a rate limit puts the group's next look where Slack asked.

use ou_runtime::job_places::WaitsOutside;
use std::collections::HashSet;
use std::fmt;

use reqwest::Client;
use serde_json::{Map, Value};

use super::{
    LeftOut, LeftOutReason, Member, Person, Problem, ProviderResult, SyncCache, SyncState, Target,
    UserGroupError,
};

/// A Slack user group, as `usergroups.list` tells it (`SlackUserGroupInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackUserGroupInfo {
    /// Its id (`S0604QSJC`).
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its handle, without the `@`.
    pub handle: String,
    /// How many people it holds; none when Slack did not say.
    pub user_count: Option<i64>,
    /// Turned off (`date_delete`): its handle cannot be mentioned.
    pub is_turned_off: bool,
}

/// A Slack account, as `users.info` and `users.lookupByEmail` tell it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SlackAccount {
    id: String,
    is_deactivated: bool,
    is_guest: bool,
    is_bot: bool,
}

/// Who somebody on call is in Slack, or why they cannot be in the group.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PersonLookup {
    Found(String),
    LeftOut(LeftOutReason),
}

/// Slack's error codes that mean user groups need a paid plan.
const PAID_PLAN_ERRORS: &[&str] = &["plan_upgrade_required", "paid_teams_only", "paid_only"];

/// That the app was installed before it asked for the scopes.
const MISSING_SCOPE_ERRORS: &[&str] = &["missing_scope", "not_allowed_token_type"];

/// That only owners and admins may change user groups.
const ADMINS_ONLY_ERRORS: &[&str] = &["permission_denied", "no_permission"];

/// That the project's token is no longer taken.
const NOT_CONNECTED_ERRORS: &[&str] = &[
    "invalid_auth",
    "not_authed",
    "account_inactive",
    "token_revoked",
    "token_expired",
    "team_access_not_granted",
];

/// That the group is gone.
const GONE_ERRORS: &[&str] = &[
    "no_such_subteam",
    "subteam_not_found",
    "usergroup_not_found",
    "invalid_usergroup",
];

/// That Slack did not answer, or asked to slow down.
const UNAVAILABLE_ERRORS: &[&str] = &[
    "ratelimited",
    "rate_limited",
    "service_unavailable",
    "internal_error",
    "fatal_error",
    "request_timeout",
    "team_added_to_org",
    "org_login_required",
];

/// What a new group says about itself in Slack (`SLACK_USER_GROUP_DESCRIPTION`).
pub fn slack_user_group_description(product_name: &str) -> String {
    format!("Whoever is on call right now. {product_name} keeps this group up to date.")
}

/// What one of Slack's error codes means for the card
/// (`SlackUserGroups.getProblem`); codes not listed are `Refused`.
pub fn problem_of(error_code: &str) -> Problem {
    let is = |codes: &[&str]| codes.contains(&error_code);
    if is(PAID_PLAN_ERRORS) {
        Problem::PaidPlanNeeded
    } else if is(MISSING_SCOPE_ERRORS) {
        Problem::MissingScope
    } else if is(ADMINS_ONLY_ERRORS) {
        Problem::AdminsOnly
    } else if is(NOT_CONNECTED_ERRORS) {
        Problem::NotConnected
    } else if is(GONE_ERRORS) {
        Problem::Gone
    } else if is(UNAVAILABLE_ERRORS) {
        Problem::Unavailable
    } else {
        Problem::Refused
    }
}

/// Slack's Web API, for user groups.
#[derive(Clone)]
pub struct SlackUserGroups {
    http: Client,
    api_base_url: String,
}

impl fmt::Debug for SlackUserGroups {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackUserGroups")
            .field("api_base_url", &self.api_base_url)
            .finish_non_exhaustive()
    }
}

impl SlackUserGroups {
    /// Slack's Web API at `api_base_url` (`https://slack.com/api`), asked
    /// through `http`.
    pub fn new(http: Client, api_base_url: impl Into<String>) -> Self {
        Self {
            http,
            api_base_url: api_base_url.into(),
        }
    }

    /// The Slack Web API base URL used for requests.
    pub fn api_base_url(&self) -> &str {
        &self.api_base_url
    }

    /// One Web API call: its answer when Slack says ok, a [`UserGroupError`]
    /// otherwise - with how long Slack asked to wait when it limited the rate
    /// (`SlackUserGroups.call`). The body is form-encoded, as Node sends it.
    async fn call(
        &self,
        auth_token: &str,
        method: &str,
        body: &[(&str, String)],
    ) -> Result<Map<String, Value>, UserGroupError> {
        let url = format!("{}/{method}", self.api_base_url.trim_end_matches('/'));
        let response = match self
            .http
            .post(&url)
            .bearer_auth(auth_token)
            .form(body)
            .send()
            .outside()
            .await
        {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(method, error = %err, "Slack did not answer.");
                return Err(UserGroupError::with_detail(Problem::Unavailable, method));
            }
        };
        let status = response.status();
        let retry_after = super::retry_after_seconds(response.headers());
        let body: Map<String, Value> = match response.json::<Value>().await {
            Ok(Value::Object(body)) => body,
            _ => Map::new(),
        };
        let error_code = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !status.is_success() {
            if status.as_u16() == 429 || status.is_server_error() {
                return Err(UserGroupError::with_detail(Problem::Unavailable, method)
                    .retry_after(retry_after));
            }
            let problem = if error_code.is_empty() {
                Problem::Refused
            } else {
                problem_of(&error_code)
            };
            let detail = if error_code.is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                error_code
            };
            return Err(UserGroupError::with_detail(problem, detail).retry_after(retry_after));
        }
        if body.get("ok") != Some(&Value::Bool(true)) {
            let detail = if error_code.is_empty() {
                "unknown_error".to_string()
            } else {
                error_code.clone()
            };
            return Err(UserGroupError::with_detail(problem_of(&error_code), detail)
                .retry_after(retry_after));
        }
        Ok(body)
    }

    /// `team_id`, when the call names a workspace.
    fn with_team(
        mut body: Vec<(&'static str, String)>,
        team_id: &str,
    ) -> Vec<(&'static str, String)> {
        if !team_id.is_empty() {
            body.push(("team_id", team_id.to_string()));
        }
        body
    }

    /// The workspace's user groups, turned off ones too (`SlackUserGroups.list`).
    pub async fn list(
        &self,
        auth_token: &str,
        team_id: &str,
    ) -> Result<Vec<SlackUserGroupInfo>, UserGroupError> {
        let body = Self::with_team(
            vec![
                ("include_disabled", "true".to_string()),
                ("include_count", "true".to_string()),
            ],
            team_id,
        );
        let answer = self.call(auth_token, "usergroups.list", &body).await?;
        Ok(answer
            .get("usergroups")
            .and_then(Value::as_array)
            .map(|groups| groups.iter().filter_map(read_user_group).collect())
            .unwrap_or_default())
    }

    /// A new user group, empty: its members are the next sync's
    /// (`SlackUserGroups.create`).
    pub async fn create(
        &self,
        auth_token: &str,
        team_id: &str,
        name: &str,
        handle: &str,
        description: &str,
    ) -> Result<SlackUserGroupInfo, UserGroupError> {
        let body = Self::with_team(
            vec![
                ("name", name.to_string()),
                ("handle", handle.to_string()),
                ("description", description.to_string()),
                ("include_count", "true".to_string()),
            ],
            team_id,
        );
        let answer = self.call(auth_token, "usergroups.create", &body).await?;
        read_user_group(answer.get("usergroup").unwrap_or(&Value::Null))
            .ok_or_else(|| UserGroupError::with_detail(Problem::Refused, "no_usergroup_returned"))
    }

    /// Who a group holds now (`SlackUserGroups.getMemberIds`).
    pub async fn member_ids(
        &self,
        auth_token: &str,
        team_id: &str,
        group_id: &str,
    ) -> Result<Vec<String>, UserGroupError> {
        let body = Self::with_team(
            vec![
                ("usergroup", group_id.to_string()),
                ("include_disabled", "true".to_string()),
            ],
            team_id,
        );
        let answer = self
            .call(auth_token, "usergroups.users.list", &body)
            .await?;
        Ok(answer
            .get("users")
            .and_then(Value::as_array)
            .map(|users| {
                users
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|user| !user.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Makes a group hold exactly these people - one at least: Slack's rule
    /// (`SlackUserGroups.setMembers`).
    pub async fn set_members(
        &self,
        auth_token: &str,
        team_id: &str,
        group_id: &str,
        user_ids: &[String],
    ) -> Result<Option<SlackUserGroupInfo>, UserGroupError> {
        let body = Self::with_team(
            vec![
                ("usergroup", group_id.to_string()),
                ("users", user_ids.join(",")),
                ("include_count", "true".to_string()),
            ],
            team_id,
        );
        let answer = self
            .call(auth_token, "usergroups.users.update", &body)
            .await?;
        Ok(read_user_group(
            answer.get("usergroup").unwrap_or(&Value::Null),
        ))
    }

    /// Turns a group off: nobody can mention it, and it keeps its members
    /// (`SlackUserGroups.turnOff`).
    pub async fn turn_off(
        &self,
        auth_token: &str,
        team_id: &str,
        group_id: &str,
    ) -> Result<(), UserGroupError> {
        let body = Self::with_team(vec![("usergroup", group_id.to_string())], team_id);
        self.call(auth_token, "usergroups.disable", &body)
            .await
            .map(|_| ())
    }

    /// Turns a group back on (`SlackUserGroups.turnOn`).
    pub async fn turn_on(
        &self,
        auth_token: &str,
        team_id: &str,
        group_id: &str,
    ) -> Result<(), UserGroupError> {
        let body = Self::with_team(vec![("usergroup", group_id.to_string())], team_id);
        self.call(auth_token, "usergroups.enable", &body)
            .await
            .map(|_| ())
    }

    /// A Slack account by its id or its email; none when Slack knows none
    /// (`SlackUserGroups.readAccount`).
    async fn read_account(
        &self,
        auth_token: &str,
        method: &str,
        body: &[(&str, String)],
        not_found_errors: &[&str],
    ) -> Result<Option<SlackAccount>, UserGroupError> {
        let answer = match self.call(auth_token, method, body).await {
            Ok(answer) => answer,
            Err(err)
                if err
                    .detail
                    .as_deref()
                    .is_some_and(|detail| not_found_errors.contains(&detail)) =>
            {
                return Ok(None)
            }
            Err(err) => return Err(err),
        };
        let Some(user) = answer.get("user").and_then(Value::as_object) else {
            return Ok(None);
        };
        let Some(id) = user
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        let is_true = |key: &str| user.get(key) == Some(&Value::Bool(true));
        Ok(Some(SlackAccount {
            id: id.to_string(),
            is_deactivated: is_true("deleted"),
            is_guest: is_true("is_restricted") || is_true("is_ultra_restricted"),
            is_bot: is_true("is_bot") || is_true("is_app_user"),
        }))
    }

    /// Who somebody on call is in Slack (`SlackUserGroups.findPerson`): the
    /// account they connected to OneUptime when it is still a member of the
    /// workspace, or else the one with their OneUptime email address. A
    /// guest or a deactivated account cannot be in a user group, and says why.
    async fn find_person(
        &self,
        auth_token: &str,
        person: &Person,
    ) -> Result<PersonLookup, UserGroupError> {
        let mut seen: Option<SlackAccount> = None;
        if let Some(connected) = person
            .connected_workspace_user_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            seen = self
                .read_account(
                    auth_token,
                    "users.info",
                    &[("user", connected.to_string())],
                    &["user_not_found", "users_not_found"],
                )
                .await?;
        }
        if seen.as_ref().is_none_or(|account| account.is_deactivated) && !person.email.is_empty() {
            // An app installed before it asked for users:read.email cannot
            // look people up by email: they are found by a connected account only.
            let by_email = self
                .read_account(
                    auth_token,
                    "users.lookupByEmail",
                    &[("email", person.email.clone())],
                    &["users_not_found", "user_not_found", "missing_scope"],
                )
                .await?;
            if let Some(by_email) = by_email {
                if seen.is_none() || !by_email.is_deactivated {
                    seen = Some(by_email);
                }
            }
        }
        Ok(match seen {
            None => PersonLookup::LeftOut(LeftOutReason::NotFound),
            Some(account) if account.is_bot => PersonLookup::LeftOut(LeftOutReason::NotFound),
            Some(account) if account.is_deactivated => {
                PersonLookup::LeftOut(LeftOutReason::Deactivated)
            }
            Some(account) if account.is_guest => PersonLookup::LeftOut(LeftOutReason::Guest),
            Some(account) => PersonLookup::Found(account.id),
        })
    }

    /// KEEPING ONE GROUP IN STEP (`SlackUserGroups.sync`).
    ///
    /// The group must still be in the workspace. The people on call are
    /// found in Slack; whoever is not, is left out with the reason. Then:
    ///
    /// - nobody to put in it: it is turned off (Slack cannot hold an empty
    ///   user group) - unless it is off already;
    /// - somebody: a group OneUptime turned off is turned back on, and its
    ///   members are set when they are not exactly those people. A group
    ///   somebody else turned off keeps its members up to date but stays
    ///   off, and says so.
    pub async fn sync(
        &self,
        target: &Target,
        people: &[Person],
        previous: Option<&SyncState>,
        cache: &mut SyncCache,
    ) -> Result<ProviderResult, UserGroupError> {
        // The workspace the group is in: for Slack installed for a whole
        // Enterprise organization, the one the group was picked in;
        // otherwise the project's own workspace.
        let team_id = target
            .workspace_team_id
            .clone()
            .filter(|team| !team.is_empty())
            .unwrap_or_else(|| target.workspace_project_id.clone());
        if !cache.slack_groups.contains_key(&team_id) {
            let groups = self.list(&target.auth_token, &team_id).await?;
            cache.slack_groups.insert(team_id.clone(), groups);
        }
        let Some(group) = cache
            .slack_groups
            .get(&team_id)
            .and_then(|groups| {
                groups
                    .iter()
                    .find(|group| group.id == target.workspace_group_id)
            })
            .cloned()
        else {
            return Err(UserGroupError::new(Problem::Gone));
        };

        let mut members: Vec<Member> = Vec::new();
        let mut left_out: Vec<LeftOut> = Vec::new();
        for person in people {
            match self.find_person(&target.auth_token, person).await? {
                PersonLookup::LeftOut(reason) => left_out.push(LeftOut {
                    user_id: person.user_id.clone(),
                    reason,
                }),
                PersonLookup::Found(workspace_user_id) => {
                    if !members
                        .iter()
                        .any(|member| member.workspace_user_id == workspace_user_id)
                    {
                        members.push(Member {
                            user_id: person.user_id.clone(),
                            workspace_user_id,
                        });
                    }
                }
            }
        }

        let named = |result: ProviderResult| ProviderResult {
            name: Some(group.name.clone()),
            handle: Some(Some(group.handle.clone()).filter(|handle| !handle.is_empty())),
            ..result
        };
        let was_turned_off_by_oneuptime = previous.is_some_and(|state| state.is_turned_off);

        // Nobody to put in it.
        if members.is_empty() {
            if !group.is_turned_off {
                self.turn_off(&target.auth_token, &team_id, &group.id)
                    .await?;
                Self::remember(cache, &team_id, &group.id, |cached| {
                    cached.is_turned_off = true;
                });
                return Ok(named(ProviderResult {
                    left_out,
                    is_turned_off: true,
                    ..ProviderResult::default()
                }));
            }
            // Off already: by OneUptime, or by somebody - either way, nobody to reach.
            return Ok(named(ProviderResult {
                left_out,
                is_turned_off: was_turned_off_by_oneuptime,
                ..ProviderResult::default()
            }));
        }

        let mut is_off = group.is_turned_off;
        if is_off && was_turned_off_by_oneuptime {
            self.turn_on(&target.auth_token, &team_id, &group.id)
                .await?;
            Self::remember(cache, &team_id, &group.id, |cached| {
                cached.is_turned_off = false;
            });
            is_off = false;
        }

        let wanted: Vec<String> = members
            .iter()
            .map(|member| member.workspace_user_id.clone())
            .collect();
        let current = self
            .member_ids(&target.auth_token, &team_id, &group.id)
            .await?;
        if !is_same_set(&current, &wanted) {
            if let Some(updated) = self
                .set_members(&target.auth_token, &team_id, &group.id, &wanted)
                .await?
            {
                is_off = updated.is_turned_off;
                Self::remember(cache, &team_id, &group.id, |cached| {
                    cached.is_turned_off = updated.is_turned_off;
                    cached.user_count = updated.user_count;
                });
            }
        }

        Ok(named(ProviderResult {
            members,
            left_out,
            is_turned_off: false,
            problem: is_off.then_some(Problem::TurnedOffInWorkspace),
            ..ProviderResult::default()
        }))
    }

    /// What the round's copy of the workspace's groups now says of one.
    fn remember(
        cache: &mut SyncCache,
        team_id: &str,
        group_id: &str,
        change: impl FnOnce(&mut SlackUserGroupInfo),
    ) {
        if let Some(cached) = cache
            .slack_groups
            .get_mut(team_id)
            .and_then(|groups| groups.iter_mut().find(|group| group.id == group_id))
        {
            change(cached);
        }
    }
}

/// A user group from Slack's answer; none for anything that is not one
/// (`SlackUserGroups.readUserGroup`).
pub fn read_user_group(value: &Value) -> Option<SlackUserGroupInfo> {
    let group = value.as_object()?;
    let id = group
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let text = |key: &str| {
        group
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let user_count = match group.get("user_count") {
        Some(Value::Number(count)) => count
            .as_i64()
            .or_else(|| count.as_f64().map(|count| count as i64)),
        Some(Value::String(count)) if !count.trim().is_empty() => Some(
            count
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|count| count.is_finite())
                .map_or(0, |count| count as i64),
        ),
        _ => None,
    };
    let is_turned_off = match group.get("date_delete") {
        Some(Value::Number(at)) => at.as_f64().is_some_and(|at| at > 0.0),
        Some(Value::String(at)) => at.trim().parse::<f64>().is_ok_and(|at| at > 0.0),
        _ => false,
    };
    Some(SlackUserGroupInfo {
        id: id.to_string(),
        name: text("name"),
        handle: text("handle"),
        user_count,
        is_turned_off,
    })
}

/// Whether two lists hold the same people (`SlackUserGroups.isSameSet`).
fn is_same_set(a: &[String], b: &[String]) -> bool {
    let left: HashSet<&String> = a.iter().collect();
    let right: HashSet<&String> = b.iter().collect();
    left == right
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::{Json, Router};
    use serde_json::json;
    use tokio::net::TcpListener;

    #[test]
    fn slacks_error_codes_are_put_in_the_cards_words() {
        assert_eq!(problem_of("plan_upgrade_required"), Problem::PaidPlanNeeded);
        assert_eq!(problem_of("missing_scope"), Problem::MissingScope);
        assert_eq!(problem_of("permission_denied"), Problem::AdminsOnly);
        assert_eq!(problem_of("token_revoked"), Problem::NotConnected);
        assert_eq!(problem_of("no_such_subteam"), Problem::Gone);
        assert_eq!(problem_of("ratelimited"), Problem::Unavailable);
        assert_eq!(problem_of("subteam_max_users_exceeded"), Problem::Refused);
        assert_eq!(problem_of(""), Problem::Refused);
    }

    #[test]
    fn a_user_group_is_read_from_slacks_answer() {
        assert_eq!(
            read_user_group(&json!({
                "id": "S1", "name": "Payments on-call", "handle": "payments-oncall",
                "user_count": "3", "date_delete": 0
            })),
            Some(SlackUserGroupInfo {
                id: "S1".into(),
                name: "Payments on-call".into(),
                handle: "payments-oncall".into(),
                user_count: Some(3),
                is_turned_off: false,
            })
        );
        let off = read_user_group(&json!({ "id": "S2", "date_delete": "1760400000" }));
        assert_eq!(off.as_ref().map(|group| group.is_turned_off), Some(true));
        assert_eq!(off.and_then(|group| group.user_count), None);
        assert_eq!(read_user_group(&json!({ "id": "" })), None);
        assert_eq!(read_user_group(&json!("S1")), None);
        assert_eq!(
            read_user_group(&json!({ "id": "S3", "user_count": "many" }))
                .and_then(|group| group.user_count),
            Some(0)
        );
    }

    #[test]
    fn two_lists_of_the_same_people_are_the_same_set() {
        let a = vec!["U1".to_string(), "U2".to_string()];
        let b = vec!["U2".to_string(), "U1".to_string(), "U1".to_string()];
        assert!(is_same_set(&a, &b));
        assert!(!is_same_set(&a, &["U1".to_string()]));
        assert_eq!(
            slack_user_group_description("Acme Status"),
            "Whoever is on call right now. Acme Status keeps this group up to date."
        );
    }

    #[tokio::test]
    async fn slack_http_4xx_and_read_account_error_paths_map_cleanly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/{method}",
            any(|Path(method): Path<String>| async move {
                match method.as_str() {
                    "err.with.code" => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "ok": false, "error": "invalid_auth" })),
                    ),
                    "err.no.code" => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false }))),
                    "err.ok.unknown" => (StatusCode::OK, Json(json!({ "ok": false }))),
                    "users.info" => (
                        StatusCode::OK,
                        Json(json!({ "ok": false, "error": "user_not_found" })),
                    ),
                    "users.lookupByEmail" => {
                        (StatusCode::OK, Json(json!({ "ok": true, "user": {} })))
                    }
                    "users.fail" => (
                        StatusCode::OK,
                        Json(json!({ "ok": false, "error": "invalid_auth" })),
                    ),
                    _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let slack = SlackUserGroups::new(
            ou_http_kit::trusting_process_roots(Client::builder()).build()?,
            base,
        );
        let e1 = slack.call("tok", "err.with.code", &[]).await;
        assert_eq!(
            e1.as_ref().err().map(|e| e.problem),
            Some(Problem::NotConnected)
        );
        let e2 = slack.call("tok", "err.no.code", &[]).await;
        assert_eq!(e2.as_ref().err().map(|e| e.problem), Some(Problem::Refused));
        assert_eq!(
            e2.as_ref().err().and_then(|e| e.detail.as_deref()),
            Some("HTTP 400")
        );
        let e3 = slack.call("tok", "err.ok.unknown", &[]).await;
        assert_eq!(
            e3.as_ref().err().and_then(|e| e.detail.as_deref()),
            Some("unknown_error")
        );

        assert_eq!(
            slack
                .read_account("tok", "users.info", &[], &["user_not_found"])
                .await?,
            None
        );
        assert_eq!(
            slack
                .read_account("tok", "users.lookupByEmail", &[], &["users_not_found"])
                .await?,
            None
        );
        assert!(slack
            .read_account("tok", "users.fail", &[], &["user_not_found"])
            .await
            .is_err());

        // Display impl for UserGroupError (with_detail and without detail)
        assert_eq!(
            format!("{}", UserGroupError::with_detail(Problem::Refused, "bad")),
            "Refused: bad"
        );
        assert_eq!(format!("{}", UserGroupError::new(Problem::Gone)), "Gone");

        // Sync with a guest user (is_restricted: true) -> PersonLookup::LeftOut(LeftOutReason::Guest)
        let guest_app = Router::new().route(
            "/{method}",
            any(|Path(method): Path<String>| async move {
                match method.as_str() {
                    "users.info" => (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "user": { "id": "U_GUEST", "is_restricted": true }
                        })),
                    ),
                    "usergroups.list" => (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "usergroups": [{ "id": "S1", "name": "OnCall", "handle": "oncall", "date_delete": 0 }]
                        })),
                    ),
                    "usergroups.disable" => (StatusCode::OK, Json(json!({ "ok": true }))),
                    _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                }
            }),
        );
        let gl = TcpListener::bind("127.0.0.1:0").await?;
        let gbase = format!("http://{}", gl.local_addr()?);
        let gsrv = tokio::spawn(async move {
            let _ = axum::serve(gl, guest_app).await;
        });
        let gslack = SlackUserGroups::new(
            ou_http_kit::trusting_process_roots(Client::builder()).build()?,
            gbase,
        );
        let target = Target {
            project_id: "p1".to_owned(),
            auth_token: "tok".to_owned(),
            workspace_project_id: "T1".to_owned(),
            workspace_group_id: "S1".to_owned(),
            workspace_team_id: None,
            name: "OnCall".to_owned(),
        };
        let people = vec![Person {
            user_id: "u-guest".to_owned(),
            email: "guest@example.test".to_owned(),
            connected_workspace_user_id: Some("U_GUEST".to_owned()),
        }];
        let mut cache = SyncCache::default();
        let res = gslack.sync(&target, &people, None, &mut cache).await?;
        assert!(res.is_turned_off);
        assert_eq!(res.left_out.len(), 1);
        assert_eq!(res.left_out[0].reason, LeftOutReason::Guest);
        gsrv.abort();

        srv.abort();
        Ok(())
    }
}

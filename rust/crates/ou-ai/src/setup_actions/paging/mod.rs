//! `set_up_paging` and `add_to_on_call_policy` (Node's `SetupTools`, #6829, #7244, #10041, #10411,
//! #10412): create a project's first on-call policy with catch-all incident & alert rules (plus
//! optional escalation level and repeat policy), or add people and teams to an existing policy's
//! level or as a new level.

mod add_to_policy;
mod set_up_paging;
#[cfg(test)]
mod tests;

pub use add_to_policy::*;
pub use set_up_paging::*;

use ou_db_pg::{find_table, CreateBy, DbError, PlanType, UpdateBy};
use ou_i18n::{to_supported_language, ServerTranslator};
use ou_notifications::paging_methods::Reach;
use serde_json::{json, Map, Value};
use tracing::warn;
use uuid::Uuid;

use super::invite::{read_invite_emails, INVITE_PEOPLE};
use super::reads::{
    is_valid_email, read_as_person, read_as_person_with_select, read_member_users, row_flag,
    row_id, LIMIT_PER_PROJECT,
};
use super::slo::read_names;
use super::words::{list, plain_name, text, PluralTemplate, Sentence};
use super::{arg_optional_number, arg_string_array, PlannedCall, SetupActionContext};
use crate::incidents_tool_reads::installed_incidents_tool_reader;

/// The `set_up_paging` tool's name (`SET_UP_PAGING_TOOL_NAME`).
pub const SET_UP_PAGING: &str = "set_up_paging";

/// The `add_to_on_call_policy` tool's name (`ADD_TO_ON_CALL_POLICY_TOOL_NAME`).
pub const ADD_TO_ON_CALL_POLICY: &str = "add_to_on_call_policy";

/// Where `set_up_paging` runs in a plan (`SETUP_PLAN_ORDER.paging`).
pub(super) const SET_UP_PAGING_PLAN_ORDER: u32 = 10;

/// Where `add_to_on_call_policy` runs in a plan (`SETUP_PLAN_ORDER.onCallPolicyPeople`).
pub(super) const ADD_TO_POLICY_PLAN_ORDER: u32 = 12;

/// Default name of a project's first on-call policy (`GUIDED_SETUP_POLICY_NAME`).
pub(super) const GUIDED_SETUP_POLICY_NAME: &str = "Default on-call policy";

/// Default escalation rule wait in minutes (`DEFAULT_ESCALATE_AFTER_IN_MINUTES`).
pub(super) const DEFAULT_ESCALATE_AFTER_IN_MINUTES: i64 = 30;

/// Maximum escalation rule wait in minutes (`MAX_LEVEL_WAIT_IN_MINUTES`: 24h).
pub(super) const MAX_LEVEL_WAIT_IN_MINUTES: i64 = 24 * 60;

/// Maximum repeat count (`MAX_POLICY_REPEAT_TIMES`).
pub(super) const MAX_POLICY_REPEAT_TIMES: i64 = 10;

/// Free plan's escalation rule limit per policy (`ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN`).
pub(super) const ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN: usize = 1;

/// Free plan escalation rule limit refusal (`FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE`).
pub(super) const FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE: &str =
    "You can only create one escalation rule in free plan.";

/// Unique index preventing duplicate user rows on an escalation rule (`ESCALATION_RULE_USER_INDEX`).
pub(super) const ESCALATION_RULE_USER_INDEX: &str =
    "IDX_OnCallDutyPolicyEscalationRuleUser_rule_user";

/// Unique index preventing duplicate team rows on an escalation rule (`ESCALATION_RULE_TEAM_INDEX`).
pub(super) const ESCALATION_RULE_TEAM_INDEX: &str =
    "IDX_OnCallDutyPolicyEscalationRuleTeam_rule_team";

pub(super) const SET_UP_PAGING_DESCRIPTION: &str = "Set up who is paged in a project that pages nobody yet, as the website and on-call guided setups do: the project's first on-call policy, 'Default on-call policy', paging the person ('you', unless includeMe is false) and any members (alsoPage) and teams (teams) named, with the two catch-all on-call rules that page it for every new incident and alert. What if nobody acknowledges: escalateTo and escalateToTeams page someone else after afterMinutes ('page Ana if I don't answer in 5 minutes'), and repeatTimes starts the policy over that many more times. Use it with set_up_website_monitoring, in the same answer, when the person asks to be paged, texted or called. A project that already has on-call policies or rules keeps them: query_on_call_policies first, and do not propose it there (add_to_on_call_policy adds people to one of its policies). Pass reachMeBy with how the person asked to be reached ('text me' is sms): the card then says what is missing, since a phone number or the app is added and verified by the person, never by you; to set the order pages reach them ('text me, then call me after 5 minutes'), propose set_how_to_reach_me too. It always shows the person an approval card, in every mode.";

pub(super) const ADD_TO_POLICY_DESCRIPTION: &str = "Add people and teams to an on-call policy the project has, as the guided on-call setup's 'Who else is on call?' does: to a level it has (level 1, the first, by default), or as a new level after its last one, paged when nobody acknowledges within afterMinutes ('page Ana if I don't answer in 5 minutes'). Use it where set_up_paging is not proposed because the project pages people already: query_on_call_policies first, and name the policy by its name. Name people by the name or email the project knows them by; someone invited to the project who has not joined yet, or whom invite_people invites in the same answer, by the address they are invited at: they are paged once they join. It always shows the person an approval card, in every mode.";

pub(super) const CREATE_POLICY_TITLE: &str = "Create on-call policy {{policy}}";
pub(super) const ADD_TO_POLICY_TITLE: &str = "Add to on-call policy {{policy}}";
pub(super) const ADD_TO_POLICY_UNNAMED_TITLE: &str = "Add to an on-call policy";

pub(super) const TEAM_SENTENCE: &str = "the {{name}} team";
pub(super) const PAGES_YOU_LINE: &str = "Pages you for every new incident and alert.";
pub(super) const PAGES_YOU_AND_OTHERS_LINE: &str =
    "Pages you and {{others}} for every new incident and alert.";
pub(super) const PAGES_OTHERS_LINE: &str = "Pages {{responders}} for every new incident and alert.";
pub(super) const CARD_PAGES_YOU: &str = "Pages you for every new incident and alert";
pub(super) const CARD_PAGES_YOU_AND_OTHERS: &str =
    "Pages you and {{others}} for every new incident and alert";
pub(super) const CARD_PAGES_OTHERS: &str = "Pages {{responders}} for every new incident and alert";

pub(super) const RESPONDERS_NOT_FOUND_LINE: &str = "Not in this project, so not paged: {{names}}.";
pub(super) const INVITED_IN_PLAN_LINE: &str =
    "Invited in this plan, and paged once they join: {{names}}.";
pub(super) const INVITED_EARLIER_LINE: &str = "Invited, and paged once they join: {{names}}.";

pub(super) const NO_VERIFIED_PHONE_FOR_SMS: &str = "You have no verified phone number for texts yet. Add one in Notification Methods, and pages reach you by SMS too.";
pub(super) const NO_VERIFIED_PHONE_FOR_CALLS: &str = "You have no verified phone number for calls yet. Add one in Notification Methods, and pages can call you too.";
pub(super) const NO_MOBILE_APP: &str = "The mobile app is not set up for you yet. Set it up from Notification Methods to get push notifications.";
pub(super) const NO_PUSH_DEVICE_WITHOUT_APP: &str = "Push notifications are not set up for you yet. Register this browser in Notification Methods to get them.";
pub(super) const NOTHING_REACHES_YOU: &str =
    "Nothing reaches you yet. Add a notification method in Notification Methods.";

pub(super) const ESCALATES_AFTER_LINE: PluralTemplate = PluralTemplate {
    one: "If no one acknowledges within {{count}} minute, it pages {{responders}}.",
    other: "If no one acknowledges within {{count}} minutes, it pages {{responders}}.",
};
pub(super) const EACH_ROUND_WAITS_LINE: PluralTemplate = PluralTemplate {
    one: "Each round waits {{count}} minute for someone to acknowledge.",
    other: "Each round waits {{count}} minutes for someone to acknowledge.",
};
pub(super) const POLICY_STARTS_OVER_LINE: PluralTemplate = PluralTemplate {
    one: "If no one acknowledges, the policy starts over, up to {{count}} more time.",
    other: "If no one acknowledges, the policy starts over, up to {{count}} more times.",
};

pub(super) const CARD_PAGES_NEXT_AFTER: PluralTemplate = PluralTemplate {
    one: "Then pages {{responders}} after {{count}} minute",
    other: "Then pages {{responders}} after {{count}} minutes",
};
pub(super) const CARD_STARTS_OVER_UP_TO: PluralTemplate = PluralTemplate {
    one: "Starts over up to {{count}} more time",
    other: "Starts over up to {{count}} more times",
};

pub(super) const ADDS_TO_ESCALATION_RULE_LINE: &str =
    "Adds {{responders}} to escalation rule {{rule}}.";
pub(super) const ALREADY_PAGED_THERE_LINE: &str = "Already paged there: {{names}}.";
pub(super) const CARD_ADDED_TO_ESCALATION_RULE: &str =
    "Added {{responders}} to escalation rule {{rule}}";

pub(super) const CITATION_CREATED_POLICY: &str = "Created on-call policy \"{{name}}\"";
pub(super) const CITATION_ADDED_TO_POLICY: &str = "Added to on-call policy \"{{name}}\"";

pub(super) const NOBODY_TO_PAGE: &str = "Nothing proposed: nobody named is a member or a team of this project, so the policy would page nobody. Ask the person who to page, by the name the project knows them by (query_teams lists members), and propose it again.";
pub(super) const NO_POLICY_TO_ADD_TO: &str = "Nothing proposed: this project has no on-call policy in service to add people to. Propose set_up_paging to make its first, instead.";

pub(super) const PAGING_PREPARED_ARGUMENTS: &[&str] = &[
    "includeMe",
    "alsoPage",
    "teams",
    "reachMeBy",
    "userIds",
    "teamIds",
    "otherPeople",
    "pagedTeams",
    "invitedEmails",
    "escalateTo",
    "escalateToTeams",
    "afterMinutes",
    "repeatTimes",
    "escalateUserIds",
    "escalateTeamIds",
    "escalatePeople",
    "escalateTeamNames",
    "escalateInvitedEmails",
];

pub(super) const ADD_TO_POLICY_DESCRIBED_ARGUMENTS: &[&str] = &[
    "alsoPage",
    "teams",
    "includeMe",
    "level",
    "afterMinutes",
    "ruleId",
    "ruleName",
    "previousRuleId",
    "userIds",
    "teamIds",
    "people",
    "teamNames",
    "invitedEmails",
    "alreadyPaged",
    "notFound",
];

/// How a person asks to be reached in `set_up_paging.reachMeBy` (`SetupReachMethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SetupReachMethod {
    Sms,
    Call,
    Push,
    Email,
}

impl SetupReachMethod {
    pub(super) fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "sms" => Some(Self::Sms),
            "call" => Some(Self::Call),
            "push" => Some(Self::Push),
            "email" => Some(Self::Email),
            _ => None,
        }
    }
}

pub(super) fn read_reach_methods(args: &Map<String, Value>) -> Vec<SetupReachMethod> {
    let mut out = Vec::new();
    for raw in arg_string_array(args, "reachMeBy").unwrap_or_default() {
        if let Some(method) = SetupReachMethod::parse(&raw) {
            if !out.contains(&method) {
                out.push(method);
            }
        }
    }
    out
}

/// Counts of active policies and rules running active policies (`PagingCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PagingCounts {
    pub(super) policy_count: usize,
    pub(super) incident_rule_count: usize,
    pub(super) alert_rule_count: usize,
}

pub(super) fn pages_people_already(counts: PagingCounts) -> bool {
    counts.policy_count > 0 || counts.incident_rule_count > 0 || counts.alert_rule_count > 0
}

pub(super) fn project_pages_already(counts: PagingCounts) -> String {
    let rule_count = counts.incident_rule_count + counts.alert_rule_count;
    format!(
        "Nothing proposed: this project already pages people through its on-call policies and on-call rules ({} on-call {}, {} on-call {}), so they decide who is paged, and a second policy that pages for every incident would page twice. Say so in one sentence. Once a monitor exists, who_is_told says who it reaches. To page more people, propose {ADD_TO_ON_CALL_POLICY} on one of its policies (query_on_call_policies names them): at a level it has, or as a new level after a wait.",
        counts.policy_count,
        if counts.policy_count == 1 {
            "policy"
        } else {
            "policies"
        },
        rule_count,
        if rule_count == 1 { "rule" } else { "rules" }
    )
}

pub(super) fn rule_runs_policy_in_service(row: &Map<String, Value>) -> bool {
    row.get("onCallDutyPolicies")
        .and_then(Value::as_array)
        .is_some_and(|policies| {
            policies.iter().any(|entry| {
                let Some(obj) = entry.as_object() else {
                    return false;
                };
                let has_id = row_id(obj, "_id").is_some() || row_id(obj, "id").is_some();
                has_id && !row_flag(obj, "isArchived")
            })
        })
}

pub(super) async fn read_paging_counts(ctx: &SetupActionContext) -> Option<PagingCounts> {
    let mut policy_query = Map::new();
    policy_query.insert("isArchived".to_string(), json!(false));
    let rule_select: Map<String, Value> = serde_json::from_value(json!({
        "_id": true,
        "onCallDutyPolicies": { "_id": true, "isArchived": true }
    }))
    .unwrap_or_default();

    let (policies, inc_rules, alert_rules) = tokio::try_join!(
        read_as_person(
            ctx,
            "OnCallDutyPolicy",
            policy_query,
            &["_id"],
            None,
            LIMIT_PER_PROJECT
        ),
        read_as_person_with_select(
            ctx,
            "IncidentOnCallRule",
            Map::new(),
            rule_select.clone(),
            None,
            LIMIT_PER_PROJECT
        ),
        read_as_person_with_select(
            ctx,
            "AlertOnCallRule",
            Map::new(),
            rule_select,
            None,
            LIMIT_PER_PROJECT
        ),
    )
    .ok()?;

    Some(PagingCounts {
        policy_count: policies.len(),
        incident_rule_count: inc_rules
            .iter()
            .filter(|row| rule_runs_policy_in_service(row))
            .count(),
        alert_rule_count: alert_rules
            .iter()
            .filter(|row| rule_runs_policy_in_service(row))
            .count(),
    })
}

/// Someone invited to the project, by the user the invitation made (`InvitedPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InvitedPerson {
    pub(super) user_id: String,
    pub(super) email: String,
}

/// Who a paging call resolves to (`PagingResponders`).
#[derive(Debug, Clone, Default)]
pub(super) struct PagingResponders {
    pub(super) includes_me: bool,
    pub(super) people: Vec<(String, String)>,
    pub(super) teams: Vec<(String, String)>,
    pub(super) invited: Vec<String>,
    pub(super) invited_earlier: Vec<InvitedPerson>,
    pub(super) not_found: Vec<String>,
}

pub(super) fn emails_invited_in_plan(planned: &[PlannedCall]) -> Vec<String> {
    let mut emails = Vec::new();
    for call in planned {
        if call.name != INVITE_PEOPLE {
            continue;
        }
        for email in read_invite_emails(&call.arguments).emails {
            if !emails.iter().any(|existing| existing == &email) {
                emails.push(email);
            }
        }
    }
    emails
}

/// Resolves email addresses with a live membership/invitation in this project (`readInvitedPeople`).
pub(super) async fn read_invited_people(
    ctx: &SetupActionContext,
    emails: &[String],
    waiting_only: bool,
) -> Vec<InvitedPerson> {
    let mut wanted = Vec::new();
    for email in emails {
        let lower = email.trim().to_lowercase();
        if is_valid_email(&lower) && !wanted.iter().any(|w| w == &lower) {
            wanted.push(lower);
        }
    }
    if wanted.is_empty() {
        return Vec::new();
    }

    let mut query = Map::new();
    if waiting_only {
        query.insert("hasAcceptedInvitation".to_string(), json!(false));
    }
    let Ok(memberships) = read_as_person(
        ctx,
        "TeamMember",
        query,
        &["_id", "userId", "hasAcceptedInvitation", "inviteeEmail"],
        None,
        LIMIT_PER_PROJECT,
    )
    .await
    else {
        return Vec::new();
    };

    let accepted_member_ids: Vec<Uuid> = memberships
        .iter()
        .filter(|row| row_flag(row, "hasAcceptedInvitation"))
        .filter_map(|row| row_id(row, "_id"))
        .collect();
    let accepted_users = read_member_users(ctx, &accepted_member_ids)
        .await
        .unwrap_or_default();

    let mut people: Vec<InvitedPerson> = Vec::new();
    for email in wanted {
        let matched = memberships.iter().find(|row| {
            if row_id(row, "userId").is_none() {
                return false;
            }
            let invited_at = row
                .get("inviteeEmail")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_lowercase())
                .unwrap_or_default();
            let member_at = if row_flag(row, "hasAcceptedInvitation") {
                row_id(row, "_id")
                    .and_then(|mid| accepted_users.get(&mid))
                    .and_then(|u| u.email.as_deref())
                    .map(|s| s.trim().to_lowercase())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            invited_at == email || member_at == email
        });
        if let Some(uid) = matched.and_then(|row| row_id(row, "userId")) {
            let uid_str = uid.to_string();
            if !people.iter().any(|p| p.user_id == uid_str) {
                people.push(InvitedPerson {
                    user_id: uid_str,
                    email,
                });
            }
        }
    }
    people
}

pub(super) async fn read_invited_user_ids(
    ctx: &SetupActionContext,
    emails: &[String],
) -> Vec<String> {
    read_invited_people(ctx, emails, false)
        .await
        .into_iter()
        .map(|p| p.user_id)
        .collect()
}

/// Resolves people names/emails and team names against the project (`resolveResponders`).
pub(super) async fn resolve_responders(
    ctx: &SetupActionContext,
    people_names: &[String],
    team_names: &[String],
    includes_me: bool,
    invited_in_plan: &[String],
    me_as_person: bool,
) -> Result<PagingResponders, DbError> {
    let my_id = ctx.user_id().map(|u| u.to_string()).unwrap_or_default();
    let mut responders = PagingResponders {
        includes_me,
        ..Default::default()
    };

    if !people_names.is_empty() {
        let mut query = Map::new();
        query.insert("hasAcceptedInvitation".to_string(), json!(true));
        let members = read_as_person(
            ctx,
            "TeamMember",
            query,
            &["_id", "userId"],
            None,
            LIMIT_PER_PROJECT,
        )
        .await?;
        let member_ids: Vec<Uuid> = members.iter().filter_map(|r| row_id(r, "_id")).collect();
        let users = read_member_users(ctx, &member_ids).await?;

        let member_named = |asked: &str| -> Option<(String, String)> {
            let lower = asked.to_lowercase();
            members.iter().find_map(|row| {
                let uid = row_id(row, "userId")?.to_string();
                let mid = row_id(row, "_id")?;
                let info = users.get(&mid)?;
                let name_matches = info
                    .name
                    .as_deref()
                    .is_some_and(|n| n.trim().to_lowercase() == lower);
                let email_matches = info
                    .email
                    .as_deref()
                    .is_some_and(|e| e.trim().to_lowercase() == lower);
                if name_matches || email_matches {
                    let display = info
                        .name
                        .clone()
                        .or_else(|| info.email.clone())
                        .unwrap_or_else(|| asked.to_string());
                    Some((uid, display))
                } else {
                    None
                }
            })
        };

        let unmatched: Vec<String> = people_names
            .iter()
            .filter(|asked| member_named(asked).is_none())
            .cloned()
            .collect();
        let invited_earlier = read_invited_people(ctx, &unmatched, true).await;

        for asked in people_names {
            let lower = asked.to_lowercase();
            let member = member_named(asked);
            let earlier = invited_earlier.iter().find(|p| p.email == lower);

            if member.is_none() {
                if let Some(person) = earlier {
                    if !responders.invited.iter().any(|e| e == &lower) {
                        responders.invited.push(lower);
                        responders.invited_earlier.push(person.clone());
                    }
                    continue;
                }
                if invited_in_plan.iter().any(|e| e == &lower) {
                    if !responders.invited.iter().any(|e| e == &lower) {
                        responders.invited.push(lower);
                    }
                    continue;
                }
                responders.not_found.push(asked.clone());
                continue;
            }
            if let Some((uid, display)) = member {
                if uid == my_id && !me_as_person {
                    responders.includes_me = true;
                } else if !responders.people.iter().any(|(id, _)| id == &uid) {
                    responders.people.push((uid, display));
                }
            }
        }
    }

    if !team_names.is_empty() {
        let teams = read_as_person(
            ctx,
            "Team",
            Map::new(),
            &["_id", "name"],
            None,
            LIMIT_PER_PROJECT,
        )
        .await?;
        for asked in team_names {
            let lower = asked.to_lowercase();
            let found = teams.iter().find(|row| {
                row.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.trim().to_lowercase() == lower)
            });
            let Some(tid) = found.and_then(|row| row_id(row, "_id")) else {
                responders.not_found.push(asked.clone());
                continue;
            };
            let tid_str = tid.to_string();
            let display = found
                .and_then(|row| row.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .unwrap_or_else(|| asked.clone());
            if !responders.teams.iter().any(|(id, _)| id == &tid_str) {
                responders.teams.push((tid_str, display));
            }
        }
    }

    Ok(responders)
}

pub(super) fn describe_invited_for_person(
    invited: &[String],
    invited_earlier: &[InvitedPerson],
) -> Vec<Sentence> {
    let is_earlier = |email: &str| invited_earlier.iter().any(|person| person.email == email);
    let in_plan: Vec<&String> = invited.iter().filter(|e| !is_earlier(e)).collect();
    let earlier: Vec<&String> = invited.iter().filter(|e| is_earlier(e)).collect();
    let mut sentences = Vec::new();
    if !in_plan.is_empty() {
        sentences.push(Sentence::of(
            INVITED_IN_PLAN_LINE,
            vec![(
                "names",
                list(in_plan.iter().map(|e| plain_name(e)).collect()),
            )],
        ));
    }
    if !earlier.is_empty() {
        sentences.push(Sentence::of(
            INVITED_EARLIER_LINE,
            vec![(
                "names",
                list(earlier.iter().map(|e| plain_name(e)).collect()),
            )],
        ));
    }
    sentences
}

pub(super) fn describe_paged_for_person(
    includes_me: bool,
    people: &[String],
    teams: &[String],
    you_tpl: &'static str,
    you_and_others_tpl: &'static str,
    others_tpl: &'static str,
) -> Sentence {
    let mut others: Vec<Sentence> = people.iter().map(|p| plain_name(p)).collect();
    others.extend(
        teams
            .iter()
            .map(|t| Sentence::of(TEAM_SENTENCE, vec![("name", text(t))])),
    );
    if includes_me && others.is_empty() {
        Sentence::plain(you_tpl)
    } else if includes_me {
        Sentence::of(you_and_others_tpl, vec![("others", list(others))])
    } else {
        Sentence::of(others_tpl, vec![("responders", list(others))])
    }
}

/// Checks whether this server's `GlobalConfig.helpAndSupport` hides the mobile app offer.
pub(super) async fn is_mobile_app_offered(ctx: &SetupActionContext) -> bool {
    let setting: Option<Value> = sqlx::query_scalar(
        r#"SELECT "helpAndSupport" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
    )
    .fetch_optional(&ctx.pool)
    .await
    .ok()
    .flatten();
    let hidden = setting
        .as_ref()
        .and_then(|v| v.get("mobileApp"))
        .and_then(|v| v.get("choice"))
        .and_then(Value::as_str)
        .is_some_and(|c| c == "hidden");
    !hidden
}

/// What the caller asked to be reached by and has not set up, or that nothing reaches them, as
/// On-Call Readiness says it. Nothing when it cannot be read (`readMyReadiness`).
pub(super) async fn describe_my_missing_reach(
    ctx: &SetupActionContext,
    asked: &[SetupReachMethod],
) -> Vec<Sentence> {
    let (Some(user_id), Some(readiness)) = (ctx.user_id(), installed_incidents_tool_reader())
    else {
        return Vec::new();
    };
    match readiness.reach_of(ctx.project_id, user_id).await {
        Ok(Some(reach)) => describe_missing_reach(ctx, asked, &reach).await,
        Ok(None) => Vec::new(),
        Err(error) => {
            warn!(%error, "Could not read how pages reach the person setting up paging.");
            Vec::new()
        }
    }
}

/// What somebody whom pages reach by `reach` is told of what they `asked` for
/// (`describeReachForPerson`).
pub(super) async fn describe_missing_reach(
    ctx: &SetupActionContext,
    asked: &[SetupReachMethod],
    reach: &Reach,
) -> Vec<Sentence> {
    let is_missing = |method: SetupReachMethod, channel: &str| {
        asked.contains(&method) && !reach.verified.iter().any(|each| each == channel)
    };

    let mut sentences = Vec::new();
    if is_missing(SetupReachMethod::Sms, "SMS") {
        sentences.push(Sentence::plain(NO_VERIFIED_PHONE_FOR_SMS));
    }
    if is_missing(SetupReachMethod::Call, "Call") {
        sentences.push(Sentence::plain(NO_VERIFIED_PHONE_FOR_CALLS));
    }
    if is_missing(SetupReachMethod::Push, "Push") {
        let offered = is_mobile_app_offered(ctx).await;
        sentences.push(Sentence::plain(if offered {
            NO_MOBILE_APP
        } else {
            NO_PUSH_DEVICE_WITHOUT_APP
        }));
    }

    if sentences.is_empty() && !reach.is_reached() {
        sentences.push(Sentence::plain(NOTHING_REACHES_YOU));
    }

    sentences
}

pub(super) fn read_prepared_ids(args: &Map<String, Value>, key: &str) -> Vec<String> {
    arg_string_array(args, key)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| Uuid::parse_str(id).is_ok())
        .collect()
}

pub(super) fn read_prepared_emails(args: &Map<String, Value>, key: &str) -> Vec<String> {
    arg_string_array(args, key)
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.trim().to_lowercase())
        .filter(|e| is_valid_email(e))
        .collect()
}

pub(super) fn read_after_minutes(args: &Map<String, Value>) -> Option<i64> {
    let value = arg_optional_number(args, "afterMinutes")?;
    if !value.is_finite() {
        return None;
    }
    Some((value.round() as i64).clamp(1, MAX_LEVEL_WAIT_IN_MINUTES))
}

pub(super) fn read_repeat_times(args: &Map<String, Value>) -> i64 {
    let Some(value) = arg_optional_number(args, "repeatTimes") else {
        return 0;
    };
    if !value.is_finite() || value < 1.0 {
        return 0;
    }
    (value.round() as i64).clamp(1, MAX_POLICY_REPEAT_TIMES)
}

pub(super) fn asks_for_escalation(args: &Map<String, Value>) -> bool {
    !read_names(args, "escalateTo").is_empty() || !read_names(args, "escalateToTeams").is_empty()
}

#[derive(Debug, Clone, Default)]
pub(super) struct PreparedResponders {
    pub(super) user_ids: Vec<String>,
    pub(super) team_ids: Vec<String>,
    pub(super) other_people: Vec<String>,
    pub(super) paged_teams: Vec<String>,
    pub(super) invited_emails: Vec<String>,
}

pub(super) fn read_prepared_responders(args: &Map<String, Value>) -> PreparedResponders {
    PreparedResponders {
        user_ids: read_prepared_ids(args, "userIds"),
        team_ids: read_prepared_ids(args, "teamIds"),
        other_people: arg_string_array(args, "otherPeople").unwrap_or_default(),
        paged_teams: arg_string_array(args, "pagedTeams").unwrap_or_default(),
        invited_emails: read_prepared_emails(args, "invitedEmails"),
    }
}

#[derive(Debug, Clone)]
pub(super) struct PreparedEscalation {
    pub(super) user_ids: Vec<String>,
    pub(super) team_ids: Vec<String>,
    pub(super) people: Vec<String>,
    pub(super) teams: Vec<String>,
    pub(super) invited_emails: Vec<String>,
    pub(super) after_minutes: i64,
    pub(super) repeat_times: i64,
}

impl PreparedEscalation {
    pub(super) fn is_escalating(&self) -> bool {
        !self.user_ids.is_empty() || !self.team_ids.is_empty() || !self.invited_emails.is_empty()
    }
}

pub(super) fn read_prepared_escalation(args: &Map<String, Value>) -> PreparedEscalation {
    PreparedEscalation {
        user_ids: read_prepared_ids(args, "escalateUserIds"),
        team_ids: read_prepared_ids(args, "escalateTeamIds"),
        people: arg_string_array(args, "escalatePeople").unwrap_or_default(),
        teams: arg_string_array(args, "escalateTeamNames").unwrap_or_default(),
        invited_emails: read_prepared_emails(args, "escalateInvitedEmails"),
        after_minutes: read_after_minutes(args).unwrap_or(DEFAULT_ESCALATE_AFTER_IN_MINUTES),
        repeat_times: read_repeat_times(args),
    }
}

pub(super) fn describe_level_responders(
    people: &[String],
    teams: &[String],
    invited_emails: &[String],
) -> super::words::SentenceValue {
    let mut items: Vec<Sentence> = people.iter().map(|p| plain_name(p)).collect();
    items.extend(
        teams
            .iter()
            .map(|t| Sentence::of(TEAM_SENTENCE, vec![("name", text(t))])),
    );
    items.extend(invited_emails.iter().map(|e| plain_name(e)));
    list(items)
}

pub(super) fn describe_escalation_for_person(escalation: &PreparedEscalation) -> Vec<Sentence> {
    let mut sentences = Vec::new();
    if escalation.is_escalating() {
        sentences.push(Sentence::counting(
            ESCALATES_AFTER_LINE,
            escalation.after_minutes,
            vec![(
                "responders",
                describe_level_responders(
                    &escalation.people,
                    &escalation.teams,
                    &escalation.invited_emails,
                ),
            )],
        ));
    } else if escalation.repeat_times > 0 {
        sentences.push(Sentence::counting(
            EACH_ROUND_WAITS_LINE,
            escalation.after_minutes,
            Vec::new(),
        ));
    }
    if escalation.repeat_times > 0 {
        sentences.push(Sentence::counting(
            POLICY_STARTS_OVER_LINE,
            escalation.repeat_times,
            Vec::new(),
        ));
    }
    sentences
}

pub(super) fn describe_level_in_english(
    people: &[String],
    teams: &[String],
    invited_emails: &[String],
) -> String {
    let mut parts: Vec<String> = people.to_vec();
    parts.extend(teams.iter().map(|t| format!("the {t} team")));
    parts.extend(
        invited_emails
            .iter()
            .map(|e| format!("{e} (invited: paged once they join)")),
    );
    parts.join(", ")
}

/// Free-plan check on escalation rules per policy (`OnCallDutyPolicyEscalationRuleService.getLevelsRefusal`).
pub(super) fn levels_plan_refusal(
    ctx: &SetupActionContext,
    existing_levels: usize,
    adding: usize,
) -> Option<&'static str> {
    if adding == 0 || !ctx.billing_enabled || ctx.props.current_plan != Some(PlanType::Free) {
        return None;
    }
    if existing_levels + adding > ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN {
        Some(FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE)
    } else {
        None
    }
}

pub(super) fn localized_first_policy_name(language: Option<&str>) -> String {
    let translator = ServerTranslator::plain(language.and_then(to_supported_language));
    let translated = translator.translate_text(GUIDED_SETUP_POLICY_NAME);
    if translated.trim().is_empty() {
        GUIDED_SETUP_POLICY_NAME.to_string()
    } else {
        translated
    }
}

pub(super) fn default_escalation_rule_name(level: usize) -> String {
    format!("Level {level}")
}

#[derive(Debug, Default)]
pub(super) struct PolicyLevelsDone {
    pub(super) second_level: bool,
    pub(super) repeat_times: i64,
    pub(super) failures: Vec<String>,
}

pub(super) async fn add_levels_to_new_policy(
    ctx: &SetupActionContext,
    policy_id: Uuid,
    escalation: &PreparedEscalation,
    invited_next_user_ids: &[String],
) -> PolicyLevelsDone {
    let mut done = PolicyLevelsDone::default();
    let mut next_user_ids = escalation.user_ids.clone();
    for uid in invited_next_user_ids {
        if !next_user_ids.iter().any(|existing| existing == uid) {
            next_user_ids.push(uid.clone());
        }
    }
    let escalates = !next_user_ids.is_empty() || !escalation.team_ids.is_empty();
    if !escalates && escalation.repeat_times == 0 {
        return done;
    }

    let mut props = ctx.props.clone();
    props.tenant_id = Some(ctx.project_id.to_string());

    // 1. Update first level's wait if different from default.
    let mut first_query = Map::new();
    first_query.insert(
        "onCallDutyPolicyId".to_string(),
        json!(policy_id.to_string()),
    );
    match read_as_person(
        ctx,
        "OnCallDutyPolicyEscalationRule",
        first_query,
        &["_id", "escalateAfterInMinutes"],
        Some(("order", "ASC")),
        1,
    )
    .await
    {
        Ok(rows) => {
            if let Some(first_row) = rows.first() {
                if let Some(first_id) = row_id(first_row, "_id") {
                    let current_wait = first_row
                        .get("escalateAfterInMinutes")
                        .and_then(Value::as_i64);
                    if current_wait != Some(escalation.after_minutes) {
                        if let Some(rule_table) = find_table("OnCallDutyPolicyEscalationRule") {
                            let mut q = Map::new();
                            q.insert("_id".to_string(), json!(first_id.to_string()));
                            q.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
                            let mut d = Map::new();
                            d.insert(
                                "escalateAfterInMinutes".to_string(),
                                json!(escalation.after_minutes),
                            );
                            if let Err(err) = ctx
                                .service
                                .update_by(rule_table, UpdateBy::new(q, d, props.clone()))
                                .await
                            {
                                done.failures.push(format!(
                                    "the first level's wait of {} minutes ({err})",
                                    escalation.after_minutes
                                ));
                            }
                        }
                    }
                } else {
                    done.failures.push(format!(
                        "the first level's wait of {} minutes (The policy's first escalation rule could not be read.)",
                        escalation.after_minutes
                    ));
                }
            } else {
                done.failures.push(format!(
                    "the first level's wait of {} minutes (The policy's first escalation rule could not be read.)",
                    escalation.after_minutes
                ));
            }
        }
        Err(err) => {
            done.failures.push(format!(
                "the first level's wait of {} minutes ({err})",
                escalation.after_minutes
            ));
        }
    }

    // 2. Create second escalation rule when escalating.
    if escalates {
        if let Some(rule_table) = find_table("OnCallDutyPolicyEscalationRule") {
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
            data.insert(
                "onCallDutyPolicyId".to_string(),
                json!(policy_id.to_string()),
            );
            data.insert("name".to_string(), json!(default_escalation_rule_name(2)));
            data.insert("order".to_string(), json!(2));
            data.insert(
                "escalateAfterInMinutes".to_string(),
                json!(DEFAULT_ESCALATE_AFTER_IN_MINUTES),
            );
            let mut create = CreateBy::new(data, props.clone());
            create
                .misc_data_props
                .insert("users".to_string(), json!(next_user_ids));
            create
                .misc_data_props
                .insert("teams".to_string(), json!(escalation.team_ids));
            match ctx.service.create_with(rule_table, create).await {
                Ok(_) => done.second_level = true,
                Err(err) => done.failures.push(format!(
                    "the second level, paging {} ({err})",
                    describe_level_in_english(
                        &escalation.people,
                        &escalation.teams,
                        &escalation.invited_emails
                    )
                )),
            }
        }
    }

    // 3. Configure policy repeat when requested.
    if escalation.repeat_times > 0 {
        if let Some(policy_table) = find_table("OnCallDutyPolicy") {
            let mut q = Map::new();
            q.insert("_id".to_string(), json!(policy_id.to_string()));
            q.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
            let mut d = Map::new();
            d.insert("repeatPolicyIfNoOneAcknowledges".to_string(), json!(true));
            d.insert(
                "repeatPolicyIfNoOneAcknowledgesNoOfTimes".to_string(),
                json!(escalation.repeat_times),
            );
            match ctx
                .service
                .update_by(policy_table, UpdateBy::new(q, d, props))
                .await
            {
                Ok(_) => done.repeat_times = escalation.repeat_times,
                Err(err) => done.failures.push(format!(
                    "starting over up to {} more times ({err})",
                    escalation.repeat_times
                )),
            }
        }
    }

    done
}

pub(super) fn describe_levels_done_in_english(
    escalation: &PreparedEscalation,
    done: &PolicyLevelsDone,
) -> String {
    let minutes = format!(
        "{} minute{}",
        escalation.after_minutes,
        if escalation.after_minutes == 1 {
            ""
        } else {
            "s"
        }
    );
    let mut out = String::new();
    if done.second_level {
        out.push_str(&format!(
            " If nobody acknowledges within {minutes}, its second escalation rule pages {}.",
            describe_level_in_english(
                &escalation.people,
                &escalation.teams,
                &escalation.invited_emails
            )
        ));
    } else if done.repeat_times > 0 {
        out.push_str(&format!(
            " Its first escalation rule waits {minutes} for someone to acknowledge."
        ));
    }
    if done.repeat_times > 0 {
        out.push_str(&format!(
            " If nobody acknowledges, the policy starts over, up to {} more time{}.",
            done.repeat_times,
            if done.repeat_times == 1 { "" } else { "s" }
        ));
    }
    if !done.failures.is_empty() {
        out.push_str(&format!(
            " Not set up: {}. Tell the person exactly what was not set up, and why.",
            done.failures.join("; ")
        ));
    }
    out
}

#[cfg(test)]
#[path = "paging_mod_tests.rs"]
mod paging_mod_tests;

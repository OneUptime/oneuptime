//! `set_up_paging` and `add_to_on_call_policy` (Node's `SetupTools`, #6829, #7244, #10041, #10411,
//! #10412): create a project's first on-call policy with catch-all incident & alert rules (plus
//! optional escalation level and repeat policy), or add people and teams to an existing policy's
//! level or as a new level.

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, DbError, PlanType, UpdateBy};
use ou_i18n::{to_supported_language, ServerTranslator};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::{ActionCard, LinePart};
use super::invite::{read_invite_emails, INVITE_PEOPLE};
use super::ladder::{read_usable_methods, OnCallPageChannel, SET_HOW_TO_REACH_ME};
use super::reads::{
    create_with_free_name, is_valid_email, missing_method_advice, read_as_person,
    read_as_person_with_select, read_member_users, read_setup_records_language, row_flag, row_id,
    test_page_offer, TestPageTarget, LIMIT_PER_PROJECT,
};
use super::slo::read_names;
use super::words::{json_text, list, plain_name, text, CardWords, PluralTemplate, Sentence};
use super::{
    arg_bool, arg_number, arg_optional_number, arg_string, arg_string_array, create_permissions,
    update_permissions, ActionFailure, ActionResult, PlannedCall, Prepared, SetupAction,
    SetupActionContext, SetupRefusal, ToolRefusal,
};

/// The `set_up_paging` tool's name (`SET_UP_PAGING_TOOL_NAME`).
pub const SET_UP_PAGING: &str = "set_up_paging";

/// The `add_to_on_call_policy` tool's name (`ADD_TO_ON_CALL_POLICY_TOOL_NAME`).
pub const ADD_TO_ON_CALL_POLICY: &str = "add_to_on_call_policy";

/// Where `set_up_paging` runs in a plan (`SETUP_PLAN_ORDER.paging`).
const SET_UP_PAGING_PLAN_ORDER: u32 = 10;

/// Where `add_to_on_call_policy` runs in a plan (`SETUP_PLAN_ORDER.onCallPolicyPeople`).
const ADD_TO_POLICY_PLAN_ORDER: u32 = 12;

/// Default name of a project's first on-call policy (`GUIDED_SETUP_POLICY_NAME`).
const GUIDED_SETUP_POLICY_NAME: &str = "Default on-call policy";

/// Default escalation rule wait in minutes (`DEFAULT_ESCALATE_AFTER_IN_MINUTES`).
const DEFAULT_ESCALATE_AFTER_IN_MINUTES: i64 = 30;

/// Maximum escalation rule wait in minutes (`MAX_LEVEL_WAIT_IN_MINUTES`: 24h).
const MAX_LEVEL_WAIT_IN_MINUTES: i64 = 24 * 60;

/// Maximum repeat count (`MAX_POLICY_REPEAT_TIMES`).
const MAX_POLICY_REPEAT_TIMES: i64 = 10;

/// Free plan's escalation rule limit per policy (`ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN`).
const ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN: usize = 1;

/// Free plan escalation rule limit refusal (`FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE`).
const FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE: &str =
    "You can only create one escalation rule in free plan.";

/// Unique index preventing duplicate user rows on an escalation rule (`ESCALATION_RULE_USER_INDEX`).
const ESCALATION_RULE_USER_INDEX: &str = "IDX_OnCallDutyPolicyEscalationRuleUser_rule_user";

/// Unique index preventing duplicate team rows on an escalation rule (`ESCALATION_RULE_TEAM_INDEX`).
const ESCALATION_RULE_TEAM_INDEX: &str = "IDX_OnCallDutyPolicyEscalationRuleTeam_rule_team";

const SET_UP_PAGING_DESCRIPTION: &str = "Set up who is paged in a project that pages nobody yet, as the website and on-call guided setups do: the project's first on-call policy, 'Default on-call policy', paging the person ('you', unless includeMe is false) and any members (alsoPage) and teams (teams) named, with the two catch-all on-call rules that page it for every new incident and alert. What if nobody acknowledges: escalateTo and escalateToTeams page someone else after afterMinutes ('page Ana if I don't answer in 5 minutes'), and repeatTimes starts the policy over that many more times. Use it with set_up_website_monitoring, in the same answer, when the person asks to be paged, texted or called. A project that already has on-call policies or rules keeps them: query_on_call_policies first, and do not propose it there (add_to_on_call_policy adds people to one of its policies). Pass reachMeBy with how the person asked to be reached ('text me' is sms): the card then says what is missing, since a phone number or the app is added and verified by the person, never by you; to set the order pages reach them ('text me, then call me after 5 minutes'), propose set_how_to_reach_me too. It always shows the person an approval card, in every mode.";

const ADD_TO_POLICY_DESCRIPTION: &str = "Add people and teams to an on-call policy the project has, as the guided on-call setup's 'Who else is on call?' does: to a level it has (level 1, the first, by default), or as a new level after its last one, paged when nobody acknowledges within afterMinutes ('page Ana if I don't answer in 5 minutes'). Use it where set_up_paging is not proposed because the project pages people already: query_on_call_policies first, and name the policy by its name. Name people by the name or email the project knows them by; someone invited to the project who has not joined yet, or whom invite_people invites in the same answer, by the address they are invited at: they are paged once they join. It always shows the person an approval card, in every mode.";

const CREATE_POLICY_TITLE: &str = "Create on-call policy {{policy}}";
const ADD_TO_POLICY_TITLE: &str = "Add to on-call policy {{policy}}";
const ADD_TO_POLICY_UNNAMED_TITLE: &str = "Add to an on-call policy";

const TEAM_SENTENCE: &str = "the {{name}} team";
const PAGES_YOU_LINE: &str = "Pages you for every new incident and alert.";
const PAGES_YOU_AND_OTHERS_LINE: &str =
    "Pages you and {{others}} for every new incident and alert.";
const PAGES_OTHERS_LINE: &str = "Pages {{responders}} for every new incident and alert.";
const CARD_PAGES_YOU: &str = "Pages you for every new incident and alert";
const CARD_PAGES_YOU_AND_OTHERS: &str = "Pages you and {{others}} for every new incident and alert";
const CARD_PAGES_OTHERS: &str = "Pages {{responders}} for every new incident and alert";

const RESPONDERS_NOT_FOUND_LINE: &str = "Not in this project, so not paged: {{names}}.";
const INVITED_IN_PLAN_LINE: &str = "Invited in this plan, and paged once they join: {{names}}.";
const INVITED_EARLIER_LINE: &str = "Invited, and paged once they join: {{names}}.";

const NO_VERIFIED_PHONE_FOR_SMS: &str = "You have no verified phone number for texts yet. Add one in Notification Methods, and pages reach you by SMS too.";
const NO_VERIFIED_PHONE_FOR_CALLS: &str = "You have no verified phone number for calls yet. Add one in Notification Methods, and pages can call you too.";
const NO_MOBILE_APP: &str = "The mobile app is not set up for you yet. Set it up from Notification Methods to get push notifications.";
const NO_PUSH_DEVICE_WITHOUT_APP: &str = "Push notifications are not set up for you yet. Register this browser in Notification Methods to get them.";
const NOTHING_REACHES_YOU: &str =
    "Nothing reaches you yet. Add a notification method in Notification Methods.";

const ESCALATES_AFTER_LINE: PluralTemplate = PluralTemplate {
    one: "If no one acknowledges within {{count}} minute, it pages {{responders}}.",
    other: "If no one acknowledges within {{count}} minutes, it pages {{responders}}.",
};
const EACH_ROUND_WAITS_LINE: PluralTemplate = PluralTemplate {
    one: "Each round waits {{count}} minute for someone to acknowledge.",
    other: "Each round waits {{count}} minutes for someone to acknowledge.",
};
const POLICY_STARTS_OVER_LINE: PluralTemplate = PluralTemplate {
    one: "If no one acknowledges, the policy starts over, up to {{count}} more time.",
    other: "If no one acknowledges, the policy starts over, up to {{count}} more times.",
};

const CARD_PAGES_NEXT_AFTER: PluralTemplate = PluralTemplate {
    one: "Then pages {{responders}} after {{count}} minute",
    other: "Then pages {{responders}} after {{count}} minutes",
};
const CARD_STARTS_OVER_UP_TO: PluralTemplate = PluralTemplate {
    one: "Starts over up to {{count}} more time",
    other: "Starts over up to {{count}} more times",
};

const ADDS_TO_ESCALATION_RULE_LINE: &str = "Adds {{responders}} to escalation rule {{rule}}.";
const ALREADY_PAGED_THERE_LINE: &str = "Already paged there: {{names}}.";
const CARD_ADDED_TO_ESCALATION_RULE: &str = "Added {{responders}} to escalation rule {{rule}}";

const CITATION_CREATED_POLICY: &str = "Created on-call policy \"{{name}}\"";
const CITATION_ADDED_TO_POLICY: &str = "Added to on-call policy \"{{name}}\"";

const NOBODY_TO_PAGE: &str = "Nothing proposed: nobody named is a member or a team of this project, so the policy would page nobody. Ask the person who to page, by the name the project knows them by (query_teams lists members), and propose it again.";
const NO_POLICY_TO_ADD_TO: &str = "Nothing proposed: this project has no on-call policy in service to add people to. Propose set_up_paging to make its first, instead.";

const PAGING_PREPARED_ARGUMENTS: &[&str] = &[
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

const ADD_TO_POLICY_DESCRIBED_ARGUMENTS: &[&str] = &[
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
enum SetupReachMethod {
    Sms,
    Call,
    Push,
    Email,
}

impl SetupReachMethod {
    fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "sms" => Some(Self::Sms),
            "call" => Some(Self::Call),
            "push" => Some(Self::Push),
            "email" => Some(Self::Email),
            _ => None,
        }
    }
}

fn read_reach_methods(args: &Map<String, Value>) -> Vec<SetupReachMethod> {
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
struct PagingCounts {
    policy_count: usize,
    incident_rule_count: usize,
    alert_rule_count: usize,
}

fn pages_people_already(counts: PagingCounts) -> bool {
    counts.policy_count > 0 || counts.incident_rule_count > 0 || counts.alert_rule_count > 0
}

fn project_pages_already(counts: PagingCounts) -> String {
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

fn rule_runs_policy_in_service(row: &Map<String, Value>) -> bool {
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

async fn read_paging_counts(ctx: &SetupActionContext) -> Option<PagingCounts> {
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
struct InvitedPerson {
    user_id: String,
    email: String,
}

/// Who a paging call resolves to (`PagingResponders`).
#[derive(Debug, Clone, Default)]
struct PagingResponders {
    includes_me: bool,
    people: Vec<(String, String)>,
    teams: Vec<(String, String)>,
    invited: Vec<String>,
    invited_earlier: Vec<InvitedPerson>,
    not_found: Vec<String>,
}

fn emails_invited_in_plan(planned: &[PlannedCall]) -> Vec<String> {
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
async fn read_invited_people(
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

async fn read_invited_user_ids(ctx: &SetupActionContext, emails: &[String]) -> Vec<String> {
    read_invited_people(ctx, emails, false)
        .await
        .into_iter()
        .map(|p| p.user_id)
        .collect()
}

/// Resolves people names/emails and team names against the project (`resolveResponders`).
async fn resolve_responders(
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

fn describe_invited_for_person(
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

fn describe_paged_for_person(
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
async fn is_mobile_app_offered(ctx: &SetupActionContext) -> bool {
    let setting: Option<Value> = sqlx::query_scalar(
        r#"SELECT "helpAndSupport" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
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

/// Inspects the caller's usable methods to warn on missing SMS/Call/Push or unreachable status
/// (`describeReachForPerson` + `readMyReadiness`).
async fn describe_my_missing_reach(
    ctx: &SetupActionContext,
    asked: &[SetupReachMethod],
) -> Vec<Sentence> {
    let Some(user_id) = ctx.user_id() else {
        return Vec::new();
    };
    let Ok(methods) = read_usable_methods(ctx, user_id).await else {
        return Vec::new();
    };
    let has_channel = |ch: OnCallPageChannel| methods.iter().any(|m| m.channel == ch);

    let mut sentences = Vec::new();
    if asked.contains(&SetupReachMethod::Sms) && !has_channel(OnCallPageChannel::Sms) {
        sentences.push(Sentence::plain(NO_VERIFIED_PHONE_FOR_SMS));
    }
    if asked.contains(&SetupReachMethod::Call) && !has_channel(OnCallPageChannel::Call) {
        sentences.push(Sentence::plain(NO_VERIFIED_PHONE_FOR_CALLS));
    }
    if asked.contains(&SetupReachMethod::Push) && !has_channel(OnCallPageChannel::Push) {
        let offered = is_mobile_app_offered(ctx).await;
        sentences.push(Sentence::plain(if offered {
            NO_MOBILE_APP
        } else {
            NO_PUSH_DEVICE_WITHOUT_APP
        }));
    }

    if sentences.is_empty() && methods.is_empty() {
        // Also check whether a server custom notification channel reaches everyone.
        let has_custom_channel: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                SELECT 1 FROM "CustomNotificationChannel"
                WHERE "isEnabled" = TRUE AND "deletedAt" IS NULL
            )"#,
        )
        .fetch_one(&ctx.pool)
        .await
        .unwrap_or(false);
        if !has_custom_channel {
            sentences.push(Sentence::plain(NOTHING_REACHES_YOU));
        }
    }

    sentences
}

fn read_prepared_ids(args: &Map<String, Value>, key: &str) -> Vec<String> {
    arg_string_array(args, key)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| Uuid::parse_str(id).is_ok())
        .collect()
}

fn read_prepared_emails(args: &Map<String, Value>, key: &str) -> Vec<String> {
    arg_string_array(args, key)
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.trim().to_lowercase())
        .filter(|e| is_valid_email(e))
        .collect()
}

fn read_after_minutes(args: &Map<String, Value>) -> Option<i64> {
    let value = arg_optional_number(args, "afterMinutes")?;
    if !value.is_finite() {
        return None;
    }
    Some((value.round() as i64).clamp(1, MAX_LEVEL_WAIT_IN_MINUTES))
}

fn read_repeat_times(args: &Map<String, Value>) -> i64 {
    let Some(value) = arg_optional_number(args, "repeatTimes") else {
        return 0;
    };
    if !value.is_finite() || value < 1.0 {
        return 0;
    }
    (value.round() as i64).clamp(1, MAX_POLICY_REPEAT_TIMES)
}

fn asks_for_escalation(args: &Map<String, Value>) -> bool {
    !read_names(args, "escalateTo").is_empty() || !read_names(args, "escalateToTeams").is_empty()
}

#[derive(Debug, Clone, Default)]
struct PreparedResponders {
    user_ids: Vec<String>,
    team_ids: Vec<String>,
    other_people: Vec<String>,
    paged_teams: Vec<String>,
    invited_emails: Vec<String>,
}

fn read_prepared_responders(args: &Map<String, Value>) -> PreparedResponders {
    PreparedResponders {
        user_ids: read_prepared_ids(args, "userIds"),
        team_ids: read_prepared_ids(args, "teamIds"),
        other_people: arg_string_array(args, "otherPeople").unwrap_or_default(),
        paged_teams: arg_string_array(args, "pagedTeams").unwrap_or_default(),
        invited_emails: read_prepared_emails(args, "invitedEmails"),
    }
}

#[derive(Debug, Clone)]
struct PreparedEscalation {
    user_ids: Vec<String>,
    team_ids: Vec<String>,
    people: Vec<String>,
    teams: Vec<String>,
    invited_emails: Vec<String>,
    after_minutes: i64,
    repeat_times: i64,
}

impl PreparedEscalation {
    fn is_escalating(&self) -> bool {
        !self.user_ids.is_empty() || !self.team_ids.is_empty() || !self.invited_emails.is_empty()
    }
}

fn read_prepared_escalation(args: &Map<String, Value>) -> PreparedEscalation {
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

fn describe_level_responders(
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

fn describe_escalation_for_person(escalation: &PreparedEscalation) -> Vec<Sentence> {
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

fn describe_level_in_english(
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
fn levels_plan_refusal(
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

fn localized_first_policy_name(language: Option<&str>) -> String {
    let translator = ServerTranslator::for_reader(language.and_then(to_supported_language));
    let translated = translator.translate_text(GUIDED_SETUP_POLICY_NAME);
    if translated.trim().is_empty() {
        GUIDED_SETUP_POLICY_NAME.to_string()
    } else {
        translated
    }
}

fn default_escalation_rule_name(level: usize) -> String {
    format!("Level {level}")
}

#[derive(Debug, Default)]
struct PolicyLevelsDone {
    second_level: bool,
    repeat_times: i64,
    failures: Vec<String>,
}

async fn add_levels_to_new_policy(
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

fn describe_levels_done_in_english(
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

/// Ask AI's `set_up_paging` setup action (`SetUpPagingTool`).
#[derive(Debug, Clone, Copy)]
pub struct SetUpPaging;

#[async_trait]
impl SetupAction for SetUpPaging {
    fn name(&self) -> &'static str {
        SET_UP_PAGING
    }

    fn description(&self) -> &'static str {
        SET_UP_PAGING_DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "includeMe": {
                    "type": "boolean",
                    "description": "Page the person asking. Defaults to true; false only when they asked to page others instead of themselves."
                },
                "alsoPage": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Other members of the project to page too, each by the name or email the project knows them by (query_teams lists members by name), or by the address they are invited at: someone invited to the project who has not joined yet, or whom invite_people invites in the same answer, is paged once they join."
                },
                "teams": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Teams of the project to page, by name (query_teams)."
                },
                "escalateTo": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Members to page next when nobody acknowledges within afterMinutes, by name or email: a second escalation level. Leave it out unless the person asked for someone else to be paged when they do not answer."
                },
                "escalateToTeams": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Teams to page next when nobody acknowledges within afterMinutes, by name."
                },
                "afterMinutes": {
                    "type": "number",
                    "description": "How many minutes the first level waits for someone to acknowledge before the next level is paged, or the policy starts over: 1 to 1440. Defaults to 30."
                },
                "repeatTimes": {
                    "type": "number",
                    "description": "How many more times the policy starts over when nobody acknowledges: 1 to 10. Leave it out unless the person asked to be paged again."
                },
                "reachMeBy": {
                    "type": "array",
                    "items": { "type": "string", "enum": ["sms", "call", "push", "email"] },
                    "description": "How the person asked to be reached: sms ('text me'), call ('phone me'), push ('notify my phone'), email. Leave it out when they did not say."
                }
            }
        })
    }

    fn required_permission_groups(&self, args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        let mut groups = vec![
            create_permissions("OnCallDutyPolicy"),
            create_permissions("OnCallDutyPolicyEscalationRule"),
            create_permissions("IncidentOnCallRule"),
            create_permissions("AlertOnCallRule"),
        ];
        if asks_for_escalation(args) || read_repeat_times(args) > 0 {
            groups.push(update_permissions("OnCallDutyPolicyEscalationRule"));
        }
        if read_repeat_times(args) > 0 {
            groups.push(update_permissions("OnCallDutyPolicy"));
        }
        groups
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::OnCall]
    }

    fn plan_order(&self) -> u32 {
        SET_UP_PAGING_PLAN_ORDER
    }

    fn title(&self, _args: &Map<String, Value>) -> Sentence {
        Sentence::of(
            CREATE_POLICY_TITLE,
            vec![("policy", json_text(GUIDED_SETUP_POLICY_NAME))],
        )
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let include_me = arg_bool(&args, "includeMe") != Some(false);
        let invited_in_plan = emails_invited_in_plan(&ctx.planned);

        let responders = resolve_responders(
            ctx,
            &read_names(&args, "alsoPage"),
            &read_names(&args, "teams"),
            include_me,
            &invited_in_plan,
            false,
        )
        .await
        .unwrap_or_else(|_| PagingResponders {
            includes_me: include_me,
            ..Default::default()
        });

        let asks_esc = asks_for_escalation(&args);
        let next = if asks_esc {
            resolve_responders(
                ctx,
                &read_names(&args, "escalateTo"),
                &read_names(&args, "escalateToTeams"),
                false,
                &invited_in_plan,
                true,
            )
            .await
            .unwrap_or_default()
        } else {
            PagingResponders::default()
        };

        let my_id = ctx.user_id().map(|u| u.to_string());
        let mut user_ids = Vec::new();
        if responders.includes_me {
            if let Some(ref uid) = my_id {
                user_ids.push(uid.clone());
            }
        }
        user_ids.extend(responders.people.iter().map(|(id, _)| id.clone()));
        let team_ids: Vec<String> = responders.teams.iter().map(|(id, _)| id.clone()).collect();
        let other_people: Vec<String> = responders.people.iter().map(|(_, n)| n.clone()).collect();
        let paged_teams: Vec<String> = responders.teams.iter().map(|(_, n)| n.clone()).collect();

        let escalation = PreparedEscalation {
            user_ids: next.people.iter().map(|(id, _)| id.clone()).collect(),
            team_ids: next.teams.iter().map(|(id, _)| id.clone()).collect(),
            people: next.people.iter().map(|(_, n)| n.clone()).collect(),
            teams: next.teams.iter().map(|(_, n)| n.clone()).collect(),
            invited_emails: next.invited.clone(),
            after_minutes: read_after_minutes(&args).unwrap_or(DEFAULT_ESCALATE_AFTER_IN_MINUTES),
            repeat_times: read_repeat_times(&args),
        };

        let mut description = Vec::new();
        if !user_ids.is_empty() || !team_ids.is_empty() {
            description.push(describe_paged_for_person(
                responders.includes_me,
                &other_people,
                &paged_teams,
                PAGES_YOU_LINE,
                PAGES_YOU_AND_OTHERS_LINE,
                PAGES_OTHERS_LINE,
            ));
        }

        let mut invited = responders.invited.clone();
        for email in &next.invited {
            if !invited.iter().any(|e| e == email) {
                invited.push(email.clone());
            }
        }
        let mut invited_earlier = responders.invited_earlier.clone();
        invited_earlier.extend(next.invited_earlier.iter().cloned());
        description.extend(describe_invited_for_person(&invited, &invited_earlier));
        description.extend(describe_escalation_for_person(&escalation));

        let mut not_found = responders.not_found.clone();
        for name in &next.not_found {
            if !not_found.iter().any(|n| n == name) {
                not_found.push(name.clone());
            }
        }
        if !not_found.is_empty() {
            description.push(Sentence::of(
                RESPONDERS_NOT_FOUND_LINE,
                vec![(
                    "names",
                    list(not_found.iter().map(|n| plain_name(n)).collect()),
                )],
            ));
        }

        let plan_sets_ladder = ctx
            .planned
            .iter()
            .any(|call| call.name == SET_HOW_TO_REACH_ME);
        if responders.includes_me && !plan_sets_ladder {
            description.extend(describe_my_missing_reach(ctx, &read_reach_methods(&args)).await);
        }

        let mut prepared = args;
        prepared.insert("includeMe".to_string(), json!(responders.includes_me));
        prepared.insert("userIds".to_string(), json!(user_ids));
        prepared.insert("teamIds".to_string(), json!(team_ids));
        prepared.insert("otherPeople".to_string(), json!(other_people));
        prepared.insert("pagedTeams".to_string(), json!(paged_teams));
        if !responders.invited.is_empty() {
            prepared.insert("invitedEmails".to_string(), json!(responders.invited));
        }
        if asks_esc {
            prepared.insert("escalateUserIds".to_string(), json!(escalation.user_ids));
            prepared.insert("escalateTeamIds".to_string(), json!(escalation.team_ids));
            prepared.insert("escalatePeople".to_string(), json!(escalation.people));
            prepared.insert("escalateTeamNames".to_string(), json!(escalation.teams));
            prepared.insert(
                "escalateInvitedEmails".to_string(),
                json!(escalation.invited_emails),
            );
        }
        if asks_esc || escalation.repeat_times > 0 {
            prepared.insert("afterMinutes".to_string(), json!(escalation.after_minutes));
        }
        if escalation.repeat_times > 0 {
            prepared.insert("repeatTimes".to_string(), json!(escalation.repeat_times));
        }

        let language = read_setup_records_language(ctx).await;
        let localized_name = localized_first_policy_name(language.as_deref());
        Prepared {
            arguments: prepared,
            words: CardWords {
                title: Some(Sentence::of(
                    CREATE_POLICY_TITLE,
                    vec![("policy", json_text(&localized_name))],
                )),
                description,
                named_arguments: Vec::new(),
                described_arguments: PAGING_PREPARED_ARGUMENTS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            },
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        let Some(counts) = read_paging_counts(ctx).await else {
            return Some(SetupRefusal {
                told_model: "Nothing proposed: the person may not read this project's on-call policies and rules, so Ask AI cannot tell whether it pages people already, and making a policy beside them could page twice. Tell them a Project Admin can set up paging, and that a monitor they set up emails them, its owner, when its status changes.".to_string(),
                refusal: Some(ToolRefusal::Permission),
            });
        };
        if pages_people_already(counts) {
            return Some(SetupRefusal::told(project_pages_already(counts)));
        }

        let responders = read_prepared_responders(args);
        if responders.user_ids.is_empty()
            && responders.team_ids.is_empty()
            && responders.invited_emails.is_empty()
        {
            return Some(SetupRefusal::told(NOBODY_TO_PAGE));
        }

        let escalation = read_prepared_escalation(args);
        if escalation.is_escalating() {
            if let Some(refusal) = levels_plan_refusal(ctx, 0, 2) {
                return Some(SetupRefusal {
                    told_model: format!(
                        "Nothing proposed: the project's plan does not allow it. {refusal} Paging someone else when nobody acknowledges is a second escalation rule, which needs a paid plan. Tell the person so, in these words, and offer to propose it again without someone else to page next: on the Free plan the policy can page the same people again instead (repeatTimes)."
                    ),
                    refusal: Some(ToolRefusal::Plan),
                });
            }
        }

        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        if let Some(counts) = read_paging_counts(ctx).await {
            if pages_people_already(counts) {
                return Err(ActionFailure::BadData(project_pages_already(counts)));
            }
        }

        let responders = read_prepared_responders(args);
        let escalation = read_prepared_escalation(args);

        let (invited_first, invited_next) = tokio::join!(
            read_invited_user_ids(ctx, &responders.invited_emails),
            read_invited_user_ids(ctx, &escalation.invited_emails),
        );
        let mut first_user_ids = responders.user_ids.clone();
        for uid in invited_first {
            if !first_user_ids.iter().any(|existing| existing == &uid) {
                first_user_ids.push(uid);
            }
        }
        if first_user_ids.is_empty() && responders.team_ids.is_empty() {
            return Err(ActionFailure::BadData(NOBODY_TO_PAGE.to_string()));
        }

        let language = read_setup_records_language(ctx).await;
        let base_name = localized_first_policy_name(language.as_deref());
        let mut record = Map::new();
        record.insert("name".to_string(), json!(base_name));
        let mut misc = Map::new();
        misc.insert("users".to_string(), json!(first_user_ids));
        misc.insert("teams".to_string(), json!(responders.team_ids));
        misc.insert("pageForEveryNewIncidentAndAlert".to_string(), json!(true));
        if let Some(ref lang) = language {
            misc.insert("everyNewEventRulesLanguage".to_string(), json!(lang));
        }

        let created = create_with_free_name(ctx, "OnCallDutyPolicy", record, misc).await?;
        let policy_id = row_id(&created, "_id").ok_or_else(|| {
            ActionFailure::Failed("Created on-call policy had no _id.".to_string())
        })?;
        let policy_name = created
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(&base_name)
            .to_string();

        let my_id = ctx.user_id().map(|u| u.to_string());
        let includes_me = my_id
            .as_deref()
            .is_some_and(|uid| responders.user_ids.iter().any(|id| id == uid));

        let done = add_levels_to_new_policy(ctx, policy_id, &escalation, &invited_next).await;

        let mut card_people = responders.other_people.clone();
        card_people.extend(responders.invited_emails.iter().cloned());
        let paged_line = describe_paged_for_person(
            includes_me,
            &card_people,
            &responders.paged_teams,
            CARD_PAGES_YOU,
            CARD_PAGES_YOU_AND_OTHERS,
            CARD_PAGES_OTHERS,
        );

        let mut paged_names = Vec::new();
        if includes_me {
            paged_names.push("the person asking".to_string());
        }
        paged_names.extend(responders.other_people.iter().cloned());
        paged_names.extend(
            responders
                .invited_emails
                .iter()
                .map(|e| format!("{e} (invited: paged once they join)")),
        );
        paged_names.extend(
            responders
                .paged_teams
                .iter()
                .map(|t| format!("the {t} team")),
        );

        let mut row_parts = vec![
            format!("id: {policy_id}"),
            format!("name: {policy_name}"),
            format!("pagesThePersonAsking: {includes_me}"),
            format!("otherPeoplePaged: {}", responders.other_people.join(", ")),
            format!("teamsPaged: {}", responders.paged_teams.join(", ")),
            "runsFor: every new incident and alert".to_string(),
        ];
        if done.second_level {
            row_parts.push(format!(
                "pagesNext: {}",
                describe_level_in_english(
                    &escalation.people,
                    &escalation.teams,
                    &escalation.invited_emails
                )
            ));
            row_parts.push(format!("afterMinutes: {}", escalation.after_minutes));
        }
        if done.repeat_times > 0 {
            row_parts.push(format!("startsOverUpTo: {}", done.repeat_times));
        }

        let text_for_llm = format!(
            "Created the on-call policy \"{policy_name}\". Its first escalation rule pages {}, and two on-call rules run it for every new incident and alert, so every monitor that opens one pages them.{} How a page reaches each person is their own notification rules and verified methods (Notification Methods) - and, only on a self-hosted server set to page them before they are verified, an SMS or call number an admin added that is not verified yet. {} {}\n- {}",
            paged_names.join(", "),
            describe_levels_done_in_english(&escalation, &done),
            missing_method_advice(ctx),
            test_page_offer(ctx, TestPageTarget::Policy),
            row_parts.join(" | "),
        );

        let target = json!({
            "type": "OnCallPolicyView",
            "params": { "onCallDutyPolicyId": policy_id.to_string() }
        });
        let mut card_lines = vec![LinePart::Sentence(paged_line)];
        if done.second_level {
            card_lines.push(LinePart::Sentence(Sentence::counting(
                CARD_PAGES_NEXT_AFTER,
                escalation.after_minutes,
                vec![(
                    "responders",
                    describe_level_responders(
                        &escalation.people,
                        &escalation.teams,
                        &escalation.invited_emails,
                    ),
                )],
            )));
        }
        if done.repeat_times > 0 {
            card_lines.push(LinePart::Sentence(Sentence::counting(
                CARD_STARTS_OVER_UP_TO,
                done.repeat_times,
                Vec::new(),
            )));
        }

        Ok(ActionResult {
            text_for_llm,
            row_count: 1,
            citation: Sentence::of(CITATION_CREATED_POLICY, vec![("name", text(&policy_name))]),
            citation_target: Some(target.clone()),
            card: Some(ActionCard {
                title: "On-call policy created",
                heading: policy_name.clone(),
                kind: "On-call policy",
                line: card_lines,
                facts: None,
                link: Some(target),
                test_page: Some(json!({
                    "kind": "policy",
                    "policyId": policy_id.to_string(),
                    "policyName": policy_name
                })),
            }),
        })
    }
}

/*
 * ---------------------------------------------------------------------------
 * add_to_on_call_policy
 * ---------------------------------------------------------------------------
 */

#[derive(Debug, Clone)]
struct PolicySummary {
    id: Uuid,
    name: String,
}

#[derive(Debug, Clone)]
struct PolicyLevelRead {
    id: Uuid,
    name: String,
}

async fn read_policies_in_service(ctx: &SetupActionContext) -> Result<Vec<PolicySummary>, DbError> {
    let mut query = Map::new();
    query.insert("isArchived".to_string(), json!(false));
    let rows = read_as_person(
        ctx,
        "OnCallDutyPolicy",
        query,
        &["_id", "name"],
        Some(("name", "ASC")),
        LIMIT_PER_PROJECT,
    )
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = row_id(row, "_id")?;
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            Some(PolicySummary { id, name })
        })
        .collect())
}

async fn read_policy_levels(
    ctx: &SetupActionContext,
    policy_id: Uuid,
) -> Result<Vec<PolicyLevelRead>, DbError> {
    let mut query = Map::new();
    query.insert(
        "onCallDutyPolicyId".to_string(),
        json!(policy_id.to_string()),
    );
    let rows = read_as_person(
        ctx,
        "OnCallDutyPolicyEscalationRule",
        query,
        &["_id", "name", "order", "escalateAfterInMinutes"],
        Some(("order", "ASC")),
        LIMIT_PER_PROJECT,
    )
    .await?;
    Ok(rows
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| {
            let id = row_id(row, "_id")?;
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| !n.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| default_escalation_rule_name(idx + 1));
            Some(PolicyLevelRead { id, name })
        })
        .collect())
}

async fn read_level_members(
    ctx: &SetupActionContext,
    rule_id: Uuid,
) -> Result<(Vec<String>, Vec<String>), DbError> {
    let mut query = Map::new();
    query.insert(
        "onCallDutyPolicyEscalationRuleId".to_string(),
        json!(rule_id.to_string()),
    );
    let (users, teams) = tokio::try_join!(
        read_as_person(
            ctx,
            "OnCallDutyPolicyEscalationRuleUser",
            query.clone(),
            &["_id", "userId"],
            None,
            LIMIT_PER_PROJECT,
        ),
        read_as_person(
            ctx,
            "OnCallDutyPolicyEscalationRuleTeam",
            query,
            &["_id", "teamId"],
            None,
            LIMIT_PER_PROJECT,
        ),
    )?;
    let user_ids = users
        .iter()
        .filter_map(|row| row_id(row, "userId").map(|id| id.to_string()))
        .collect();
    let team_ids = teams
        .iter()
        .filter_map(|row| row_id(row, "teamId").map(|id| id.to_string()))
        .collect();
    Ok((user_ids, team_ids))
}

async fn read_my_name(ctx: &SetupActionContext) -> String {
    let Some(uid) = ctx.user_id() else {
        return String::new();
    };
    let mut query = Map::new();
    query.insert("userId".to_string(), json!(uid.to_string()));
    if let Ok(memberships) =
        read_as_person(ctx, "TeamMember", query, &["_id", "userId"], None, 1).await
    {
        if let Some(mid) = memberships.first().and_then(|r| row_id(r, "_id")) {
            if let Ok(users) = read_member_users(ctx, &[mid]).await {
                if let Some(info) = users.get(&mid) {
                    if let Some(name) = info.name.clone().or_else(|| info.email.clone()) {
                        return name;
                    }
                }
            }
        }
    }
    uid.to_string()
}

fn read_level_number(args: &Map<String, Value>) -> usize {
    usize::try_from(arg_number(args, "level", 1, 1, 100)).unwrap_or(1)
}

fn pick_policy_to_add_to<'a>(
    named: Option<&str>,
    policies: &'a [PolicySummary],
) -> Option<&'a PolicySummary> {
    let Some(named) = named else {
        return (policies.len() == 1).then(|| &policies[0]);
    };
    let lower = named.trim().to_lowercase();
    policies.iter().find(|policy| {
        policy.id.to_string().to_lowercase() == lower || policy.name.trim().to_lowercase() == lower
    })
}

fn list_policy_names(policies: &[PolicySummary]) -> String {
    policies
        .iter()
        .take(10)
        .map(|p| format!("\"{}\"", p.name))
        .collect::<Vec<_>>()
        .join(", ")
}

fn quoted_names(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

fn everyone_named_paged_already(level: usize, policy_name: &str) -> String {
    format!(
        "Level {level} of the on-call policy \"{policy_name}\" pages everyone named already, so nobody was added again."
    )
}

fn paged_there_already(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    format!(
        " {} {} paged at that level already, so they were not added again.",
        quoted_names(names),
        if names.len() == 1 { "is" } else { "are" }
    )
}

fn nobody_new_at_level(args: &Map<String, Value>, policy_name: &str, level: usize) -> String {
    let already_paged = arg_string_array(args, "alreadyPaged").unwrap_or_default();
    let not_found = arg_string_array(args, "notFound").unwrap_or_default();
    let not_found_sentence = if not_found.is_empty() {
        String::new()
    } else {
        format!(
            " {} {} no member or team of this project: ask the person who they meant, by the name the project knows them by (query_teams lists members).",
            quoted_names(&not_found),
            if not_found.len() == 1 { "is" } else { "are" }
        )
    };
    if !already_paged.is_empty() {
        return format!(
            "Nothing proposed: level {level} of the on-call policy \"{policy_name}\" pages {} already, so nobody is added again and no level is made.{not_found_sentence} Say so in one sentence.",
            quoted_names(&already_paged)
        );
    }
    let tail = if not_found_sentence.is_empty() {
        " Ask the person who to add, by the name the project knows them by (query_teams lists members), and propose it again."
    } else {
        &not_found_sentence
    };
    format!(
        "Nothing proposed: nobody named is a member or a team of this project who is not paged at that level of \"{policy_name}\" already.{tail}"
    )
}

#[derive(Debug, Clone)]
struct PreparedPolicyAddition {
    policy_id: String,
    policy_name: String,
    level: usize,
    rule_id: String,
    rule_name: String,
    previous_rule_id: String,
    after_minutes: i64,
    user_ids: Vec<String>,
    team_ids: Vec<String>,
    people: Vec<String>,
    teams: Vec<String>,
    invited_emails: Vec<String>,
}

impl PreparedPolicyAddition {
    fn is_new_level(&self) -> bool {
        !self.policy_id.is_empty() && self.rule_id.is_empty()
    }
}

fn read_prepared_policy_addition(args: &Map<String, Value>) -> PreparedPolicyAddition {
    let uuid_arg = |key: &str| -> String {
        arg_string(args, key)
            .filter(|id| Uuid::parse_str(id).is_ok())
            .unwrap_or_default()
            .to_string()
    };
    PreparedPolicyAddition {
        policy_id: uuid_arg("policyId"),
        policy_name: arg_string(args, "policyName")
            .unwrap_or_default()
            .to_string(),
        level: read_level_number(args),
        rule_id: uuid_arg("ruleId"),
        rule_name: arg_string(args, "ruleName").unwrap_or_default().to_string(),
        previous_rule_id: uuid_arg("previousRuleId"),
        after_minutes: read_after_minutes(args).unwrap_or(DEFAULT_ESCALATE_AFTER_IN_MINUTES),
        user_ids: read_prepared_ids(args, "userIds"),
        team_ids: read_prepared_ids(args, "teamIds"),
        people: arg_string_array(args, "people").unwrap_or_default(),
        teams: arg_string_array(args, "teamNames").unwrap_or_default(),
        invited_emails: read_prepared_emails(args, "invitedEmails"),
    }
}

fn is_unique_violation_of(err: &DbError, index_name: &str) -> bool {
    match err {
        DbError::ValueTaken { constraint, .. } => constraint
            .as_deref()
            .is_some_and(|c| c.eq_ignore_ascii_case(index_name)),
        _ => false,
    }
}

/// Ask AI's `add_to_on_call_policy` setup action (`AddToOnCallPolicyTool`).
#[derive(Debug, Clone, Copy)]
pub struct AddToOnCallPolicy;

#[async_trait]
impl SetupAction for AddToOnCallPolicy {
    fn name(&self) -> &'static str {
        ADD_TO_ON_CALL_POLICY
    }

    fn description(&self) -> &'static str {
        ADD_TO_POLICY_DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "policy": {
                    "type": "string",
                    "description": "The on-call policy, by its name (query_on_call_policies). Leave it out only when the project has one policy."
                },
                "alsoPage": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Members of the project to add, each by the name or email the project knows them by (query_teams lists members), and people invited who have not joined yet, by the address they are invited at."
                },
                "teams": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Teams of the project to add, by name (query_teams)."
                },
                "includeMe": {
                    "type": "boolean",
                    "description": "Add the person asking too. Defaults to false; true when they said 'me' or 'page me too'."
                },
                "level": {
                    "type": "number",
                    "description": "The level to add to: 1 (the default) is the first, paged at once. One past the policy's last level makes a new level, paged when nobody acknowledges within afterMinutes."
                },
                "afterMinutes": {
                    "type": "number",
                    "description": "For a new level: how many minutes the level before it waits for someone to acknowledge, 1 to 1440. Defaults to 30."
                }
            }
        })
    }

    fn required_permission_groups(&self, args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        let addition = read_prepared_policy_addition(args);
        if addition.is_new_level() {
            let mut groups = vec![create_permissions("OnCallDutyPolicyEscalationRule")];
            if !addition.previous_rule_id.is_empty() {
                groups.push(update_permissions("OnCallDutyPolicyEscalationRule"));
            }
            return groups;
        }
        let mut groups = Vec::new();
        if !addition.user_ids.is_empty()
            || !addition.invited_emails.is_empty()
            || addition.team_ids.is_empty()
        {
            groups.push(create_permissions("OnCallDutyPolicyEscalationRuleUser"));
        }
        if !addition.team_ids.is_empty() {
            groups.push(create_permissions("OnCallDutyPolicyEscalationRuleTeam"));
        }
        groups
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::OnCall]
    }

    fn plan_order(&self) -> u32 {
        ADD_TO_POLICY_PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        match arg_string(args, "policy").filter(|s| Uuid::parse_str(s).is_err()) {
            Some(named) => Sentence::of(ADD_TO_POLICY_TITLE, vec![("policy", json_text(named))]),
            None => Sentence::plain(ADD_TO_POLICY_UNNAMED_TITLE),
        }
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let Ok(policies) = read_policies_in_service(ctx).await else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
            };
        };
        let Some(policy) = pick_policy_to_add_to(arg_string(&args, "policy"), &policies) else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
            };
        };
        let Ok(levels) = read_policy_levels(ctx, policy.id).await else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
            };
        };
        let level_number = read_level_number(&args);
        if level_number > levels.len() + 1 {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
            };
        }

        let existing = levels.get(level_number - 1);
        let previous = if existing.is_some() {
            None
        } else {
            levels.last()
        };

        let invited_in_plan = emails_invited_in_plan(&ctx.planned);
        let Ok(mut responders) = resolve_responders(
            ctx,
            &read_names(&args, "alsoPage"),
            &read_names(&args, "teams"),
            false,
            &invited_in_plan,
            true,
        )
        .await
        else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
            };
        };

        if arg_bool(&args, "includeMe") == Some(true) {
            if let Some(my_id) = ctx.user_id().map(|u| u.to_string()) {
                if !responders.people.iter().any(|(id, _)| id == &my_id) {
                    let my_name = read_my_name(ctx).await;
                    responders.people.insert(0, (my_id, my_name));
                }
            }
        }

        let (already_users, already_teams) = match existing {
            Some(level) => read_level_members(ctx, level.id).await.unwrap_or_default(),
            None => (Vec::new(), Vec::new()),
        };

        let new_people: Vec<(String, String)> = responders
            .people
            .iter()
            .filter(|(id, _)| !already_users.iter().any(|u| u == id))
            .cloned()
            .collect();
        let new_teams: Vec<(String, String)> = responders
            .teams
            .iter()
            .filter(|(id, _)| !already_teams.iter().any(|t| t == id))
            .cloned()
            .collect();
        let invited_there: Vec<String> = responders
            .invited_earlier
            .iter()
            .filter(|person| already_users.iter().any(|u| u == &person.user_id))
            .map(|person| person.email.clone())
            .collect();

        let mut already_there: Vec<String> = responders
            .people
            .iter()
            .filter(|(id, _)| already_users.iter().any(|u| u == id))
            .map(|(_, name)| name.clone())
            .collect();
        already_there.extend(invited_there.iter().cloned());
        already_there.extend(
            responders
                .teams
                .iter()
                .filter(|(id, _)| already_teams.iter().any(|t| t == id))
                .map(|(_, name)| name.clone()),
        );

        let addition = PreparedPolicyAddition {
            policy_id: policy.id.to_string(),
            policy_name: policy.name.clone(),
            level: level_number,
            rule_id: existing.map(|l| l.id.to_string()).unwrap_or_default(),
            rule_name: existing.map(|l| l.name.clone()).unwrap_or_default(),
            previous_rule_id: previous.map(|l| l.id.to_string()).unwrap_or_default(),
            after_minutes: read_after_minutes(&args).unwrap_or(DEFAULT_ESCALATE_AFTER_IN_MINUTES),
            user_ids: new_people.iter().map(|(id, _)| id.clone()).collect(),
            team_ids: new_teams.iter().map(|(id, _)| id.clone()).collect(),
            people: new_people.iter().map(|(_, n)| n.clone()).collect(),
            teams: new_teams.iter().map(|(_, n)| n.clone()).collect(),
            invited_emails: responders
                .invited
                .iter()
                .filter(|email| !invited_there.iter().any(|t| t == *email))
                .cloned()
                .collect(),
        };

        let mut description = Vec::new();
        let adds_anyone = !addition.user_ids.is_empty()
            || !addition.team_ids.is_empty()
            || !addition.invited_emails.is_empty();
        if adds_anyone {
            let adds = describe_level_responders(
                &addition.people,
                &addition.teams,
                &addition.invited_emails,
            );
            if existing.is_some() || previous.is_none() {
                let rule_label = existing
                    .map(|l| l.name.clone())
                    .unwrap_or_else(|| default_escalation_rule_name(level_number));
                description.push(Sentence::of(
                    ADDS_TO_ESCALATION_RULE_LINE,
                    vec![("responders", adds), ("rule", json_text(&rule_label))],
                ));
            } else {
                description.push(Sentence::counting(
                    ESCALATES_AFTER_LINE,
                    addition.after_minutes,
                    vec![("responders", adds)],
                ));
            }
        }
        if !already_there.is_empty() {
            description.push(Sentence::of(
                ALREADY_PAGED_THERE_LINE,
                vec![(
                    "names",
                    list(already_there.iter().map(|n| plain_name(n)).collect()),
                )],
            ));
        }
        description.extend(describe_invited_for_person(
            &addition.invited_emails,
            &responders.invited_earlier,
        ));
        if !responders.not_found.is_empty() {
            description.push(Sentence::of(
                RESPONDERS_NOT_FOUND_LINE,
                vec![(
                    "names",
                    list(responders.not_found.iter().map(|n| plain_name(n)).collect()),
                )],
            ));
        }

        let mut prepared = args;
        prepared.insert("policyId".to_string(), json!(addition.policy_id));
        prepared.insert("policyName".to_string(), json!(addition.policy_name));
        prepared.insert("level".to_string(), json!(addition.level));
        prepared.insert("ruleId".to_string(), json!(addition.rule_id));
        prepared.insert("ruleName".to_string(), json!(addition.rule_name));
        prepared.insert(
            "previousRuleId".to_string(),
            json!(addition.previous_rule_id),
        );
        if addition.rule_id.is_empty() {
            prepared.insert("afterMinutes".to_string(), json!(addition.after_minutes));
        }
        prepared.insert("userIds".to_string(), json!(addition.user_ids));
        prepared.insert("teamIds".to_string(), json!(addition.team_ids));
        prepared.insert("people".to_string(), json!(addition.people));
        prepared.insert("teamNames".to_string(), json!(addition.teams));
        prepared.insert("invitedEmails".to_string(), json!(addition.invited_emails));
        prepared.insert("alreadyPaged".to_string(), json!(already_there));
        prepared.insert("notFound".to_string(), json!(responders.not_found));

        Prepared {
            arguments: prepared,
            words: CardWords {
                title: Some(Sentence::of(
                    ADD_TO_POLICY_TITLE,
                    vec![("policy", json_text(&addition.policy_name))],
                )),
                description,
                named_arguments: vec![
                    "policy".to_string(),
                    "policyId".to_string(),
                    "policyName".to_string(),
                ],
                described_arguments: ADD_TO_POLICY_DESCRIBED_ARGUMENTS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            },
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        let policies = read_policies_in_service(ctx).await.ok()?;
        if policies.is_empty() {
            return Some(SetupRefusal::told(NO_POLICY_TO_ADD_TO));
        }

        let named = arg_string(args, "policy");
        let Some(policy) = pick_policy_to_add_to(named, &policies) else {
            let msg = match named {
                Some(name) => format!(
                    "Nothing proposed: \"{name}\" is no on-call policy of this project in service. Its policies: {}. Name one of them.",
                    list_policy_names(&policies)
                ),
                None => format!(
                    "Nothing proposed: this project has {} on-call policies ({}). Ask the person which one to add to, and propose it again with its name.",
                    policies.len(),
                    list_policy_names(&policies)
                ),
            };
            return Some(SetupRefusal::told(msg));
        };

        let levels = read_policy_levels(ctx, policy.id).await.ok()?;
        let level = read_level_number(args);
        if level > levels.len() + 1 {
            return Some(SetupRefusal::told(format!(
                "Nothing proposed: the on-call policy \"{}\" has {} escalation {}. Add to one of them (level 1 to {}), or as level {}, a new level paged when nobody acknowledges within afterMinutes.",
                policy.name,
                levels.len(),
                if levels.len() == 1 { "level" } else { "levels" },
                levels.len(),
                levels.len() + 1
            )));
        }

        let addition = read_prepared_policy_addition(args);
        if addition.user_ids.is_empty()
            && addition.team_ids.is_empty()
            && addition.invited_emails.is_empty()
        {
            return Some(SetupRefusal::told(nobody_new_at_level(
                args,
                &policy.name,
                level,
            )));
        }

        if level > levels.len() && !levels.is_empty() {
            if let Some(refusal) = levels_plan_refusal(ctx, levels.len(), 1) {
                return Some(SetupRefusal {
                    told_model: format!(
                        "Nothing proposed: the project's plan does not allow it. {refusal} A new level, paging someone else when nobody acknowledges, is another escalation rule, which needs a paid plan. Tell the person so, in these words, and offer to add them to the policy's first level instead (level 1), where they are paged with the others."
                    ),
                    refusal: Some(ToolRefusal::Plan),
                });
            }
        }

        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let addition = read_prepared_policy_addition(args);
        if addition.policy_id.is_empty() {
            return Err(ActionFailure::BadData(
                "The on-call policy to add to was not found. Name one of the project's on-call policies.".to_string(),
            ));
        }
        let policy_uuid = Uuid::parse_str(&addition.policy_id).map_err(|_| {
            ActionFailure::BadData("The on-call policy to add to was not found.".to_string())
        })?;

        let invited = read_invited_people(ctx, &addition.invited_emails, false).await;
        let mut user_ids = addition.user_ids.clone();
        for person in &invited {
            if !user_ids.iter().any(|existing| existing == &person.user_id) {
                user_ids.push(person.user_id.clone());
            }
        }
        if user_ids.is_empty() && addition.team_ids.is_empty() {
            return Err(ActionFailure::BadData(
                "Nobody named is a member or a team of this project, so nobody was added."
                    .to_string(),
            ));
        }

        let mut props = ctx.props.clone();
        props.tenant_id = Some(ctx.project_id.to_string());

        let mut failures: Vec<String> = Vec::new();
        let mut added = false;
        let mut people = addition.people.clone();
        let mut teams = addition.teams.clone();
        let mut invited_emails = addition.invited_emails.clone();
        let mut already_there: Vec<String> = Vec::new();

        if !addition.rule_id.is_empty() {
            let rule_uuid = Uuid::parse_str(&addition.rule_id).map_err(|_| {
                ActionFailure::BadData("The escalation rule to add to was not found.".to_string())
            })?;
            let (paged_users, paged_teams) =
                read_level_members(ctx, rule_uuid).await.unwrap_or_default();

            let new_user_ids: Vec<String> = user_ids
                .iter()
                .filter(|uid| !paged_users.iter().any(|p| p == *uid))
                .cloned()
                .collect();
            let new_team_ids: Vec<String> = addition
                .team_ids
                .iter()
                .filter(|tid| !paged_teams.iter().any(|p| p == *tid))
                .cloned()
                .collect();

            if new_user_ids.is_empty() && new_team_ids.is_empty() {
                return Err(ActionFailure::Conflict(everyone_named_paged_already(
                    addition.level,
                    &addition.policy_name,
                )));
            }

            let name_of_person = |uid: &str| -> String {
                if let Some(pos) = addition.user_ids.iter().position(|id| id == uid) {
                    if let Some(name) = addition.people.get(pos) {
                        return name.clone();
                    }
                }
                if let Some(person) = invited.iter().find(|p| p.user_id == uid) {
                    return person.email.clone();
                }
                uid.to_string()
            };
            let name_of_team = |tid: &str| -> String {
                addition
                    .team_ids
                    .iter()
                    .position(|id| id == tid)
                    .and_then(|pos| addition.teams.get(pos))
                    .cloned()
                    .unwrap_or_else(|| tid.to_string())
            };

            for uid in &user_ids {
                if !new_user_ids.iter().any(|u| u == uid) {
                    already_there.push(name_of_person(uid));
                }
            }
            for tid in &addition.team_ids {
                if !new_team_ids.iter().any(|t| t == tid) {
                    already_there.push(name_of_team(tid));
                }
            }

            let mut added_user_ids = Vec::new();
            let mut added_team_ids = Vec::new();

            if let Some(user_rule_table) = find_table("OnCallDutyPolicyEscalationRuleUser") {
                for uid in &new_user_ids {
                    let mut data = Map::new();
                    data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
                    data.insert("onCallDutyPolicyId".to_string(), json!(addition.policy_id));
                    data.insert(
                        "onCallDutyPolicyEscalationRuleId".to_string(),
                        json!(addition.rule_id),
                    );
                    data.insert("userId".to_string(), json!(uid));
                    match ctx
                        .service
                        .create_with(user_rule_table, CreateBy::new(data, props.clone()))
                        .await
                    {
                        Ok(_) => {
                            added = true;
                            added_user_ids.push(uid.clone());
                        }
                        Err(err) => {
                            if is_unique_violation_of(&err, ESCALATION_RULE_USER_INDEX) {
                                already_there.push(name_of_person(uid));
                                continue;
                            }
                            failures.push(err.to_string());
                        }
                    }
                }
            }

            if let Some(team_rule_table) = find_table("OnCallDutyPolicyEscalationRuleTeam") {
                for tid in &new_team_ids {
                    let mut data = Map::new();
                    data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
                    data.insert("onCallDutyPolicyId".to_string(), json!(addition.policy_id));
                    data.insert(
                        "onCallDutyPolicyEscalationRuleId".to_string(),
                        json!(addition.rule_id),
                    );
                    data.insert("teamId".to_string(), json!(tid));
                    match ctx
                        .service
                        .create_with(team_rule_table, CreateBy::new(data, props.clone()))
                        .await
                    {
                        Ok(_) => {
                            added = true;
                            added_team_ids.push(tid.clone());
                        }
                        Err(err) => {
                            if is_unique_violation_of(&err, ESCALATION_RULE_TEAM_INDEX) {
                                already_there.push(name_of_team(tid));
                                continue;
                            }
                            failures.push(err.to_string());
                        }
                    }
                }
            }

            people = addition
                .people
                .iter()
                .enumerate()
                .filter(|(idx, _)| {
                    addition
                        .user_ids
                        .get(*idx)
                        .is_some_and(|uid| added_user_ids.iter().any(|a| a == uid))
                })
                .map(|(_, name)| name.clone())
                .collect();
            teams = addition
                .teams
                .iter()
                .enumerate()
                .filter(|(idx, _)| {
                    addition
                        .team_ids
                        .get(*idx)
                        .is_some_and(|tid| added_team_ids.iter().any(|a| a == tid))
                })
                .map(|(_, name)| name.clone())
                .collect();
            invited_emails = addition
                .invited_emails
                .iter()
                .filter(|email| match invited.iter().find(|p| p.email == **email) {
                    None => true,
                    Some(p) => added_user_ids.iter().any(|a| a == &p.user_id),
                })
                .cloned()
                .collect();

            if !added && failures.is_empty() {
                return Err(ActionFailure::Conflict(everyone_named_paged_already(
                    addition.level,
                    &addition.policy_name,
                )));
            }
        } else {
            if let Ok(levels_now) = read_policy_levels(ctx, policy_uuid).await {
                if levels_now.len() >= addition.level {
                    return Err(ActionFailure::Conflict(format!(
                        "The on-call policy \"{}\" has a level {} already, made since this was asked for, so no second one was made and nobody was added. Add them to that level instead, if they belong there.",
                        addition.policy_name, addition.level
                    )));
                }
            }

            if !addition.previous_rule_id.is_empty() {
                let mut prev_query = Map::new();
                prev_query.insert("_id".to_string(), json!(addition.previous_rule_id));
                if let Ok(prev_rows) = read_as_person(
                    ctx,
                    "OnCallDutyPolicyEscalationRule",
                    prev_query,
                    &["_id", "escalateAfterInMinutes"],
                    None,
                    1,
                )
                .await
                {
                    if let Some(prev_row) = prev_rows.first() {
                        let current_wait = prev_row
                            .get("escalateAfterInMinutes")
                            .and_then(Value::as_i64);
                        if current_wait != Some(addition.after_minutes) {
                            if let Some(rule_table) = find_table("OnCallDutyPolicyEscalationRule") {
                                let mut q = Map::new();
                                q.insert("_id".to_string(), json!(addition.previous_rule_id));
                                q.insert(
                                    "projectId".to_string(),
                                    json!(ctx.project_id.to_string()),
                                );
                                let mut d = Map::new();
                                d.insert(
                                    "escalateAfterInMinutes".to_string(),
                                    json!(addition.after_minutes),
                                );
                                ctx.service
                                    .update_by(rule_table, UpdateBy::new(q, d, props.clone()))
                                    .await?;
                            }
                        }
                    }
                }
            }

            let rule_table = find_table("OnCallDutyPolicyEscalationRule").ok_or_else(|| {
                ActionFailure::Failed(
                    "the OnCallDutyPolicyEscalationRule table is not known".to_string(),
                )
            })?;
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
            data.insert("onCallDutyPolicyId".to_string(), json!(addition.policy_id));
            data.insert(
                "name".to_string(),
                json!(default_escalation_rule_name(addition.level)),
            );
            data.insert("order".to_string(), json!(addition.level));
            data.insert(
                "escalateAfterInMinutes".to_string(),
                json!(DEFAULT_ESCALATE_AFTER_IN_MINUTES),
            );
            let mut create = CreateBy::new(data, props);
            create
                .misc_data_props
                .insert("users".to_string(), json!(user_ids));
            create
                .misc_data_props
                .insert("teams".to_string(), json!(addition.team_ids));
            ctx.service.create_with(rule_table, create).await?;
            added = true;
        }

        if !added {
            let mut not_added: Vec<String> = failures
                .iter()
                .map(|f| f.trim_end_matches('.').to_string())
                .collect();
            not_added.extend(
                already_there
                    .iter()
                    .map(|name| format!("\"{name}\" is paged at that level already")),
            );
            return Err(ActionFailure::BadData(format!(
                "Nobody was added to the on-call policy \"{}\", as each addition was refused ({}).",
                addition.policy_name,
                not_added.join("; ")
            )));
        }

        let who = describe_level_in_english(&people, &teams, &invited_emails);
        let responders_list = describe_level_responders(&people, &teams, &invited_emails);
        let rule_name = if addition.rule_name.is_empty() {
            default_escalation_rule_name(addition.level)
        } else {
            addition.rule_name.clone()
        };

        let lead = if !addition.rule_id.is_empty() {
            format!(
                "Added {who} to the escalation rule \"{rule_name}\" (level {}) of the on-call policy \"{}\": they are paged with the people it paged there already.",
                addition.level, addition.policy_name
            )
        } else {
            format!(
                "Added a new level to the on-call policy \"{}\": if nobody acknowledges within {} minute{} of the level before it, it pages {who}.",
                addition.policy_name,
                addition.after_minutes,
                if addition.after_minutes == 1 { "" } else { "s" }
            )
        };
        let failures_clause = if failures.is_empty() {
            String::new()
        } else {
            format!(
                " Not added: {}. Say exactly what was not added, and why.",
                failures.join("; ")
            )
        };
        let text_for_llm = format!(
            "{lead}{}{failures_clause} {}",
            paged_there_already(&already_there),
            test_page_offer(ctx, TestPageTarget::Policy),
        );

        let target = json!({
            "type": "OnCallPolicyView",
            "params": { "onCallDutyPolicyId": addition.policy_id }
        });
        let card_line = if !addition.rule_id.is_empty() {
            Sentence::of(
                CARD_ADDED_TO_ESCALATION_RULE,
                vec![
                    ("responders", responders_list),
                    ("rule", json_text(&rule_name)),
                ],
            )
        } else {
            Sentence::counting(
                CARD_PAGES_NEXT_AFTER,
                addition.after_minutes,
                vec![("responders", responders_list)],
            )
        };

        Ok(ActionResult {
            text_for_llm,
            row_count: 1,
            citation: Sentence::of(
                CITATION_ADDED_TO_POLICY,
                vec![("name", text(&addition.policy_name))],
            ),
            citation_target: Some(target.clone()),
            card: Some(ActionCard {
                title: "Added to the on-call policy",
                heading: addition.policy_name.clone(),
                kind: "On-call policy",
                line: vec![LinePart::Sentence(card_line)],
                facts: None,
                link: Some(target),
                test_page: Some(json!({
                    "kind": "policy",
                    "policyId": addition.policy_id,
                    "policyName": addition.policy_name
                })),
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn escalation_wait_and_repeat_bounds_match_node() {
        assert_eq!(read_after_minutes(&obj(json!({}))), None);
        assert_eq!(
            read_after_minutes(&obj(json!({ "afterMinutes": 0 }))),
            Some(1)
        );
        assert_eq!(
            read_after_minutes(&obj(json!({ "afterMinutes": 5.6 }))),
            Some(6)
        );
        assert_eq!(
            read_after_minutes(&obj(json!({ "afterMinutes": 9999 }))),
            Some(MAX_LEVEL_WAIT_IN_MINUTES)
        );

        assert_eq!(read_repeat_times(&obj(json!({}))), 0);
        assert_eq!(read_repeat_times(&obj(json!({ "repeatTimes": 0 }))), 0);
        assert_eq!(read_repeat_times(&obj(json!({ "repeatTimes": 3 }))), 3);
        assert_eq!(read_repeat_times(&obj(json!({ "repeatTimes": 99 }))), 10);
    }

    #[test]
    fn rule_runs_policy_in_service_ignores_archived_policies() {
        let archived_only = obj(json!({
            "_id": Uuid::new_v4().to_string(),
            "onCallDutyPolicies": [
                { "_id": Uuid::new_v4().to_string(), "isArchived": true }
            ]
        }));
        assert!(!rule_runs_policy_in_service(&archived_only));

        let active = obj(json!({
            "_id": Uuid::new_v4().to_string(),
            "onCallDutyPolicies": [
                { "_id": Uuid::new_v4().to_string(), "isArchived": true },
                { "_id": Uuid::new_v4().to_string(), "isArchived": false }
            ]
        }));
        assert!(rule_runs_policy_in_service(&active));
    }

    #[test]
    fn pick_policy_to_add_to_selects_sole_policy_or_matches_by_name_or_id() {
        let p1 = PolicySummary {
            id: Uuid::new_v4(),
            name: "Primary".to_string(),
        };
        let p2 = PolicySummary {
            id: Uuid::new_v4(),
            name: "Secondary".to_string(),
        };
        assert_eq!(
            pick_policy_to_add_to(None, std::slice::from_ref(&p1)).map(|p| p.id),
            Some(p1.id)
        );
        assert!(pick_policy_to_add_to(None, &[p1.clone(), p2.clone()]).is_none());
        assert_eq!(
            pick_policy_to_add_to(Some(" secondary "), &[p1.clone(), p2.clone()]).map(|p| p.id),
            Some(p2.id)
        );
        assert_eq!(
            pick_policy_to_add_to(Some(&p1.id.to_string()), &[p1.clone(), p2]).map(|p| p.id),
            Some(p1.id)
        );
    }

    #[test]
    fn emails_invited_in_plan_extracts_valid_addresses_from_invite_calls() {
        let planned = vec![
            PlannedCall {
                name: INVITE_PEOPLE.to_string(),
                arguments: obj(json!({ "emails": ["Ana@Acme.com", "not-an-email"] })),
            },
            PlannedCall {
                name: SET_UP_PAGING.to_string(),
                arguments: obj(json!({ "emails": ["ignored@acme.com"] })),
            },
        ];
        assert_eq!(emails_invited_in_plan(&planned), vec!["ana@acme.com"]);
    }
}

//! Guided setup action for adding responders to an existing on-call policy.

use super::super::cards::{ActionCard, LinePart};
use super::super::reads::{
    read_as_person, read_member_users, row_id, test_page_offer, TestPageTarget, LIMIT_PER_PROJECT,
};
use super::super::slo::read_names;
use super::super::words::{json_text, list, plain_name, text, CardWords, Sentence};
use super::super::{
    arg_bool, arg_number, arg_string, arg_string_array, create_permissions, update_permissions,
    ActionFailure, ActionResult, Prepared, SetupAction, SetupActionContext, SetupRefusal,
    ToolRefusal,
};
use super::*;
use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, UpdateBy};
use serde_json::{json, Map, Value};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub(super) struct PolicySummary {
    pub(super) id: Uuid,
    pub(super) name: String,
}

#[derive(Debug, Clone)]
pub(super) struct PolicyLevelRead {
    pub(super) id: Uuid,
    pub(super) name: String,
}

pub(super) async fn read_policies_in_service(
    ctx: &SetupActionContext,
) -> Result<Vec<PolicySummary>, DbError> {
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

pub(super) async fn read_policy_levels(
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

pub(super) async fn read_level_members(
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

pub(super) async fn read_my_name(ctx: &SetupActionContext) -> String {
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

pub(super) fn read_level_number(args: &Map<String, Value>) -> usize {
    usize::try_from(arg_number(args, "level", 1, 1, 100)).unwrap_or(1)
}

pub(super) fn pick_policy_to_add_to<'a>(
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

pub(super) fn list_policy_names(policies: &[PolicySummary]) -> String {
    policies
        .iter()
        .take(10)
        .map(|p| format!("\"{}\"", p.name))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn quoted_names(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn everyone_named_paged_already(level: usize, policy_name: &str) -> String {
    format!(
        "Level {level} of the on-call policy \"{policy_name}\" pages everyone named already, so nobody was added again."
    )
}

pub(super) fn paged_there_already(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    format!(
        " {} {} paged at that level already, so they were not added again.",
        quoted_names(names),
        if names.len() == 1 { "is" } else { "are" }
    )
}

pub(super) fn nobody_new_at_level(
    args: &Map<String, Value>,
    policy_name: &str,
    level: usize,
) -> String {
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
pub(super) struct PreparedPolicyAddition {
    pub(super) policy_id: String,
    pub(super) policy_name: String,
    pub(super) level: usize,
    pub(super) rule_id: String,
    pub(super) rule_name: String,
    pub(super) previous_rule_id: String,
    pub(super) after_minutes: i64,
    pub(super) user_ids: Vec<String>,
    pub(super) team_ids: Vec<String>,
    pub(super) people: Vec<String>,
    pub(super) teams: Vec<String>,
    pub(super) invited_emails: Vec<String>,
}

impl PreparedPolicyAddition {
    pub(super) fn is_new_level(&self) -> bool {
        !self.policy_id.is_empty() && self.rule_id.is_empty()
    }
}

pub(super) fn read_prepared_policy_addition(args: &Map<String, Value>) -> PreparedPolicyAddition {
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

pub(super) fn is_unique_violation_of(err: &DbError, index_name: &str) -> bool {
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
                not_run_without_approval: None,
            };
        };
        let Some(policy) = pick_policy_to_add_to(arg_string(&args, "policy"), &policies) else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        let Ok(levels) = read_policy_levels(ctx, policy.id).await else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        let level_number = read_level_number(&args);
        if level_number > levels.len() + 1 {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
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
                not_run_without_approval: None,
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
                ..CardWords::default()
            },
            not_run_without_approval: None,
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

        let applied = if !addition.rule_id.is_empty() {
            add_responders_to_existing_rule(ctx, &addition, &invited, &user_ids, &props).await?
        } else {
            create_new_policy_escalation_level(ctx, policy_uuid, &addition, &user_ids, props)
                .await?
        };

        if !applied.added {
            let mut not_added: Vec<String> = applied
                .failures
                .iter()
                .map(|f| f.trim_end_matches('.').to_string())
                .collect();
            not_added.extend(
                applied
                    .already_there
                    .iter()
                    .map(|name| format!("\"{name}\" is paged at that level already")),
            );
            return Err(ActionFailure::BadData(format!(
                "Nobody was added to the on-call policy \"{}\", as each addition was refused ({}).",
                addition.policy_name,
                not_added.join("; ")
            )));
        }

        let who =
            describe_level_in_english(&applied.people, &applied.teams, &applied.invited_emails);
        let responders_list =
            describe_level_responders(&applied.people, &applied.teams, &applied.invited_emails);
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
        let failures_clause = if applied.failures.is_empty() {
            String::new()
        } else {
            format!(
                " Not added: {}. Say exactly what was not added, and why.",
                applied.failures.join("; ")
            )
        };
        let text_for_llm = format!(
            "{lead}{}{failures_clause} {}",
            paged_there_already(&applied.already_there),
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
            record_seen: None,
        })
    }
}

struct AppliedPolicyAddition {
    added: bool,
    people: Vec<String>,
    teams: Vec<String>,
    invited_emails: Vec<String>,
    already_there: Vec<String>,
    failures: Vec<String>,
}

async fn add_responders_to_existing_rule(
    ctx: &SetupActionContext,
    addition: &PreparedPolicyAddition,
    invited: &[InvitedPerson],
    user_ids: &[String],
    props: &InteractionProps,
) -> Result<AppliedPolicyAddition, ActionFailure> {
    let rule_uuid = Uuid::parse_str(&addition.rule_id).map_err(|_| {
        ActionFailure::BadData("The escalation rule to add to was not found.".to_string())
    })?;
    let (paged_users, paged_teams) = read_level_members(ctx, rule_uuid).await.unwrap_or_default();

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

    let mut already_there: Vec<String> = Vec::new();
    for uid in user_ids {
        if !new_user_ids.iter().any(|u| u == uid) {
            already_there.push(name_of_person(uid));
        }
    }
    for tid in &addition.team_ids {
        if !new_team_ids.iter().any(|t| t == tid) {
            already_there.push(name_of_team(tid));
        }
    }

    let mut added = false;
    let mut failures: Vec<String> = Vec::new();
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

    let people = addition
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
    let teams = addition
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
    let invited_emails = addition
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

    Ok(AppliedPolicyAddition {
        added,
        people,
        teams,
        invited_emails,
        already_there,
        failures,
    })
}

async fn create_new_policy_escalation_level(
    ctx: &SetupActionContext,
    policy_uuid: Uuid,
    addition: &PreparedPolicyAddition,
    user_ids: &[String],
    props: InteractionProps,
) -> Result<AppliedPolicyAddition, ActionFailure> {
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
                        q.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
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
        ActionFailure::Failed("the OnCallDutyPolicyEscalationRule table is not known".to_string())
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

    Ok(AppliedPolicyAddition {
        added: true,
        people: addition.people.clone(),
        teams: addition.teams.clone(),
        invited_emails: addition.invited_emails.clone(),
        already_there: Vec::new(),
        failures: Vec::new(),
    })
}

#[cfg(test)]
#[path = "add_to_policy_coverage_tests.rs"]
mod coverage_tests;

//! Guided setup action for creating a project's first on-call paging policy.

use super::super::cards::{ActionCard, LinePart};
use super::super::ladder::SET_HOW_TO_REACH_ME;
use super::super::reads::{
    create_with_free_name, missing_method_advice, read_setup_records_language, row_id,
    test_page_offer, TestPageTarget,
};
use super::super::slo::read_names;
use super::super::words::{json_text, list, plain_name, text, CardWords, Sentence};
use super::super::{
    arg_bool, create_permissions, update_permissions, ActionFailure, ActionResult, Prepared,
    SetupAction, SetupActionContext, SetupRefusal, ToolRefusal,
};
use super::*;
use crate::tool_serialize::{serialize_rows, HIDE_ALL};
use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Map, Value};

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

        let mut row = vec![
            ("id", json!(policy_id)),
            ("name", json!(policy_name)),
            ("pagesThePersonAsking", json!(includes_me)),
            (
                "otherPeoplePaged",
                json!(responders.other_people.join(", ")),
            ),
            ("teamsPaged", json!(responders.paged_teams.join(", "))),
            ("runsFor", json!("every new incident and alert")),
        ];
        if done.second_level {
            let next = describe_level_in_english(
                &escalation.people,
                &escalation.teams,
                &escalation.invited_emails,
            );
            row.push(("pagesNext", json!(next)));
            row.push(("afterMinutes", json!(escalation.after_minutes)));
        }
        if done.repeat_times > 0 {
            row.push(("startsOverUpTo", json!(done.repeat_times)));
        }

        let text_for_llm = format!(
            "Created the on-call policy \"{policy_name}\". Its first escalation rule pages {}, and two on-call rules run it for every new incident and alert, so every monitor that opens one pages them.{} How a page reaches each person is their own notification rules and verified methods (Notification Methods) - and, only on a self-hosted server set to page them before they are verified, an SMS or call number an admin added that is not verified yet. {} {}\n{}",
            paged_names.join(", "),
            describe_levels_done_in_english(&escalation, &done),
            missing_method_advice(ctx),
            test_page_offer(ctx, TestPageTarget::Policy),
            serialize_rows(&[row], HIDE_ALL).text,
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
            record_seen: None,
        })
    }
}

/*
 * ---------------------------------------------------------------------------
 * add_to_on_call_policy
 * ---------------------------------------------------------------------------
 */

#[cfg(test)]
#[path = "set_up_paging_tests.rs"]
mod coverage_tests;

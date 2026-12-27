//! OneUptime AI proposes the fix of each group of issues one mistake made, under the project's AI
//! rules (Node's `Server/Utils/AI/DataSecurity/DataSecurityIssueGroupProposals.ts` at
//! `9d77202ce4e`, `#10370`).

use super::decision::{DecisionEntry, DecisionReason};
use super::engine::{
    match_rules, read_data_types, read_rule_subject, read_rules, read_switches, RuleSubject,
};
use super::facts::sha256_hex;
use super::group_names::describe_issue_group_cause;
use super::group_timelines::{on_proposed, read_waiting_issue_ids};
use super::plan::{
    decide_work, without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind,
    RulesRead, Work, WorkDecision, WorkRules, ASKS_A_PERSON,
};
use super::proposals::{
    count_changes_without_asking_this_hour, propose as propose_change, PlannedChange, Proposal,
};
use crate::data_security::checks::check_of;
use crate::data_security::group_fix::{
    get_issue_group_cloud_action_list, GroupCloudAction, GroupCloudPlan, GroupFixDesk,
    GroupFixMember, GroupFixPart, GroupFixStore, GroupPullRequestLocation, GroupPullRequestPlan,
    LeftOutReason, LeftOutStore, StoredIssueGroup,
};
use crate::data_security::grouper::GroupingOutcome;
use crate::data_security::grouping::GroupFacts;
use crate::data_security::jobs::GROUP_ISSUES_JOB;
use crate::data_security::response::actions::{
    describe_response_action, EXPOSURE_RESPONSE_ACTIONS,
};
use chrono::{DateTime, Utc};
use ou_ai::closed_loop::held_levels::held_at_manual;
use ou_ai::code_task::CodeTaskApiState;
use ou_code_host::task_type::CodeFixTaskType;
use ou_database_agent::js::utf16_prefix;
use ou_db_pg::{InteractionProps, PgRow};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::DashboardUrl;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most stores a proposal's preview names before counting the rest (`MAX_PREVIEW_STORES`).
const MAX_PREVIEW_STORES: usize = 20;

/// `getIssueGroupPlanKey`: what makes a part's proposal the same.
pub fn issue_group_plan_key(
    kind: ProposalKind,
    group_id: &str,
    store_ids: &[String],
    extra: Option<&str>,
) -> String {
    let mut sorted: Vec<String> = store_ids.iter().map(|id| id.to_lowercase()).collect();
    sorted.sort();
    let prefix = if kind == ProposalKind::FixIssueGroupInCode {
        "group-code"
    } else {
        "group-cloud"
    };
    let hash = sha256_hex(&format!(
        "{group_id}\n{}\n{}",
        sorted.join(","),
        extra.unwrap_or_default()
    ));
    format!("{prefix}:{}", &hash[..24])
}

fn preview_stores(stores: &[GroupFixStore]) -> String {
    let mut lines: Vec<String> = stores
        .iter()
        .take(MAX_PREVIEW_STORES)
        .map(
            |store| match store.region.as_deref().filter(|r| !r.is_empty()) {
                Some(region) => FeedMarkdown::template(
                    &["- **", "** (", ")"],
                    &[MarkdownArg::Text(&store.name), MarkdownArg::Text(region)],
                )
                .as_str()
                .to_string(),
                None => FeedMarkdown::template(&["- **", "**"], &[MarkdownArg::Text(&store.name)])
                    .as_str()
                    .to_string(),
            },
        )
        .collect();
    let more = stores.len().saturating_sub(lines.len());
    if more > 0 {
        let more_s = more.to_string();
        lines.push(
            FeedMarkdown::template(&["- …and ", " more"], &[MarkdownArg::Text(&more_s)])
                .as_str()
                .to_string(),
        );
    }
    lines.join("\n")
}

/// `describeCloudActions`: what the one approval does, kind by kind.
pub fn describe_cloud_actions(actions: &[GroupCloudAction]) -> Vec<String> {
    if let [only] = actions {
        let desc = describe_response_action(only.action, Some(&only.kind));
        let heading = FeedMarkdown::template(
            &[
                "**",
                "** on each of these stores, through its cloud connection. ",
                "",
            ],
            &[
                MarkdownArg::Text(only.action.as_str()),
                MarkdownArg::Text(desc),
            ],
        )
        .as_str()
        .to_string();
        return vec![heading, String::new(), preview_stores(&only.stores)];
    }

    let mut lines = vec![
        "One approval makes each kind of store's own change, through its cloud connection:"
            .to_string(),
    ];
    for entry in actions {
        let desc = describe_response_action(entry.action, Some(&entry.kind));
        let line = if entry.stores.len() == 1 {
            let kind_word = if entry.kind.is_empty() {
                "store"
            } else {
                &entry.kind
            };
            FeedMarkdown::template(
                &["**", "** on the ", " below. ", ""],
                &[
                    MarkdownArg::Text(entry.action.as_str()),
                    MarkdownArg::Text(kind_word),
                    MarkdownArg::Text(desc),
                ],
            )
            .as_str()
            .to_string()
        } else {
            let count_s = entry.stores.len().to_string();
            let kind_word = if entry.kind.is_empty() {
                "stores"
            } else {
                &entry.kind
            };
            FeedMarkdown::template(
                &["**", "** on each of the ", " ", " below. ", ""],
                &[
                    MarkdownArg::Text(entry.action.as_str()),
                    MarkdownArg::Text(&count_s),
                    MarkdownArg::Text(kind_word),
                    MarkdownArg::Text(desc),
                ],
            )
            .as_str()
            .to_string()
        };
        lines.push(String::new());
        lines.push(line);
        lines.push(String::new());
        lines.push(preview_stores(&entry.stores));
    }
    lines
}

const fn left_out_words(reason: LeftOutReason) -> &'static str {
    match reason {
        LeftOutReason::PublicByDesign => "marked Public By Design",
        LeftOutReason::FixWouldBreak => {
            "OneUptime AI's analysis says the fix would break what uses it; a person may tick it in"
        }
        LeftOutReason::NothingToRun => {
            "nothing Data Security can run fixes this check on it: fix it in its console"
        }
        LeftOutReason::NotThroughACloud => "not found through a cloud connection",
        LeftOutReason::ConnectionGone => "its cloud connection is gone or turned off",
        LeftOutReason::ResponseOff => "its cloud connection's Data security response is off",
    }
}

async fn decide_fix_work(
    pool: &PgPool,
    project_id: Uuid,
    member: &GroupFixMember,
    rules: Option<&[PgRow]>,
    category_of: &HashMap<String, String>,
) -> Option<(WorkDecision, WorkRules)> {
    let rules = rules?;
    let rules = if rules.is_empty() {
        Some(RulesRead::default())
    } else {
        let rule_issue = read_rule_subject(
            pool,
            project_id,
            RuleSubject {
                check_id: &member.check_id,
                check_group: &member.check_group,
                severity: &member.severity,
                data_type_ids: &member.data_type_ids,
                sensitivity: member.store_sensitivity.as_deref().unwrap_or_default(),
                kind: member.store_kind.as_deref().unwrap_or_default(),
                provider: member.store_provider.as_deref().unwrap_or_default(),
                environment: member.store_environment.as_deref().unwrap_or_default(),
                label_ids: &member.store_label_ids,
                service_id: member.store_service_id,
            },
            category_of,
        )
        .await
        .ok()?;
        match_rules(project_id, rules, &rule_issue)
    };
    let plan = decide_work(true, true, rules, Some(&member.severity));
    if plan.skip.is_some() {
        None
    } else {
        Some((plan.work(Work::Fix).clone(), plan.rules_of(Work::Fix)))
    }
}

struct GroupProposalEnv<'a> {
    deps: &'a ExecutorDeps,
    dashboard: &'a DashboardUrl,
    code_tasks: Option<&'a CodeTaskApiState>,
    clouds: Option<&'a Clouds>,
    project_id: Uuid,
    now: DateTime<Utc>,
}

struct GroupProposalSpec<'a> {
    group_id: Uuid,
    kind: ProposalKind,
    change: &'a PlannedChange,
    work: &'a WorkDecision,
    verdict: super::plan::WithoutAskingVerdict,
    risk_score: i64,
}

async fn propose_and_tell(
    env: &GroupProposalEnv<'_>,
    spec: &GroupProposalSpec<'_>,
) -> Result<DecisionEntry, String> {
    let GroupProposalEnv {
        deps,
        dashboard,
        code_tasks,
        clouds,
        project_id,
        now,
    } = *env;
    let GroupProposalSpec {
        group_id,
        kind,
        change,
        work,
        verdict,
        risk_score,
    } = *spec;
    let told_already = read_waiting_issue_ids(&deps.pool, project_id, group_id, kind).await;
    let entry = propose_change(
        deps,
        Proposal {
            project_id,
            issue: None,
            data_store_id: None,
            group_id: Some(group_id),
            kind,
            change,
            work,
            verdict,
            risk_score: Some(risk_score),
            now,
            code_tasks,
            clouds,
        },
    )
    .await?;
    if entry.reason == DecisionReason::Proposed {
        if let Some(proposal_id) = entry.proposal_id.as_deref() {
            on_proposed(
                &deps.service,
                &deps.pool,
                dashboard,
                project_id,
                proposal_id,
                kind,
                &change.plan,
                group_id,
                &told_already,
            )
            .await;
        }
    }
    Ok(entry)
}

fn build_pull_request_group_change(
    gid: &str,
    pr: &GroupPullRequestPlan,
    loc: &GroupPullRequestLocation,
    check_title: &str,
    cause: &str,
) -> PlannedChange {
    let store_ids: Vec<String> = pr.stores.iter().map(|s| s.data_store_id.clone()).collect();
    let issue_ids: Vec<String> = pr.stores.iter().map(|s| s.issue_id.clone()).collect();
    let count_s = pr.stores.len().to_string();
    let code_kind = pr.code_kind.as_deref().unwrap_or("infrastructure");
    let header = if loc.paths.is_empty() {
        FeedMarkdown::template(
            &[
                "One pull request to the ",
                " code in **",
                "**, changing the setting every store below takes, rather than each store's resource:",
            ],
            &[
                MarkdownArg::Text(code_kind),
                MarkdownArg::Text(&loc.repository_name),
            ],
        )
    } else {
        let path_args: Vec<MarkdownArg<'_>> = loc
            .paths
            .iter()
            .map(|p| MarkdownArg::Text(p.as_str()))
            .collect();
        let paths_joined = FeedMarkdown::join(&path_args, ", ");
        FeedMarkdown::template(
            &[
                "One pull request to the ",
                " code in **",
                "** (",
                "), changing the setting every store below takes, rather than each store's resource:",
            ],
            &[
                MarkdownArg::Text(code_kind),
                MarkdownArg::Text(&loc.repository_name),
                MarkdownArg::Markdown(&paths_joined),
            ],
        )
    };
    let title_raw = format!(
        "Fix the cause of {} issues in one pull request: {cause}",
        pr.stores.len()
    );
    PlannedChange {
        title: utf16_prefix(&title_raw, 500).to_string(),
        change_markdown: [
            header.as_str().to_string(),
            String::new(),
            preview_stores(&pr.stores),
        ]
        .join("\n"),
        reason_markdown: FeedMarkdown::template(
            &[
                "These ",
                " stores fail the same check, **",
                "**, and share one cause: ",
                ". One change to the code that declares them fixes every one.",
            ],
            &[
                MarkdownArg::Text(&count_s),
                MarkdownArg::Text(check_title),
                MarkdownArg::Text(cause),
            ],
        )
        .as_str()
        .to_string(),
        proof_markdown: "Each issue resolves on its own once its check passes, after the pull request is merged and applied.".to_string(),
        undo_markdown: "A pull request merges nothing by itself: close it in Code, or on its repository, to undo this.".to_string(),
        plan: json!({
            "groupId": gid,
            "repositoryId": loc.repository_id,
            "storeIds": store_ids,
            "issueIds": issue_ids,
        }),
        plan_key: issue_group_plan_key(
            ProposalKind::FixIssueGroupInCode,
            gid,
            &store_ids,
            Some(&loc.repository_id),
        ),
        safety: Some(ChangeSafety::OpensPullRequest),
        meets_default_conditions: false,
        can_run_without_asking: None,
        is_named_by_rule: false,
    }
}

fn build_cloud_group_change(
    gid: &str,
    cloud: &GroupCloudPlan,
    left_out_all: &[LeftOutStore],
    check_title: &str,
    cause: &str,
) -> (PlannedChange, ChangeSafety) {
    let action_list = get_issue_group_cloud_action_list(cloud);
    let safety = if action_list
        .iter()
        .any(|a| EXPOSURE_RESPONSE_ACTIONS.contains(a))
    {
        ChangeSafety::ChangesAccess
    } else {
        ChangeSafety::ChangesCloudSettings
    };
    let left_out: Vec<&LeftOutStore> = left_out_all
        .iter()
        .filter(|s| s.part == GroupFixPart::Cloud)
        .collect();
    let action_names: Vec<&str> = action_list.iter().map(|a| a.as_str()).collect();
    let title_raw = format!(
        "{} on {} stores made in the console, one cause: {cause}",
        action_names.join(" and "),
        cloud.stores.len()
    );
    let mut change_lines = describe_cloud_actions(&cloud.actions);
    if !left_out.is_empty() {
        change_lines.push(String::new());
        change_lines.push("Left out:".to_string());
        for s in left_out.iter().take(MAX_PREVIEW_STORES) {
            change_lines.push(
                FeedMarkdown::template(
                    &["- **", "**: ", ""],
                    &[
                        MarkdownArg::Text(&s.name),
                        MarkdownArg::Text(left_out_words(s.reason)),
                    ],
                )
                .as_str()
                .to_string(),
            );
        }
    }
    let count_s = cloud.stores.len().to_string();
    let reason_markdown = if action_list.len() > 1 {
        FeedMarkdown::template(
            &[
                "These ",
                " stores fail the same check, **",
                "**, and share one cause: ",
                ". They were made in the console, so one approval changes each of them, each kind of store with its own change.",
            ],
            &[
                MarkdownArg::Text(&count_s),
                MarkdownArg::Text(check_title),
                MarkdownArg::Text(cause),
            ],
        )
    } else {
        FeedMarkdown::template(
            &[
                "These ",
                " stores fail the same check, **",
                "**, and share one cause: ",
                ". They were made in the console, so one approval changes each of them.",
            ],
            &[
                MarkdownArg::Text(&count_s),
                MarkdownArg::Text(check_title),
                MarkdownArg::Text(cause),
            ],
        )
    }
    .as_str()
    .to_string();

    let store_ids: Vec<String> = cloud
        .stores
        .iter()
        .map(|s| s.data_store_id.clone())
        .collect();
    let issue_ids: Vec<String> = cloud.stores.iter().map(|s| s.issue_id.clone()).collect();
    let left_out_ids: Vec<String> = left_out.iter().map(|s| s.data_store_id.clone()).collect();
    let actions_json: Vec<Value> = cloud
        .actions
        .iter()
        .map(|entry| {
            json!({
                "action": entry.action.as_str(),
                "kind": entry.kind,
                "storeIds": entry.stores.iter().map(|s| s.data_store_id.clone()).collect::<Vec<_>>(),
                "issueIds": entry.stores.iter().map(|s| s.issue_id.clone()).collect::<Vec<_>>(),
            })
        })
        .collect();
    let extra = if action_names.len() > 1 {
        let mut sorted = action_names.clone();
        sorted.sort_unstable();
        sorted.join(",")
    } else {
        action_names
            .first()
            .copied()
            .unwrap_or_default()
            .to_string()
    };

    let change = PlannedChange {
        title: utf16_prefix(&title_raw, 500).to_string(),
        change_markdown: change_lines.join("\n"),
        reason_markdown,
        proof_markdown: "Each store is checked again right after, and its issue resolves on its own once its check passes.".to_string(),
        undo_markdown: "Data Security does not set a cloud setting back by itself: each store's timeline says what was changed, to set it back in its console.".to_string(),
        plan: json!({
            "groupId": gid,
            "action": cloud.action.as_str(),
            "actions": actions_json,
            "storeIds": store_ids,
            "issueIds": issue_ids,
            "leftOutStoreIds": left_out_ids,
        }),
        plan_key: issue_group_plan_key(
            ProposalKind::FixIssueGroupInCloud,
            gid,
            &store_ids,
            Some(&extra),
        ),
        safety: Some(safety),
        meets_default_conditions: false,
        can_run_without_asking: None,
        is_named_by_rule: false,
    };
    (change, safety)
}

async fn propose_for_group(
    env: &GroupProposalEnv<'_>,
    group: &StoredIssueGroup,
    rules: Option<&[PgRow]>,
    category_of: &HashMap<String, String>,
    require_two_approvals: bool,
) -> Result<usize, String> {
    let GroupProposalEnv {
        deps,
        dashboard,
        code_tasks,
        clouds,
        project_id,
        now,
    } = *env;
    let previous = deps.env.previous_encryption_secret();
    let desk = GroupFixDesk {
        service: &deps.service,
        pool: &deps.pool,
        code_tasks,
        clouds,
        secrets: (deps.service.encryption_secret(), previous.as_deref()),
        dashboard,
        now,
    };
    let members = desk
        .read_members(project_id, group.id)
        .await
        .map_err(|e| e.to_string())?;
    if members.is_empty() {
        return Ok(0);
    }
    let riskiest = members
        .iter()
        .max_by_key(|m| m.risk_score)
        .ok_or_else(|| "no members".to_string())?;
    let Some((work, rules)) =
        decide_fix_work(&deps.pool, project_id, riskiest, rules, category_of).await
    else {
        return Ok(0);
    };
    if work.autonomy == Autonomy::Off {
        return Ok(0);
    }
    let root = InteractionProps::root();
    let plan = desk
        .plan_of(project_id, group, &members, &root, false)
        .await
        .map_err(|e| e.to_string())?;
    let Some(facts) = GroupFacts::read(group.facts.as_ref()) else {
        return Ok(0);
    };
    let check_title = check_of(&facts.check_id)
        .map(|c| c.title)
        .unwrap_or(facts.check_id.as_str());
    let cause = describe_issue_group_cause(&facts);
    let risk_score = i64::from(members.iter().map(|m| m.risk_score).max().unwrap_or(0));
    let changes_without_asking_this_hour =
        count_changes_without_asking_this_hour(&deps.pool, project_id, now)
            .await
            .map_err(|e| e.to_string())?;

    let mut proposed = 0usize;
    let gid = group.id.to_string();

    // 1. Pull request part: only where grouping found the code, and none is on its way.
    if let Some(pr) = &plan.pull_request {
        let is_on_its_way = pr
            .existing
            .as_ref()
            .and_then(|e| e.get("state"))
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s, "writing" | "opened" | "waiting"));
        if let (Some(loc), false, false) = (&pr.location, pr.stores.is_empty(), is_on_its_way) {
            let mut change = build_pull_request_group_change(&gid, pr, loc, check_title, &cause);
            if let Some(plan) = change.plan.as_object_mut() {
                rules.starting().keep_in(plan);
            }
            let mut verdict = without_asking_verdict(&ChangeFacts {
                work: &work,
                safety: ChangeSafety::OpensPullRequest,
                meets_default_conditions: false,
                can_run_without_asking: true,
                is_named_by_rule: false,
                require_two_approvals_for_riskier_changes: require_two_approvals,
                changes_without_asking_this_hour,
            });
            if verdict.run_without_asking {
                let kind = CodeFixTaskType::FixInfrastructureCode;
                let repository = Uuid::parse_str(&loc.repository_id).ok();
                let held = held_at_manual(&deps.pool, project_id, kind, repository)
                    .await
                    .map_err(|error| error.to_string())?;
                if held.is_some() {
                    verdict = ASKS_A_PERSON;
                }
            }
            propose_and_tell(
                env,
                &GroupProposalSpec {
                    group_id: group.id,
                    kind: ProposalKind::FixIssueGroupInCode,
                    change: &change,
                    work: &work,
                    verdict,
                    risk_score,
                },
            )
            .await?;
            proposed += 1;
        }
    }

    // 2. One approval for console stores: always asks.
    if let Some(cloud) = &plan.cloud {
        if !cloud.stores.is_empty() {
            let (change, safety) =
                build_cloud_group_change(&gid, cloud, &plan.left_out, check_title, &cause);
            let verdict = without_asking_verdict(&ChangeFacts {
                work: &work,
                safety,
                meets_default_conditions: false,
                can_run_without_asking: true,
                is_named_by_rule: false,
                require_two_approvals_for_riskier_changes: require_two_approvals,
                changes_without_asking_this_hour,
            });
            propose_and_tell(
                env,
                &GroupProposalSpec {
                    group_id: group.id,
                    kind: ProposalKind::FixIssueGroupInCloud,
                    change: &change,
                    work: &work,
                    verdict,
                    risk_score,
                },
            )
            .await?;
            proposed += 1;
        }
    }

    Ok(proposed)
}

/// What a run did that takes the groups of a project, or its services, in turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProposedInTurn {
    /// How many fixes were proposed.
    pub proposed: usize,
    /// How many of them its time did not reach. The next run goes on with them.
    pub left: usize,
}

/// Proposes the fixes of all the groups a grouping left open: first of those it changed, then of
/// the others, from after the one the project's last run came to. Past `deadline` it stops, and
/// the next run goes on there.
pub async fn propose_in_turn(
    deps: &ExecutorDeps,
    code_tasks: Option<&CodeTaskApiState>,
    clouds: Option<&Clouds>,
    project_id: Uuid,
    grouped: &GroupingOutcome,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> ProposedInTurn {
    let changed: HashSet<Uuid> = grouped.changed_group_ids.iter().copied().collect();
    let (first, others): (Vec<Uuid>, Vec<Uuid>) = grouped
        .open_group_ids
        .iter()
        .copied()
        .partition(|id| changed.contains(id));
    let turn = format!("{GROUP_ISSUES_JOB}:{project_id}");
    let last = read_cursor(deps.cache.as_ref(), &turn).await;
    let others = order_for_rotation(others, |id| Some(id.to_string()), last.as_deref());
    let mut done = ProposedInTurn {
        proposed: 0,
        left: first.len() + others.len(),
    };
    for id in first {
        if deadline.has_passed() {
            break;
        }
        done.proposed += propose_for_groups(deps, code_tasks, clouds, project_id, &[id], now).await;
        done.left -= 1;
    }
    let mut rotation = RotationRun::new(deps.cache.as_ref(), &turn);
    for (key, id) in others {
        if !rotation.begin(&key, deadline).await {
            break;
        }
        done.proposed += propose_for_groups(deps, code_tasks, clouds, project_id, &[id], now).await;
        done.left -= 1;
    }
    if done.left > 0 {
        tracing::warn!(
            %project_id,
            left = done.left,
            "DataSecurity AI: the time of this run is over; the next one proposes the fixes of the issue groups that are left"
        );
    }
    done
}

/// `DataSecurityIssueGroupProposals.proposeForGroups`: proposes each group's fix while automatic
/// Data Security AI is on. Never throws.
pub async fn propose_for_groups(
    deps: &ExecutorDeps,
    code_tasks: Option<&CodeTaskApiState>,
    clouds: Option<&Clouds>,
    project_id: Uuid,
    group_ids: &[Uuid],
    now: DateTime<Utc>,
) -> usize {
    if group_ids.is_empty() {
        return 0;
    }
    let switches = match read_switches(&deps.pool, project_id).await {
        Ok(Some(switches)) if switches.are_on() => switches,
        Ok(_) => return 0,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not propose the fixes of project {project_id}'s issue groups: {error}"
            );
            return 0;
        }
    };

    let rows = match sqlx::query(
        r#"SELECT "_id", "groupKey", "checkId", "cause", "facts", "name",
                  "issueCount", "openIssueCount", "codeTaskId"
           FROM "DataSecurityIssueGroup"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(group_ids)
    .fetch_all(&deps.pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not propose the fixes of project {project_id}'s issue groups: {error}"
            );
            return 0;
        }
    };

    // Preserve caller ordering.
    let mut by_id: HashMap<Uuid, StoredIssueGroup> = HashMap::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        by_id.insert(
            id,
            StoredIssueGroup {
                id,
                group_key: row
                    .try_get::<Option<String>, _>("groupKey")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                check_id: row
                    .try_get::<Option<String>, _>("checkId")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                cause: row
                    .try_get::<Option<String>, _>("cause")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                facts: row.try_get("facts").ok().flatten(),
                name: row.try_get("name").ok().flatten(),
                issue_count: row
                    .try_get::<Option<i32>, _>("issueCount")
                    .ok()
                    .flatten()
                    .unwrap_or(0),
                open_issue_count: row
                    .try_get::<Option<i32>, _>("openIssueCount")
                    .ok()
                    .flatten()
                    .unwrap_or(0),
                code_task_id: row.try_get("codeTaskId").ok().flatten(),
            },
        );
    }

    let rules = read_rules(&deps.pool, project_id).await;
    let category_of = if rules.as_ref().is_some_and(|r| !r.is_empty()) {
        match read_data_types(&deps.pool, project_id).await {
            Ok((_, categories)) => categories,
            Err(error) => {
                tracing::error!(
                    "DataSecurity AI: could not propose the fixes of project {project_id}'s issue groups: {error}"
                );
                return 0;
            }
        }
    } else {
        HashMap::new()
    };
    let dashboard = DashboardUrl::from_env(&deps.env);
    let env = GroupProposalEnv {
        deps,
        dashboard: &dashboard,
        code_tasks,
        clouds,
        project_id,
        now,
    };
    let mut proposed = 0usize;
    for group_id in group_ids {
        let Some(group) = by_id.get(group_id) else {
            continue;
        };
        if group.open_issue_count <= 0 {
            continue;
        }
        match propose_for_group(
            &env,
            group,
            rules.as_deref(),
            &category_of,
            switches.require_two_approvals,
        )
        .await
        {
            Ok(n) => proposed += n,
            Err(error) => tracing::error!(
                "DataSecurity AI: could not propose the fix of issue group {}: {error}",
                group.id
            ),
        }
    }
    proposed
}

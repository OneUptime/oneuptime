//! The owner rules OneUptime AI proposes (Node's
//! `Server/Utils/AI/DataSecurity/DataStoreOwnerRuleProposals.ts`, with `buildRule` of
//! `Actions/CreateOwnerRuleAction.ts` and `previewRule` of `DataStoreOwnerRuleEngineService.ts`, at
//! `9d77202ce4e`): one look over the project's proposed owners, a few minutes after a store's are
//! proposed.
//!
//! 1. The owners proposed for each store - still waiting, or approved - and the facts of the store
//!    a rule could say: the cloud tags its owners rest on, the start of its name.
//! 2. The facts three or more stores' owners rest on, uncontested ([`super::rule_groups`]).
//! 3. A rule the project has already, matching the same and adding the same owners, needs no
//!    proposal.
//! 4. What the rule engine says each rule would do now: how many stores it matches, and how many
//!    of those have owners already.
//! 5. The proposal (`CreateOwnerRule`), for no one issue: it always asks, and the same rule is
//!    never proposed twice - nor again once dismissed.
//!
//! Plain code: OneUptime AI's part is the stores' owners, which this only reads. Never fails.

use super::proposal::{
    list_owner_names, owners_key, read_named_owners, EvidenceSource, NamedOwner, OwnerKind,
    OwnerRef, OwnersPlan, RulePattern, RulePlan, RulePreview,
};
use super::reader::owned_store_ids;
use super::rule_groups::{rule_groups, GroupStore, RuleGroup};
use crate::data_security::ai::decision::DecisionReason;
use crate::data_security::ai::engine::read_switches;
use crate::data_security::ai::facts::sha256_hex;
use crate::data_security::ai::plan::{
    without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind, WorkDecision,
};
use crate::data_security::ai::proposals::{propose, PlannedChange, Proposal};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::resource_rules::{matches_rule, ruled_resource};
use ou_model_hooks::rule_evaluation::RuleEvaluation;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The most store owner proposals one look reads (`MAX_PROPOSALS_READ`).
const MAX_PROPOSALS_READ: i64 = 2000;
/// The most stores a rule's preview names (`MAX_PREVIEW_STORE_NAMES`).
const MAX_PREVIEW_STORE_NAMES: usize = 5;
/// The most rows of one kind read for a project (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// `getOwnerRulePlanKey`: what makes two owner rule proposals the same - the fact and the owners.
pub fn owner_rule_plan_key(group: &RuleGroup) -> String {
    let refs: Vec<&OwnerRef> = group.owners.iter().map(|owner| &owner.owner).collect();
    let key = sha256_hex(&format!("{}\n{}", group.fact.key(), owners_key(refs)));
    format!("owner-rule:{}", &key[..16])
}

/// `getOwnerRuleName`: who owns which stores, as Settings > Owner Rules lists it.
pub fn owner_rule_name(group: &RuleGroup) -> String {
    let names: Vec<&str> = group
        .owners
        .iter()
        .map(|owner| owner.name.as_str())
        .collect();
    let verb = if group.owners.len() == 1 {
        "owns"
    } else {
        "own"
    };
    utf16_prefix(
        &format!(
            "{} {verb} stores {}",
            list_owner_names(&names),
            group.fact.describe()
        ),
        100,
    )
    .to_string()
}

/// `readGroupStore`: a store's proposed owners, as the rules read them.
pub fn read_group_store(
    plan: Option<&Value>,
    result: Option<&Value>,
    status: &str,
) -> Option<GroupStore> {
    let plan = OwnersPlan::read(plan)?;
    // What a person approved after changing it is what the store's owners are: those rest on no
    // evidence of the plan's, so no tag.
    let approved = if status == "Applied"
        && result.and_then(|result| result.get("changedBeforeApproving"))
            == Some(&Value::Bool(true))
    {
        read_named_owners(result.and_then(|result| result.get("approvedOwners")))
    } else {
        Vec::new()
    };
    let is_changed = !approved.is_empty();
    let owners = if is_changed {
        approved
    } else {
        plan.owners
            .iter()
            .map(|owner| NamedOwner {
                owner: OwnerRef {
                    kind: owner.kind,
                    id: owner.id.clone(),
                },
                name: owner.name.clone(),
            })
            .collect()
    };
    let rests_on_tag_fact_keys = if is_changed {
        Vec::new()
    } else {
        plan.evidence
            .iter()
            .filter(|item| {
                item.source == Some(EvidenceSource::CloudTag)
                    && plan.rests_on.contains(&item.id)
                    && item.tag_key.is_some()
                    && item.tag_value.is_some()
            })
            .map(|item| {
                super::proposal::RuleFact::CloudTag {
                    key: item.tag_key.clone().unwrap_or_default(),
                    value: item.tag_value.clone().unwrap_or_default(),
                }
                .key()
            })
            .collect()
    };
    Some(GroupStore {
        data_store_id: plan.data_store_id,
        data_store_name: plan.data_store_name,
        owners,
        facts: plan.rule_facts,
        rests_on_tag_fact_keys,
    })
}

/// An owner rule the project has, as [`has_rule_for`] compares it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRule {
    /// Its cloud tag pattern.
    pub cloud_tag_pattern: String,
    /// Its name pattern.
    pub name_regex_pattern: String,
    /// The people it adds, lower case.
    pub user_ids: Vec<String>,
    /// The teams it adds, lower case.
    pub team_ids: Vec<String>,
}

/// `hasRuleFor`: whether the project has a rule that matches the same and adds these owners.
pub fn has_rule_for(rules: &[OwnerRule], group: &RuleGroup) -> bool {
    let pattern = group.fact.pattern();
    rules.iter().any(|rule| {
        let same_pattern = match &pattern.cloud_tag_pattern {
            Some(wanted) => {
                js_trim(&rule.cloud_tag_pattern).to_lowercase() == wanted.to_lowercase()
            }
            None => {
                js_trim(&rule.name_regex_pattern).to_lowercase()
                    == pattern
                        .name_regex_pattern
                        .clone()
                        .unwrap_or_default()
                        .to_lowercase()
            }
        };
        same_pattern
            && group.owners.iter().all(|owner| {
                let ids = match owner.owner.kind {
                    OwnerKind::User => &rule.user_ids,
                    OwnerKind::Team => &rule.team_ids,
                };
                ids.contains(&owner.owner.id.to_lowercase())
            })
    })
}

/// Joins the parts that say something, a blank line apart.
fn paragraphs(parts: &[MarkdownText]) -> String {
    let kept: Vec<MarkdownArg<'_>> = parts
        .iter()
        .filter(|part| !part.is_empty())
        .map(MarkdownArg::Markdown)
        .collect();
    FeedMarkdown::join(&kept, "\n\n").as_str().to_string()
}

/// `toOwnerRuleChange`: what a proposed rule changes, as its proposal shows it.
pub fn to_owner_rule_change(plan: &RulePlan, data_store_names: &[String]) -> PlannedChange {
    let names = list_owner_names(
        &plan
            .owners
            .iter()
            .map(|owner| owner.name.as_str())
            .collect::<Vec<_>>(),
    );
    let one = plan.owners.len() == 1;
    let fact = plan.fact.describe();
    let pattern = plan
        .pattern
        .cloud_tag_pattern
        .clone()
        .or_else(|| plan.pattern.name_regex_pattern.clone())
        .unwrap_or_default();
    let matching = plan.preview.matching_stores;
    let already = plan.preview.already_owned;
    let code = FeedMarkdown::code(&pattern);
    let (matching_text, already_text, stores_count) = (
        matching.to_string(),
        already.to_string(),
        plan.data_store_ids.len().to_string(),
    );
    let bold = |names: &[String]| -> Vec<MarkdownText> {
        names
            .iter()
            .map(|name| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)]))
            .collect()
    };
    let preview_names = bold(&plan.preview.store_names);
    let preview_args: Vec<MarkdownArg<'_>> =
        preview_names.iter().map(MarkdownArg::Markdown).collect();
    let preview_joined = FeedMarkdown::join(&preview_args, ", ");
    let change_markdown = paragraphs(&[
        FeedMarkdown::template(
            &[
                "An owner rule, **",
                "** (",
                " ",
                "): every store ",
                " gets **",
                "** as ",
                ", now and whenever such a store is found. They are told, as owner rules tell the owners they add.",
            ],
            &[
                MarkdownArg::Text(&plan.rule_name),
                MarkdownArg::Text(if plan.pattern.cloud_tag_pattern.is_some() {
                    "cloud tag"
                } else {
                    "store name"
                }),
                MarkdownArg::Markdown(&code),
                MarkdownArg::Text(&fact),
                MarkdownArg::Text(&names),
                MarkdownArg::Text(if one { "an owner" } else { "owners" }),
            ],
        ),
        FeedMarkdown::template(
            &[
                "This rule would set ",
                " as the ",
                " of ",
                " ",
                ", ",
                " of which already ",
                " owners.",
            ],
            &[
                MarkdownArg::Text(&names),
                MarkdownArg::Text(if one { "owner" } else { "owners" }),
                MarkdownArg::Text(&matching_text),
                MarkdownArg::Text(if matching == 1 { "store" } else { "stores" }),
                MarkdownArg::Text(&already_text),
                MarkdownArg::Text(if already == 1 { "has" } else { "have" }),
            ],
        ),
        if plan.preview.store_names.is_empty() {
            FeedMarkdown::as_markdown("")
        } else {
            FeedMarkdown::template(
                &["Among them: ", "."],
                &[MarkdownArg::Markdown(&preview_joined)],
            )
        },
    ]);
    let listed = bold(
        &data_store_names
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>(),
    );
    let listed_args: Vec<MarkdownArg<'_>> = listed.iter().map(MarkdownArg::Markdown).collect();
    let listed = FeedMarkdown::bullet_list(&listed_args, None);
    let reason = FeedMarkdown::template(
        &[
            "OneUptime AI proposed ",
            " as the ",
            " of ",
            " stores, and each of them rests on the same fact: they are ",
            ". A rule says it once, for them and for the next store like them.",
        ],
        &[
            MarkdownArg::Text(&names),
            MarkdownArg::Text(if one { "owner" } else { "owners" }),
            MarkdownArg::Text(&stores_count),
            MarkdownArg::Text(&fact),
        ],
    );
    let reason_markdown = FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&reason),
            MarkdownArg::Markdown(&listed),
        ],
        "\n\n",
    );
    let group = RuleGroup {
        fact: plan.fact.clone(),
        owners: plan.owners.clone(),
        data_store_ids: plan.data_store_ids.clone(),
        data_store_names: data_store_names.to_vec(),
    };
    PlannedChange {
        title: format!(
            "Make {names} the {} of every store {fact}",
            if one { "owner" } else { "owners" }
        ),
        change_markdown,
        reason_markdown: reason_markdown.as_str().to_string(),
        proof_markdown: FeedMarkdown::template(&["The stores' own checks decide: each sensitive store the rule adds owners to is checked again, and the first to pass **Nobody owns this sensitive store** proves it."], &[]).as_str().to_string(),
        undo_markdown: FeedMarkdown::template(&["Undo deletes the rule, and the owners it added when it was approved. Owners it adds to stores found later stay: remove them on each store's Owners page."], &[]).as_str().to_string(),
        plan: plan.to_json(),
        plan_key: owner_rule_plan_key(&group),
        safety: None,
        meets_default_conditions: false,
        can_run_without_asking: None,
        is_named_by_rule: false,
    }
}

/// The rule a pattern makes, as the rule engine matches one (`buildRule`): what it matches -
/// never labels, never conditions of its own.
fn rule_row(pattern: &RulePattern) -> Map<String, Value> {
    let mut rule = Map::new();
    if let Some(cloud_tag_pattern) = &pattern.cloud_tag_pattern {
        rule.insert("cloudTagPattern".to_string(), json!(cloud_tag_pattern));
    }
    if let Some(name_regex_pattern) = &pattern.name_regex_pattern {
        rule.insert("nameRegexPattern".to_string(), json!(name_regex_pattern));
    }
    rule
}

/// A store as a rule's preview reads it: its id, name, description and cloud tags.
type PreviewStoreRow = (Uuid, Option<String>, Option<String>, Option<Value>);

/// An owner rule as [`has_rule_for`] reads it: its patterns, and the people and teams it adds.
type OwnerRuleRow = (Option<String>, Option<String>, Vec<Uuid>, Vec<Uuid>);

/// `getStoresMatchingRule`: the project's stores a rule matches now, as the owner rule engine
/// matches one - every store that is not archived, the newest first - by id and name.
pub async fn stores_matching_rule(
    pool: &PgPool,
    project_id: Uuid,
    pattern: &RulePattern,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    let Some(kind) = ruled_resource("DataStore") else {
        return Ok(Vec::new());
    };
    let rule = rule_row(pattern);
    let stores: Vec<PreviewStoreRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "description", "cloudTags" FROM "DataStore"
           WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let evaluation = RuleEvaluation::of("a data store rule, in a preview", Some(project_id));
    Ok(stores
        .into_iter()
        .filter(|(_, name, description, tags)| {
            let mut resource = Map::new();
            if let Some(name) = name {
                resource.insert("name".to_string(), json!(name));
            }
            if let Some(description) = description {
                resource.insert("description".to_string(), json!(description));
            }
            if let Some(tags) = tags {
                resource.insert("cloudTags".to_string(), tags.clone());
            }
            evaluation.matches(|| matches_rule(kind, &rule, &resource))
        })
        .map(|(id, name, _, _)| (id, name.unwrap_or_default()))
        .collect())
}

/// The project's owner rules, as [`has_rule_for`] compares them.
async fn read_owner_rules(pool: &PgPool, project_id: Uuid) -> Result<Vec<OwnerRule>, sqlx::Error> {
    let rows: Vec<OwnerRuleRow> = sqlx::query_as(
        r#"SELECT rule."cloudTagPattern", rule."nameRegexPattern",
                  ARRAY(SELECT link."userId" FROM "DataStoreOwnerRuleUser" link
                        JOIN "User" person ON person."_id" = link."userId" AND person."deletedAt" IS NULL
                        WHERE link."dataStoreOwnerRuleId" = rule."_id") AS "userIds",
                  ARRAY(SELECT link."teamId" FROM "DataStoreOwnerRuleTeam" link
                        JOIN "Team" team ON team."_id" = link."teamId" AND team."deletedAt" IS NULL
                        WHERE link."dataStoreOwnerRuleId" = rule."_id") AS "teamIds"
           FROM "DataStoreOwnerRule" rule
           WHERE rule."projectId" = $1 AND rule."deletedAt" IS NULL
           ORDER BY rule."createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let lower = |ids: Vec<Uuid>| -> Vec<String> {
        ids.into_iter()
            .map(|id| id.to_string().to_lowercase())
            .collect()
    };
    Ok(rows
        .into_iter()
        .map(
            |(cloud_tag_pattern, name_regex_pattern, users, teams)| OwnerRule {
                cloud_tag_pattern: cloud_tag_pattern.unwrap_or_default(),
                name_regex_pattern: name_regex_pattern.unwrap_or_default(),
                user_ids: lower(users),
                team_ids: lower(teams),
            },
        )
        .collect())
}

/// `DataStoreOwnerRuleProposals.proposeForProject`: the owner rules the project's proposed owners
/// share, proposed. How many. Never fails: what went wrong is logged, and reads as none.
pub async fn propose_owner_rules(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> usize {
    match Box::pin(propose_rules(deps, project_id, now)).await {
        Ok(proposed) => proposed,
        Err(error) => {
            tracing::error!("DataSecurity owners: could not propose the owner rules of project {project_id}: {error}");
            0
        }
    }
}

async fn propose_rules(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<usize, String> {
    let pool = &deps.pool;
    let failed = |error: sqlx::Error| error.to_string();
    // Off, nothing runs and nothing is written.
    let Some(switches) = read_switches(pool, project_id)
        .await
        .map_err(failed)?
        .filter(|switches| switches.are_on())
    else {
        return Ok(0);
    };
    let proposals: Vec<(Option<Value>, Option<Value>, String)> = sqlx::query_as(
        r#"SELECT "plan", "result", "status" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "kind" = $2 AND "status" IN ('Proposed', 'Applied')
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(ProposalKind::SetStoreOwners.as_str())
    .bind(MAX_PROPOSALS_READ)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let stores: Vec<GroupStore> = proposals
        .iter()
        .filter_map(|(plan, result, status)| {
            read_group_store(plan.as_ref(), result.as_ref(), status)
        })
        .collect();
    let groups = rule_groups(&stores);
    if groups.is_empty() {
        return Ok(0);
    }
    let rules = read_owner_rules(pool, project_id).await.map_err(failed)?;
    let work = WorkDecision {
        autonomy: Autonomy::Suggest,
        from_defaults: true,
        rule_id: None,
        rule_name: None,
    };
    let verdict = without_asking_verdict(&ChangeFacts {
        work: &work,
        safety: ChangeSafety::ChangesWhoIsTold,
        meets_default_conditions: false,
        can_run_without_asking: true,
        is_named_by_rule: false,
        require_two_approvals_for_riskier_changes: switches.require_two_approvals,
        changes_without_asking_this_hour: 0,
    });
    let previewed_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut proposed = 0;
    for group in &groups {
        if has_rule_for(&rules, group) {
            continue;
        }
        let pattern = group.fact.pattern();
        let matching = stores_matching_rule(pool, project_id, &pattern)
            .await
            .map_err(failed)?;
        let ids: Vec<Uuid> = matching.iter().map(|(id, _)| *id).collect();
        let owned = owned_store_ids(pool, project_id, &ids)
            .await
            .map_err(failed)?;
        let plan = RulePlan {
            fact: group.fact.clone(),
            rule_name: owner_rule_name(group),
            pattern,
            owners: group.owners.clone(),
            data_store_ids: group.data_store_ids.clone(),
            preview: RulePreview {
                matching_stores: matching.len(),
                already_owned: owned.len(),
                store_names: matching
                    .iter()
                    .take(MAX_PREVIEW_STORE_NAMES)
                    .map(|(_, name)| name.clone())
                    .collect(),
                previewed_at: previewed_at.clone(),
            },
        };
        let change = to_owner_rule_change(&plan, &group.data_store_names);
        let entry = propose(
            deps,
            Proposal {
                project_id,
                issue: None,
                data_store_id: None,
                group_id: None,
                kind: ProposalKind::CreateOwnerRule,
                change: &change,
                work: &work,
                verdict,
                // A rule for more stores waits ahead of one for fewer.
                risk_score: Some(i64::try_from(matching.len().min(100)).unwrap_or(100)),
                now,
                code_tasks: None,
                clouds: None,
            },
        )
        .await?;
        if entry.reason == DecisionReason::Proposed {
            proposed += 1;
        }
    }
    Ok(proposed)
}

#[cfg(test)]
mod tests {
    use super::super::proposal::RuleFact;
    use super::*;

    fn group() -> RuleGroup {
        RuleGroup {
            fact: RuleFact::CloudTag {
                key: "team".to_string(),
                value: "payments".to_string(),
            },
            owners: vec![NamedOwner {
                owner: OwnerRef::team("T1"),
                name: "Payments".to_string(),
            }],
            data_store_ids: vec!["a".to_string(), "b".to_string(), "c".to_string()],
            data_store_names: vec![
                "ledger".to_string(),
                "refunds".to_string(),
                "rates".to_string(),
            ],
        }
    }

    #[test]
    fn a_rule_the_project_has_already_needs_no_proposal() {
        let rules = vec![OwnerRule {
            cloud_tag_pattern: " ^TEAM=payments$ ".to_string(),
            team_ids: vec!["t1".to_string(), "t2".to_string()],
            ..OwnerRule::default()
        }];
        assert!(has_rule_for(&rules, &group()));
        let other_owner = vec![OwnerRule {
            team_ids: vec!["t2".to_string()],
            ..rules[0].clone()
        }];
        assert!(!has_rule_for(&other_owner, &group()));
        assert_eq!(
            owner_rule_name(&group()),
            "Payments owns stores tagged team=payments"
        );
    }

    #[test]
    fn the_rule_says_what_it_matches_what_it_would_do_and_why() {
        let group = group();
        let plan = RulePlan {
            fact: group.fact.clone(),
            rule_name: owner_rule_name(&group),
            pattern: group.fact.pattern(),
            owners: group.owners.clone(),
            data_store_ids: group.data_store_ids.clone(),
            preview: RulePreview {
                matching_stores: 4,
                already_owned: 1,
                store_names: vec!["ledger".to_string(), "rates".to_string()],
                previewed_at: "2026-12-18T10:00:00.000Z".to_string(),
            },
        };
        let change = to_owner_rule_change(&plan, &group.data_store_names);
        assert_eq!(
            change.title,
            "Make Payments the owner of every store tagged team=payments"
        );
        assert_eq!(
            change.change_markdown,
            "An owner rule, **Payments owns stores tagged team=payments** (cloud tag `^team=payments$`): every store tagged team=payments gets **Payments** as an owner, now and whenever such a store is found. They are told, as owner rules tell the owners they add.\n\nThis rule would set Payments as the owner of 4 stores, 1 of which already has owners.\n\nAmong them: **ledger**, **rates**."
        );
        assert_eq!(
            change.reason_markdown,
            "OneUptime AI proposed Payments as the owner of 3 stores, and each of them rests on the same fact: they are tagged team=payments. A rule says it once, for them and for the next store like them.\n\n- **ledger**\n- **refunds**\n- **rates**"
        );
        assert!(change.plan_key.starts_with("owner-rule:"));
        assert_eq!(change.plan["cloudTagPattern"], json!("^team=payments$"));
        assert_eq!(change.plan["preview"]["matchingStores"], json!(4));
        // What a proposal keeps reads back as the plan that wrote it; one with no owner is none.
        assert_eq!(RulePlan::read(Some(&change.plan)), Some(plan.clone()));
        let mut no_owner = change.plan.clone();
        no_owner["owners"] = json!([]);
        assert_eq!(RulePlan::read(Some(&no_owner)), None);
    }

    #[test]
    fn a_store_resting_on_its_tag_reads_as_a_group_store_and_a_changed_one_as_approved() {
        let plan = json!({
            "dataStoreId": "s1", "dataStoreName": "ledger",
            "owners": [{"kind": "Team", "id": "t1", "ref": "T1", "name": "Payments", "evidenceIds": ["E1"]}],
            "restsOn": ["E1"],
            "evidence": [{"id": "E1", "source": "CloudTag", "tagKey": "team", "tagValue": "payments",
                          "owners": [{"kind": "Team", "id": "t1"}]}],
            "ruleFacts": [{"kind": "CloudTag", "key": "team", "value": "payments"}],
        });
        let store = read_group_store(Some(&plan), None, "Proposed");
        assert_eq!(
            store.map(|store| store.rests_on_tag_fact_keys),
            Some(vec!["tag:team=payments".to_string()])
        );
        let result = json!({ "changedBeforeApproving": true,
                             "approvedOwners": [{"kind": "User", "id": "u9", "name": "Second User"}] });
        let changed = read_group_store(Some(&plan), Some(&result), "Applied");
        assert_eq!(
            changed.map(|store| (store.owners, store.rests_on_tag_fact_keys)),
            Some((
                vec![NamedOwner {
                    owner: OwnerRef::user("u9"),
                    name: "Second User".to_string()
                }],
                Vec::new()
            ))
        );
    }
}

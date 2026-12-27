//! OneUptime AI's owners for one store: from the evidence of who owns it to the change a person
//! approves (Node's `Server/Utils/AI/DataSecurity/DataStoreOwnerPlanner.ts` at `9d77202ce4e`).
//!
//! 1. A store that has owners has nothing to propose.
//! 2. The evidence, read by plain code ([`super::reader`]): a store none of it names a candidate
//!    for has nothing to propose either, and no model is asked.
//! 3. OneUptime AI, asked through the one Data Security call ([`crate::data_security::ai::call`]),
//!    on the project's own model, with OneUptime's prompt ([`super::prompt`]): which candidates
//!    own it, the evidence they rest on, why and how sure.
//! 4. Its answer, held to the evidence ([`super::answer`]): an owner or a piece of evidence it
//!    made up is dropped.
//! 5. The change: who becomes an owner, why, how it is proven, how to undo it - each owner and
//!    piece of evidence by name, for the person who approves it.
//!
//! Owners are told, so the change always asks: nothing here makes it. What stopped it is a short
//! code Why AI did not act says.

use super::answer::{hold_to_evidence, HeldAnswer, OwnerAnswer};
use super::evidence::{assemble, ChangeFact, Directory};
use super::prompt::{answer_shape, owner_prompt, OWNER_MAX_TOKENS, OWNER_TEMPERATURE};
use super::proposal::{
    list_owner_names, owners_key, store_owner_rule_facts, Candidate, Evidence, EvidenceSource,
    OwnerKind, OwnerRef, OwnersPlan, Unmatched,
};
use super::reader::{read_facts, CodeOwnersFileCache, OwnerStore};
use crate::data_security::ai::call::{ask, picked_provider, CallRequest, Feature, ForRules};
use crate::data_security::ai::facts::sha256_hex;
use crate::data_security::ai::input::DataTypeNamer;
use crate::data_security::ai::plan::WorkRules;
use crate::data_security::ai::proposals::{PlanOutcome, PlannedChange};
use crate::data_security::ai::strict_answer::read_strict_answer;
use crate::data_security::feed::DATA_STORE_FEED;
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::ProjectLlm;
use ou_database_agent::js::utf16_prefix;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_workers::executors::support::ExecutorDeps;
use sqlx::PgPool;
use uuid::Uuid;

/// Why there is nothing to propose, as Why AI did not act's detail codes (`DATA_STORE_OWNER_NOTHING`).
pub mod nothing {
    /// The store has owners already.
    pub const HAS_OWNERS: &str = "store-has-owners";
    /// Nothing names a candidate.
    pub const NO_EVIDENCE: &str = "no-evidence-of-owner";
    /// No LLM provider is set up.
    pub const NO_PROVIDER: &str = "no-llm-provider";
    /// The project is out of AI credits.
    pub const NO_CREDITS: &str = "no-ai-credits";
    /// The project reached its daily AI limit.
    pub const DAILY_LIMIT: &str = "ai-daily-limit-reached";
    /// The model call failed.
    pub const CALL_FAILED: &str = "could-not-ask";
    /// Its answer could not be read.
    pub const UNREADABLE: &str = "answer-not-read";
}

/// `KIND_WORDS`.
const fn kind_words(kind: OwnerKind) -> &'static str {
    match kind {
        OwnerKind::Team => "team",
        OwnerKind::User => "person",
    }
}

/// `getDataStoreOwnersPlanKey`: what makes two owner proposals for a store the same - the store
/// and its owners.
pub fn owners_plan_key(data_store_id: &str, owners: &[Candidate]) -> String {
    let refs: Vec<OwnerRef> = owners
        .iter()
        .map(|owner| OwnerRef {
            kind: owner.kind,
            id: owner.id.clone(),
        })
        .collect();
    let key = sha256_hex(&format!(
        "{}\n{}",
        data_store_id.to_lowercase(),
        owners_key(&refs)
    ));
    format!("owners:{}", &key[..16])
}

/// `namesOf`: whom a piece of evidence names, by the candidates' names.
fn names_of(evidence: &Evidence, candidates: &[Candidate]) -> String {
    let names: Vec<String> = evidence
        .owners
        .iter()
        .map(|owner| {
            candidates
                .iter()
                .find(|candidate| candidate.is(owner))
                .map(|candidate| candidate.name.clone())
                .unwrap_or_default()
        })
        .collect();
    list_owner_names(&names)
}

/// `describeDataStoreOwnerEvidence`: a piece of evidence in a sentence, for the person who
/// approves - what it is and whom it names, or why it names nobody.
pub fn describe_evidence(evidence: &Evidence, candidates: &[Candidate]) -> MarkdownText {
    let names = names_of(evidence, candidates);
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    match evidence.source {
        Some(EvidenceSource::CloudTag) => {
            let tag = FeedMarkdown::code(&format!(
                "{}={}",
                text(&evidence.tag_key),
                text(&evidence.tag_value)
            ));
            if names.is_empty() {
                let nobody = if evidence.unmatched == Some(Unmatched::NoMemberWithEmail) {
                    "an email address no member of this project has"
                } else {
                    "no team of this project"
                };
                FeedMarkdown::template(
                    &["The cloud tag ", " names ", "."],
                    &[MarkdownArg::Markdown(&tag), MarkdownArg::Text(nobody)],
                )
            } else {
                FeedMarkdown::template(
                    &["The cloud tag ", " names **", "**."],
                    &[MarkdownArg::Markdown(&tag), MarkdownArg::Text(&names)],
                )
            }
        }
        Some(EvidenceSource::ServiceOwners) => {
            let service = text(&evidence.service_name);
            if names.is_empty() {
                let what = if evidence.is_service_telemetry {
                    "writes this telemetry"
                } else {
                    "uses this store"
                };
                return FeedMarkdown::template(
                    &["The service **", "** ", ", and has no owners."],
                    &[MarkdownArg::Text(&service), MarkdownArg::Text(what)],
                );
            }
            if evidence.is_service_telemetry {
                FeedMarkdown::template(
                    &[
                        "This is the telemetry of the service **",
                        "**, owned by **",
                        "**.",
                    ],
                    &[MarkdownArg::Text(&service), MarkdownArg::Text(&names)],
                )
            } else {
                FeedMarkdown::template(
                    &[
                        "The service **",
                        "** uses this store, and is owned by **",
                        "**.",
                    ],
                    &[MarkdownArg::Text(&service), MarkdownArg::Text(&names)],
                )
            }
        }
        Some(EvidenceSource::CodeOwners) => {
            let file = FeedMarkdown::code(&text(&evidence.file_path));
            let path = FeedMarkdown::code(&text(&evidence.code_owners_path));
            let owner = FeedMarkdown::code(&text(&evidence.code_owner));
            let repository = text(&evidence.repository_name);
            let place = FeedMarkdown::template(
                &[
                    "",
                    " in ",
                    " declares this store, and its code owners (",
                    ") name ",
                    "",
                ],
                &[
                    MarkdownArg::Markdown(&file),
                    MarkdownArg::Text(&repository),
                    MarkdownArg::Markdown(&path),
                    MarkdownArg::Markdown(&owner),
                ],
            );
            if !names.is_empty() {
                FeedMarkdown::template(
                    &["", ": **", "**."],
                    &[MarkdownArg::Markdown(&place), MarkdownArg::Text(&names)],
                )
            } else if evidence.unmatched == Some(Unmatched::NoTeamNamed) {
                FeedMarkdown::template(
                    &["", ", and no team of this project has that name."],
                    &[MarkdownArg::Markdown(&place)],
                )
            } else {
                FeedMarkdown::template(
                    &["", ", whom no member of this project is known by."],
                    &[MarkdownArg::Markdown(&place)],
                )
            }
        }
        Some(EvidenceSource::ChangedBy) => {
            let count = evidence
                .change_count
                .filter(|count| *count != 0)
                .unwrap_or(1);
            let times = if evidence.change_count == Some(1) {
                "time"
            } else {
                "times"
            };
            let last = evidence
                .last_changed_at
                .as_deref()
                .filter(|at| !at.is_empty())
                .map(|at| format!(", last on {}", utf16_prefix(at, 10)))
                .unwrap_or_default();
            let operation = evidence
                .operation
                .as_deref()
                .filter(|operation| !operation.is_empty())
                .map(|operation| format!(" ({operation})"))
                .unwrap_or_default();
            let count = count.to_string();
            FeedMarkdown::template(
                &["**", "** changed it ", " ", " in the cloud", "", "."],
                &[
                    MarkdownArg::Text(&names),
                    MarkdownArg::Text(&count),
                    MarkdownArg::Text(times),
                    MarkdownArg::Text(&last),
                    MarkdownArg::Text(&operation),
                ],
            )
        }
        Some(EvidenceSource::AddedBy) => FeedMarkdown::template(
            &["**", "** added it to OneUptime."],
            &[MarkdownArg::Text(&names)],
        ),
        None => FeedMarkdown::as_markdown(""),
    }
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

fn bullets(items: &[MarkdownText]) -> MarkdownText {
    let items: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::bullet_list(&items, None)
}

/// `toChange`: the change a store's owners plan makes, as its proposal shows it.
pub fn to_change(plan: &OwnersPlan) -> PlannedChange {
    let names: Vec<String> = plan.owners.iter().map(|owner| owner.name.clone()).collect();
    let cannot_open: Vec<String> = plan
        .owners
        .iter()
        .filter(|owner| !owner.can_open_store)
        .map(|owner| owner.name.clone())
        .collect();
    let rests_on: Vec<&Evidence> = plan
        .evidence
        .iter()
        .filter(|item| plan.rests_on.contains(&item.id))
        .collect();
    let other: Vec<&Evidence> = plan
        .evidence
        .iter()
        .filter(|item| !plan.rests_on.contains(&item.id))
        .collect();
    let title = match names.as_slice() {
        [one] => format!("Make {one} the owner of {}", plan.data_store_name),
        _ => format!(
            "Make {} the owners of {}",
            list_owner_names(&names),
            plan.data_store_name
        ),
    };
    let owner_lines: Vec<MarkdownText> = plan
        .owners
        .iter()
        .map(|owner| {
            FeedMarkdown::template(
                &["**", "** (", ")"],
                &[
                    MarkdownArg::Text(&owner.name),
                    MarkdownArg::Text(kind_words(owner.kind)),
                ],
            )
        })
        .collect();
    let added = if plan.owners.len() == 1 {
        "This owner is"
    } else {
        "These owners are"
    };
    let cannot_open_names = list_owner_names(&cannot_open);
    let change_markdown = paragraphs(&[
        bullets(&owner_lines),
        FeedMarkdown::template(
            &["", " added to **", "**, and told, as any owner is."],
            &[
                MarkdownArg::Text(added),
                MarkdownArg::Text(&plan.data_store_name),
            ],
        ),
        if cannot_open.is_empty() {
            FeedMarkdown::as_markdown("")
        } else {
            FeedMarkdown::template(
                &[
                    "",
                    " cannot open this store in Data Security today: give them a Security role, or pick another owner.",
                ],
                &[MarkdownArg::Text(&cannot_open_names)],
            )
        },
    ]);
    let describe = |items: &[&Evidence]| -> Vec<MarkdownText> {
        items
            .iter()
            .map(|item| describe_evidence(item, &plan.candidates))
            .collect()
    };
    let reason_markdown = paragraphs(&[
        if plan.reason.is_empty() {
            FeedMarkdown::as_markdown("")
        } else {
            FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&plan.reason)])
        },
        FeedMarkdown::template(
            &["How sure OneUptime AI is: **", "**."],
            &[MarkdownArg::Text(plan.confidence.as_str())],
        ),
        if plan.disagreement.is_empty() {
            FeedMarkdown::as_markdown("")
        } else {
            FeedMarkdown::template(
                &["The evidence disagrees: ", ""],
                &[MarkdownArg::Text(&plan.disagreement)],
            )
        },
        FeedMarkdown::template(&["What it rests on:"], &[]),
        bullets(&describe(&rests_on)),
        if other.is_empty() {
            FeedMarkdown::as_markdown("")
        } else {
            FeedMarkdown::template(&["What else was found:"], &[])
        },
        bullets(&describe(&other)),
    ]);
    let proof_markdown = if plan.is_sensitive {
        FeedMarkdown::template(&["The store's own check decides: once the owners are added, the store is checked again, and **Nobody owns this sensitive store** passes and its issue resolves."], &[])
    } else {
        FeedMarkdown::template(&["The store's Owners page lists them. It holds no sensitive data yet, so no check waits on its owners: the day a scan finds some, they are the ones told."], &[])
    };
    let undo_markdown = FeedMarkdown::template(&["Undo removes the owners this added, and nothing else. They were told when they were added, and that is not taken back."], &[]);
    PlannedChange {
        title,
        change_markdown,
        reason_markdown,
        proof_markdown: proof_markdown.as_str().to_string(),
        undo_markdown: undo_markdown.as_str().to_string(),
        plan: plan.to_json(),
        plan_key: owners_plan_key(&plan.data_store_id, &plan.owners),
        safety: None,
        // An owner is told: never made without a person, under any rule.
        meets_default_conditions: false,
        can_run_without_asking: None,
        is_named_by_rule: false,
    }
}

/// `hasOwners`: whether the store has an owner, a person or a team, already.
pub async fn has_owners(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let owners: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "DataStoreOwnerUser"
                   WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "deletedAt" IS NULL)
                + (SELECT COUNT(*) FROM "DataStoreOwnerTeam"
                   WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "deletedAt" IS NULL)"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .fetch_one(pool)
    .await?;
    Ok(owners > 0)
}

/// What the planner reads for every store of a run.
#[derive(Debug, Clone, Copy)]
pub struct Planner<'a> {
    /// The server's deps.
    pub deps: &'a ExecutorDeps,
    /// The project's AI.
    pub llm: &'a dyn ProjectLlm,
    /// Code host readers for CODEOWNERS of files declaring stores, when available.
    pub code_tasks: Option<&'a CodeTaskApiState>,
    /// The project.
    pub project_id: Uuid,
    /// Its people and teams.
    pub directory: &'a Directory,
    /// What its data types are called.
    pub namer: &'a DataTypeNamer,
    /// The Data Security AI rules that have the store judged.
    pub rules: &'a WorkRules,
}

impl Planner<'_> {
    /// `DataStoreOwnerPlanner.plan`: the owners OneUptime AI proposes for the store, as a change for
    /// a person to approve - or nothing, and why. Who changed the store comes from `changes` when
    /// the run read it for many stores at once. An error is a read that failed.
    pub async fn plan(
        &self,
        store: &OwnerStore,
        is_sensitive: bool,
        changes: Option<Vec<ChangeFact>>,
        code_owners_cache: &mut CodeOwnersFileCache,
    ) -> Result<PlanOutcome, String> {
        let project_id = self.project_id;
        let failed = |error: sqlx::Error| error.to_string();
        if has_owners(&self.deps.pool, project_id, store.id)
            .await
            .map_err(failed)?
        {
            return Ok(PlanOutcome::Nothing(nothing::HAS_OWNERS.to_string()));
        }
        let facts = read_facts(
            &self.deps.pool,
            self.deps.clickhouse.as_ref(),
            self.code_tasks,
            project_id,
            store,
            changes,
            code_owners_cache,
        )
        .await;
        let found = assemble(&facts, self.directory, &store.label_ids);
        if found.candidates.is_empty() {
            return Ok(PlanOutcome::Nothing(nothing::NO_EVIDENCE.to_string()));
        }
        let blocker = self
            .llm
            .automatic_work_blocker(project_id, picked_provider(&self.rules.llm_provider_id))
            .await
            .map_err(|error| error.to_string())?;
        let stopped = match blocker {
            Some(PROVIDER_MISSING) => Some(nothing::NO_PROVIDER),
            Some(INSUFFICIENT_AI_BALANCE) => Some(nothing::NO_CREDITS),
            Some(PROJECT_DAILY_LIMIT_REACHED) => Some(nothing::DAILY_LIMIT),
            _ => None,
        };
        if let Some(stopped) = stopped {
            return Ok(PlanOutcome::Nothing(stopped.to_string()));
        }
        let prompt = owner_prompt(
            &store.record,
            &found.candidates,
            &found.evidence,
            found.services_using_it,
            self.namer,
        );
        let response = ask(
            self.llm,
            CallRequest {
                project_id,
                user_id: None,
                feature: Feature::ProposeStoreOwners,
                prompt: &prompt,
                max_tokens: OWNER_MAX_TOKENS,
                temperature: Some(OWNER_TEMPERATURE),
                // No person started it: the call's own messages and bounds hold.
                protect_request_parameters: true,
                for_rules: Some(ForRules::new(
                    self.rules,
                    &self.deps.service,
                    &self.deps.pool,
                    DATA_STORE_FEED,
                    store.id,
                )),
            },
        )
        .await;
        let content = match response {
            Ok(response) => response.content,
            Err(error) => {
                tracing::error!("DataSecurity owners: could not ask OneUptime AI about store {} of project {project_id}: {error}", store.id);
                return Ok(PlanOutcome::Nothing(nothing::CALL_FAILED.to_string()));
            }
        };
        let Some(answer) = read_strict_answer(&content, &answer_shape()) else {
            return Ok(PlanOutcome::Nothing(nothing::UNREADABLE.to_string()));
        };
        let held = hold_to_evidence(
            &OwnerAnswer::of(&answer),
            &found.candidates,
            &found.evidence,
        );
        match held {
            HeldAnswer::Nothing {
                detail,
                invented_owners,
                invented_evidence,
            } => {
                log_invented(store.id, &invented_owners, &invented_evidence);
                Ok(PlanOutcome::Nothing(detail.to_string()))
            }
            HeldAnswer::Owners {
                owners,
                rests_on,
                confidence,
                reason,
                disagreement,
                invented_owners,
                invented_evidence,
            } => {
                log_invented(store.id, &invented_owners, &invented_evidence);
                let plan = OwnersPlan {
                    data_store_id: store.id.to_string().to_lowercase(),
                    data_store_name: store.name().to_string(),
                    owners,
                    confidence,
                    reason,
                    disagreement,
                    rests_on,
                    evidence: found.evidence,
                    candidates: found.candidates,
                    rule_facts: store_owner_rule_facts(store.name(), store.cloud_tags.as_ref()),
                    is_sensitive,
                };
                Ok(PlanOutcome::Planned(vec![to_change(&plan)]))
            }
        }
    }
}

fn log_invented(store_id: Uuid, owners: &[String], evidence: &[String]) {
    if !owners.is_empty() || !evidence.is_empty() {
        tracing::debug!(
            "DataSecurity owners: OneUptime AI named {} owners and {} pieces of evidence that are not store {store_id}'s: dropped.",
            owners.len(),
            evidence.len()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::proposal::{Confidence, RuleFact};
    use super::*;

    fn candidate(
        kind: OwnerKind,
        id: &str,
        reference: &str,
        name: &str,
        can_open: bool,
    ) -> Candidate {
        Candidate {
            kind,
            id: id.to_string(),
            reference: reference.to_string(),
            name: name.to_string(),
            evidence_ids: vec!["E1".to_string()],
            can_open_store: can_open,
        }
    }

    #[test]
    fn the_change_names_each_owner_the_evidence_and_what_approving_it_does() {
        let payments = candidate(OwnerKind::Team, "t1", "T1", "Payments", true);
        let second = candidate(OwnerKind::User, "u2", "P1", "user2", false);
        let plan = OwnersPlan {
            data_store_id: "s1".to_string(),
            data_store_name: "ledger".to_string(),
            owners: vec![payments.clone(), second.clone()],
            confidence: Confidence::Medium,
            reason: "The tag names Payments.".to_string(),
            disagreement: String::new(),
            rests_on: vec!["E1".to_string()],
            evidence: vec![
                Evidence {
                    id: "E1".to_string(),
                    source: Some(EvidenceSource::CloudTag),
                    tag_key: Some("team".to_string()),
                    tag_value: Some("payments".to_string()),
                    owners: vec![OwnerRef::team("t1")],
                    ..Evidence::default()
                },
                Evidence {
                    id: "E2".to_string(),
                    source: Some(EvidenceSource::ChangedBy),
                    operation: Some("PutBucketPolicy".to_string()),
                    change_count: Some(1),
                    last_changed_at: Some("2026-12-01T08:00:00.000Z".to_string()),
                    owners: vec![OwnerRef::user("u2")],
                    ..Evidence::default()
                },
                Evidence {
                    id: "E3".to_string(),
                    source: Some(EvidenceSource::ServiceOwners),
                    service_id: Some("s".to_string()),
                    service_name: Some("api".to_string()),
                    unmatched: Some(Unmatched::ServiceHasNoOwners),
                    ..Evidence::default()
                },
            ],
            candidates: vec![payments, second],
            rule_facts: vec![RuleFact::CloudTag {
                key: "team".to_string(),
                value: "payments".to_string(),
            }],
            is_sensitive: true,
        };
        let change = to_change(&plan);
        assert_eq!(change.title, "Make Payments and user2 the owners of ledger");
        assert_eq!(
            change.change_markdown,
            "- **Payments** (team)\n- **user2** (person)\n\nThese owners are added to **ledger**, and told, as any owner is.\n\nuser2 cannot open this store in Data Security today: give them a Security role, or pick another owner."
        );
        assert_eq!(
            change.reason_markdown,
            "The tag names Payments.\n\nHow sure OneUptime AI is: **Medium**.\n\nWhat it rests on:\n\n- The cloud tag `team=payments` names **Payments**.\n\nWhat else was found:\n\n- **user2** changed it 1 time in the cloud, last on 2026-12-01 (PutBucketPolicy).\n- The service **api** uses this store, and has no owners."
        );
        assert!(change
            .proof_markdown
            .contains("**Nobody owns this sensitive store** passes"));
        assert!(change.plan_key.starts_with("owners:"));
        assert_eq!(change.plan_key.len(), "owners:".len() + 16);
        assert_eq!(change.plan["isSensitive"], serde_json::json!(true));
        // The same store and owners, whatever their order, are the same change.
        let mut reordered = plan.clone();
        reordered.owners.reverse();
        assert_eq!(to_change(&reordered).plan_key, change.plan_key);
    }
}

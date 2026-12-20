//! When OneUptime AI proposes owners on its own (Node's
//! `Server/Utils/AI/DataSecurity/DataStoreOwnerProposalRun.ts` at `9d77202ce4e`): once a day for
//! the stores that are new, and when a cloud connection is first read - under the project's Data
//! Security AI rules, as all its work is.
//!
//! 1. The project's two switches: Enable AI, and "Work on new Data Security issues". Off, nothing
//!    runs and nothing is written.
//! 2. Sensitive stores go first. Each one's "Nobody owns this sensitive store" issue that OneUptime
//!    AI has not proposed owners for yet is handed to the engine, through its queue
//!    ([`crate::data_security::ai::engine`]), which matches the project's AI rules, keeps to the
//!    day's limits, and proposes the owners for the issue: the issue's own check proves them.
//! 3. Then the stores that are not sensitive, newest first, at most
//!    [`STORE_OWNERS_WITHOUT_ISSUE_PER_DAY`] a day: each matched against the AI rules as a store
//!    with no issue - a rule that names a check or a severity matches none - and proposed for the
//!    store alone.
//! 4. Then, a few minutes on, the owner rules the proposals share ([`super::rules`]): each
//!    proposal queues that run, once for all of them.
//!
//! An owner is told, so every proposal waits for a person, whatever a rule says. Read and written
//! as OneUptime, with the project scoped explicitly. Never fails.

use super::evidence::ChangeFact;
use super::planner::Planner;
use super::reader::{
    owned_store_ids, read_changes_of_stores, read_directory, read_new_owner_stores,
    CodeOwnersFileCache, OwnerStore, MAX_STORES_PER_CHANGES_READ,
};
use crate::data_security::ai::engine::{
    match_rules, read_data_types, read_rule_subject, read_rules, read_switches, RuleSubject,
};
use crate::data_security::ai::plan::{
    decide_work, without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind,
    RulesRead, Work, WorkDecision,
};
use crate::data_security::ai::proposals::{propose, PlanOutcome, Proposal};
use crate::data_security::checks::NO_OWNER;
use crate::data_security::jobs::queue_ai_evaluation;
use crate::data_security::kinds::is_declared_kind;
use crate::data_security::reconciler::status;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::ProjectLlm;
use ou_db_pg::PgRow;
use ou_workers::executors::support::ExecutorDeps;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How far back a daily run looks for new stores: a day, and the run's own drift
/// (`NEW_STORE_WINDOW_IN_HOURS`).
pub const NEW_STORE_WINDOW_IN_HOURS: i64 = 26;
/// The most issues one run hands the engine (`OWNER_ISSUES_PER_RUN`).
pub const OWNER_ISSUES_PER_RUN: usize = 200;
/// The most stores with no issue OneUptime AI proposes owners for in a day
/// (`STORE_OWNERS_WITHOUT_ISSUE_PER_DAY`).
pub const STORE_OWNERS_WITHOUT_ISSUE_PER_DAY: i64 = 100;
/// The most stores one run reads (`MAX_STORES_READ`).
const MAX_STORES_READ: i64 = 2000;

/// What one run came to (`DataStoreOwnerRunOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOutcome {
    /// Why nothing ran: "ai-off" - the project's switches are off - or "rules-unreadable".
    pub skipped: Option<&'static str>,
    /// Issues handed to the engine.
    pub issues_queued: usize,
    /// Stores with no issue whose owners were proposed.
    pub stores_proposed: usize,
}

/// `DataStoreOwnerProposalRun.run`: the owners of a project's stores that have none - the
/// stores of `cloud_connection_id` whatever their age, or else those that are new. Never fails:
/// what went wrong is logged, and the outcome is what was done before it.
pub async fn run(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    cloud_connection_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> RunOutcome {
    let mut outcome = RunOutcome::default();
    if let Err(error) = Box::pin(run_into(
        deps,
        llm,
        code_tasks,
        project_id,
        cloud_connection_id,
        now,
        &mut outcome,
    ))
    .await
    {
        tracing::error!(
            "DataSecurity owners: could not propose owners for project {project_id}: {error}"
        );
    }
    outcome
}

async fn run_into(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    cloud_connection_id: Option<Uuid>,
    now: DateTime<Utc>,
    outcome: &mut RunOutcome,
) -> Result<(), String> {
    let pool = &deps.pool;
    let failed = |error: sqlx::Error| error.to_string();
    let Some(switches) = read_switches(pool, project_id)
        .await
        .map_err(failed)?
        .filter(|switches| switches.are_on())
    else {
        outcome.skipped = Some("ai-off");
        return Ok(());
    };
    let proposed_store_ids = stores_with_owner_proposals(pool, project_id)
        .await
        .map_err(failed)?;

    // Sensitive stores: their issues, to the engine.
    let issues: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "checkId" = $2 AND "status" = $3 AND "deletedAt" IS NULL
           ORDER BY "riskScore" DESC
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(NO_OWNER)
    .bind(status::OPEN)
    .bind(MAX_STORES_READ)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let mut sensitive_store_ids: HashSet<String> = HashSet::new();
    for (issue_id, data_store_id) in issues {
        // An issue of no store has no owners to propose.
        let Some(data_store_id) = data_store_id else {
            continue;
        };
        let store = data_store_id.to_string().to_lowercase();
        sensitive_store_ids.insert(store.clone());
        if proposed_store_ids.contains(&store) || outcome.issues_queued >= OWNER_ISSUES_PER_RUN {
            continue;
        }
        queue_ai_evaluation(pool, project_id, issue_id).await;
        outcome.issues_queued += 1;
    }

    // The stores that are not sensitive: new, or the connection's.
    let budget = STORE_OWNERS_WITHOUT_ISSUE_PER_DAY
        - proposed_without_issue_today(pool, project_id, now)
            .await
            .map_err(failed)?;
    if budget > 0 {
        let Some(rules) = read_rules(pool, project_id).await else {
            outcome.skipped = Some("rules-unreadable");
            return Ok(());
        };
        let skip: HashSet<String> = sensitive_store_ids
            .union(&proposed_store_ids)
            .cloned()
            .collect();
        let stores = Stores {
            deps,
            llm,
            code_tasks,
            project_id,
            now,
            budget: usize::try_from(budget).unwrap_or(0),
            rules: &rules,
            require_two_approvals: switches.require_two_approvals,
        };
        stores
            .propose(cloud_connection_id, &skip, &mut outcome.stores_proposed)
            .await?;
    }
    Ok(())
}

/// `readStoresWithOwnerProposals`: the stores OneUptime AI proposed owners for already - waiting,
/// made, dismissed, undone or failed: one that expired is no longer needed, and may be proposed
/// for again.
pub async fn stores_with_owner_proposals(
    pool: &sqlx::PgPool,
    project_id: Uuid,
) -> Result<HashSet<String>, sqlx::Error> {
    let stores: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "dataStoreId" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "kind" = $2 AND "status" <> 'Expired'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(ProposalKind::SetStoreOwners.as_str())
    .bind(MAX_STORES_READ * 5)
    .fetch_all(pool)
    .await?;
    Ok(stores
        .into_iter()
        .flatten()
        .map(|id| id.to_string().to_lowercase())
        .collect())
}

/// `countProposedWithoutIssueToday`: owners proposed for stores with no issue in the last day.
async fn proposed_without_issue_today(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "kind" = $2 AND "dataSecurityIssueId" IS NULL
             AND "createdAt" >= $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ProposalKind::SetStoreOwners.as_str())
    .bind(now - Duration::hours(24))
    .fetch_one(pool)
    .await
}

/// `decideForStore`: what the project's AI rules say of judging a store that has no issue - each
/// rule matched against the store alone, so one that names a check or a severity matches none.
/// The Judge work's decision and the rules' pick of LLM provider, or `None` when the work is off.
pub async fn decide_for_store(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    store: &OwnerStore,
    rules: &[PgRow],
    category_of: &HashMap<String, String>,
) -> Result<Option<(WorkDecision, String)>, sqlx::Error> {
    let record = &store.record;
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    let (sensitivity, kind, provider, environment) = (
        text(&record.sensitivity),
        text(&record.kind),
        text(&record.provider),
        text(&record.environment),
    );
    let facts = read_rule_subject(
        pool,
        project_id,
        RuleSubject {
            check_id: "",
            check_group: "",
            severity: "",
            data_type_ids: &record.data_type_ids,
            sensitivity: &sensitivity,
            kind: &kind,
            provider: &provider,
            environment: &environment,
            label_ids: &store.label_ids,
            service_id: store.service_id,
        },
        category_of,
    )
    .await?;
    let plan = decide_work(
        true,
        true,
        Some(RulesRead {
            rules_set_up: !rules.is_empty(),
            matching: match_rules(rules, &facts),
        }),
        None,
    );
    if plan.skip.is_some() {
        return Ok(None);
    }
    let judge = plan.work(Work::Judge).clone();
    Ok((judge.autonomy != Autonomy::Off).then_some((judge, plan.llm_provider_id)))
}

/// The stores that are not sensitive, and what their proposals are made under.
struct Stores<'a> {
    deps: &'a ExecutorDeps,
    llm: &'a dyn ProjectLlm,
    code_tasks: Option<&'a CodeTaskApiState>,
    project_id: Uuid,
    now: DateTime<Utc>,
    budget: usize,
    rules: &'a [PgRow],
    require_two_approvals: bool,
}

impl Stores<'_> {
    /// `proposeForStores`: owners for the stores that are not sensitive, newest first, up to the
    /// budget - counting each proposal made into `proposed`.
    async fn propose(
        &self,
        cloud_connection_id: Option<Uuid>,
        skip: &HashSet<String>,
        proposed: &mut usize,
    ) -> Result<(), String> {
        let pool = &self.deps.pool;
        let failed = |error: sqlx::Error| error.to_string();
        let stores = read_new_owner_stores(
            pool,
            self.project_id,
            cloud_connection_id,
            self.now - Duration::hours(NEW_STORE_WINDOW_IN_HOURS),
            MAX_STORES_READ,
        )
        .await
        .map_err(failed)?;
        // Not the stores OneUptime declares: nothing outside OneUptime says who owns its own
        // security records, and the team names their owners itself if it wants any.
        let candidates: Vec<OwnerStore> = stores
            .into_iter()
            .filter(|store| {
                !skip.contains(&store.id.to_string().to_lowercase())
                    && !is_declared_kind(store.kind())
            })
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = candidates.iter().map(|store| store.id).collect();
        let owned = owned_store_ids(pool, self.project_id, &ids)
            .await
            .map_err(failed)?;
        let directory = read_directory(pool, self.project_id)
            .await
            .map_err(failed)?;
        let (namer, category_of) = read_data_types(pool, self.project_id)
            .await
            .map_err(failed)?;
        // Who changed the stores, read MAX_STORES_PER_CHANGES_READ at a time as the run reaches
        // them.
        let mut changes: HashMap<String, Vec<ChangeFact>> = HashMap::new();
        let mut code_owners_cache: CodeOwnersFileCache = CodeOwnersFileCache::new();
        for (at, store) in candidates.iter().enumerate() {
            if *proposed >= self.budget {
                break;
            }
            let store_id = store.id.to_string().to_lowercase();
            if owned.contains(&store_id) {
                continue;
            }
            let Some((judge, llm_provider_id)) =
                decide_for_store(pool, self.project_id, store, self.rules, &category_of)
                    .await
                    .map_err(failed)?
            else {
                continue;
            };
            self.read_changes_ahead(&candidates, at, &owned, &mut changes)
                .await;
            let planner = Planner {
                deps: self.deps,
                llm: self.llm,
                code_tasks: self.code_tasks,
                project_id: self.project_id,
                directory: &directory,
                namer: &namer,
                llm_provider_id: &llm_provider_id,
            };
            let outcome = planner
                .plan(
                    store,
                    false,
                    changes.get(&store_id).cloned(),
                    &mut code_owners_cache,
                )
                .await?;
            let PlanOutcome::Planned(planned) = outcome else {
                continue;
            };
            let verdict = without_asking_verdict(&ChangeFacts {
                work: &judge,
                safety: ChangeSafety::ChangesWhoIsTold,
                meets_default_conditions: false,
                can_run_without_asking: true,
                is_named_by_rule: false,
                require_two_approvals_for_riskier_changes: self.require_two_approvals,
                changes_without_asking_this_hour: 0,
            });
            for change in &planned {
                propose(
                    self.deps,
                    Proposal {
                        project_id: self.project_id,
                        issue: None,
                        data_store_id: Some(store.id),
                        group_id: None,
                        kind: ProposalKind::SetStoreOwners,
                        change,
                        work: &judge,
                        verdict,
                        // Not sensitive: listed after every store that is.
                        risk_score: Some(0),
                        now: self.now,
                        code_tasks: self.code_tasks,
                        clouds: None,
                    },
                )
                .await?;
                *proposed += 1;
            }
        }
        Ok(())
    }

    /// `readChangesAhead`: who changed the stores the run is about to plan for, read ahead -
    /// unless the store at `from` was read already, the next [`MAX_STORES_PER_CHANGES_READ`]
    /// candidates from it that have no owners and were not read, in one read of the change log.
    async fn read_changes_ahead(
        &self,
        candidates: &[OwnerStore],
        from: usize,
        owned: &HashSet<String>,
        cache: &mut HashMap<String, Vec<ChangeFact>>,
    ) {
        let Some(first) = candidates.get(from) else {
            return;
        };
        if cache.contains_key(&first.id.to_string().to_lowercase()) {
            return;
        }
        let stores: Vec<OwnerStore> = candidates[from..]
            .iter()
            .filter(|store| {
                let id = store.id.to_string().to_lowercase();
                !owned.contains(&id) && !cache.contains_key(&id)
            })
            .take(MAX_STORES_PER_CHANGES_READ)
            .cloned()
            .collect();
        let mut read =
            read_changes_of_stores(self.deps.clickhouse.as_ref(), self.project_id, &stores).await;
        for store in &stores {
            let id = store.id.to_string().to_lowercase();
            let facts = read.remove(&id).unwrap_or_default();
            cache.insert(id, facts);
        }
    }
}

//! The notes a fix in code reads: the project's, and those of the AI rules that started it.
//!
//! A run names in its context the rules that started it, and what follows from it names them
//! too: a reply in its task, a revision of its pull request that somebody asks for on the code
//! host, the repair of that pull request's CI, its second round. Its coding agent works on a
//! Runner, and every model call it makes goes through the server. The notes are put before the
//! agent's own prompt there, so the agent of every Runner reads them. A run reads the same notes
//! in each of its calls, whatever was changed since, and its activity says once which they are.

use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use crate::ai_context::{AiContextActivity, AiContextRule};
use crate::llm::{LLMMessage, MessageRole};
use crate::store::{AiPipelineStore, AiRunRecord, AppendRunEventInput};

/// Where a run's context names the AI rules that started it.
const AI_RULE_IDS: &str = "aiRuleIds";

/// Where the plan of a fix keeps the LLM provider that its rules pick.
const LLM_PROVIDER_ID: &str = "llmProviderId";

/// The rules a run names, or its task's first turn does, and the notes that the run read already.
const RULES_AND_NOTES_READ: &str = r#"SELECT
       COALESCE(run."taskContext"->'aiRuleIds', task."taskContext"->'aiRuleIds') AS "aiRuleIds",
       (SELECT event."resultSummary"->'aiContext' FROM "AIRunEvent" event
         WHERE event."aiRunId" = run."_id" AND event."eventType" = 'ProgressLog'
           AND event."resultSummary"->'aiContext' IS NOT NULL AND event."deletedAt" IS NULL
         ORDER BY event."sequence" LIMIT 1) AS "notesRead"
  FROM "AIRun" run
  LEFT JOIN "AIRun" task ON task."_id" = run."codeTaskId" AND task."projectId" = run."projectId"
 WHERE run."_id" = $1 AND run."projectId" = $2"#;

/// The LLM provider and the rules of the run that opened a pull request, or of its task's first
/// turn.
const RULES_OF_PULL_REQUEST: &str = r#"SELECT
       COALESCE(run."llmProviderId", task."llmProviderId"),
       COALESCE(run."taskContext"->'aiRuleIds', task."taskContext"->'aiRuleIds')
  FROM "AIAgentTaskPullRequest" pr
 INNER JOIN "AIRun" run ON run."_id" = pr."aiRunId" AND run."projectId" = pr."projectId"
  LEFT JOIN "AIRun" task ON task."_id" = run."codeTaskId" AND task."projectId" = run."projectId"
 WHERE pr."projectId" = $1 AND pr."codeRepositoryId" = $2 AND pr."pullRequestNumber" = $3
   AND pr."deletedAt" IS NULL
 ORDER BY pr."createdAt", pr."_id" LIMIT 1"#;

/// Names the AI rules that start a run in its `context`: nothing for a run that none starts.
pub(crate) fn name_rules(context: &mut Map<String, Value>, rule_ids: &[Uuid]) {
    if !rule_ids.is_empty() {
        context.insert(AI_RULE_IDS.to_string(), json!(rule_ids));
    }
}

/// The AI rules that start a fix in code. Empty for a fix that a person asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartedByRules {
    /// The LLM provider they pick for it; none for the project's own.
    pub llm_provider_id: Option<Uuid>,
    /// The rules, whose notes its agent reads.
    pub rule_ids: Vec<Uuid>,
}

impl StartedByRules {
    /// Keeps the rules in the `plan` of a fix they propose, for when the fix is made.
    pub fn keep_in(&self, plan: &mut Map<String, Value>) {
        if let Some(provider) = self.llm_provider_id {
            plan.insert(LLM_PROVIDER_ID.to_string(), json!(provider));
        }
        name_rules(plan, &self.rule_ids);
    }

    /// The rules that had the pull request `number` of a repository opened: none for one that no
    /// rule had OneUptime AI open.
    pub(crate) async fn of_pull_request(
        connection: &mut PgConnection,
        project_id: Uuid,
        repository_id: Uuid,
        number: i64,
    ) -> Result<Self, sqlx::Error> {
        let row: Option<(Option<Uuid>, Option<Value>)> = sqlx::query_as(RULES_OF_PULL_REQUEST)
            .bind(project_id)
            .bind(repository_id)
            .bind(number)
            .fetch_optional(connection)
            .await?;
        let (llm_provider_id, named) = row.unwrap_or_default();
        Ok(Self {
            llm_provider_id,
            rule_ids: ids_in(named.as_ref()),
        })
    }

    /// The rules that proposed the fix of a `plan`.
    pub fn kept_in(plan: Option<&Value>) -> Self {
        let provider = plan.and_then(|plan| plan.get(LLM_PROVIDER_ID)?.as_str());
        Self {
            llm_provider_id: provider.and_then(|id| id.trim().parse().ok()),
            rule_ids: rules_named_in(plan),
        }
    }
}

/// The AI rules that a run's `context` names.
pub(crate) fn rules_named_in(context: Option<&Value>) -> Vec<Uuid> {
    ids_in(context.and_then(|context| context.get(AI_RULE_IDS)))
}

/// The ids of a stored `list` of rules.
pub(crate) fn ids_in(list: Option<&Value>) -> Vec<Uuid> {
    let ids = list.and_then(Value::as_array).into_iter().flatten();
    ids.filter_map(|id| id.as_str()?.parse().ok()).collect()
}

/// Puts the notes that `run` reads before the system prompt of `messages`, which its coding agent
/// sent: how many tokens they add, 0 for none. Notes only add to what an agent knows, so it works
/// without those that cannot be read.
pub(crate) async fn put_before_prompt(
    store: &dyn AiPipelineStore,
    run: &AiRunRecord,
    messages: &mut Vec<LLMMessage>,
) -> u64 {
    let Some(pool) = store.pg_pool() else {
        return 0;
    };
    let notes = match notes_of(pool, store, run).await {
        Ok(Some(notes)) => notes,
        Ok(None) => return 0,
        Err(error) => {
            tracing::error!(run_id = %run.id, "AI: could not read the notes of the AI rules that started a fix; its agent works without them: {error}");
            return 0;
        }
    };
    let system = messages
        .iter_mut()
        .find(|message| message.role == MessageRole::System);
    match system {
        Some(system) => system.content = notes.with_prompt(&system.content),
        None => messages.insert(0, LLMMessage::system(notes.with_prompt(""))),
    }
    notes.prompt_token_count() as u64
}

/// What `run` reads of the project's notes and those of the rules that started it: what it read
/// before, or else what they are now, which its activity keeps. None for a run no rule started.
async fn notes_of(
    pool: &PgPool,
    store: &dyn AiPipelineStore,
    run: &AiRunRecord,
) -> Result<Option<AiContextActivity>, sqlx::Error> {
    let (Ok(run_id), Ok(project_id)) = (
        run.id.trim().parse::<Uuid>(),
        run.project_id.trim().parse::<Uuid>(),
    ) else {
        return Ok(None);
    };
    let Some(row) = sqlx::query(RULES_AND_NOTES_READ)
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let notes_read: Option<Value> = row.try_get("notesRead")?;
    if let Some(notes) = notes_read.as_ref().and_then(AiContextActivity::from_json) {
        return Ok(Some(notes));
    }
    let named: Option<Value> = row.try_get("aiRuleIds")?;
    let rule_ids = ids_in(named.as_ref());
    if rule_ids.is_empty() {
        return Ok(None);
    }
    let rules = rules_with_notes(pool, project_id, &rule_ids).await?;
    let Some(notes) = AiContextActivity::read(pool, project_id, &rules).await else {
        return Ok(None);
    };
    let kept = store
        .append_run_event(AppendRunEventInput {
            project_id: run.project_id.clone(),
            ai_run_id: run.id.clone(),
            event_type: "ProgressLog".to_string(),
            result_summary: Some(notes.event_summary()),
            ..AppendRunEventInput::default()
        })
        .await;
    if let Err(error) = kept {
        tracing::error!(%run_id, "AI: could not note in a fix's activity which notes it read: {error}");
    }
    Ok(Some(notes))
}

/// The notes of the rules `rule_ids`, on or off. A rule deleted since has none.
async fn rules_with_notes(
    pool: &PgPool,
    project_id: Uuid,
    rule_ids: &[Uuid],
) -> Result<Vec<AiContextRule>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", COALESCE("name", '') AS "name", "aiContext" FROM "AutoRemediationRule"
            WHERE "projectId" = $1 AND "_id" = ANY($2) AND "aiContext" IS NOT NULL
              AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(rule_ids)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(AiContextRule {
                id: row.try_get("_id")?,
                name: row.try_get("name")?,
                ai_context: row.try_get("aiContext")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runs_context_names_the_rules_that_started_it() {
        let (one, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let mut context = Map::from_iter([("request".to_string(), json!("Fix it"))]);
        name_rules(&mut context, &[]);
        assert_eq!(context.len(), 1);
        name_rules(&mut context, &[one, other]);
        let context = Value::Object(context);
        assert_eq!(rules_named_in(Some(&context)), [one, other]);
        assert_eq!(context["request"], "Fix it");
        for without in [json!({}), json!({ "aiRuleIds": "all" }), Value::Null] {
            assert!(rules_named_in(Some(&without)).is_empty(), "{without}");
        }
        assert!(rules_named_in(None).is_empty());
    }

    #[test]
    fn a_plan_keeps_the_rules_that_proposed_its_fix() {
        let started = StartedByRules {
            llm_provider_id: Some(Uuid::from_u128(3)),
            rule_ids: vec![Uuid::from_u128(1), Uuid::from_u128(2)],
        };
        let mut plan = Map::new();
        StartedByRules::default().keep_in(&mut plan);
        assert!(plan.is_empty());
        started.keep_in(&mut plan);
        assert_eq!(StartedByRules::kept_in(Some(&json!(plan))), started);
        // What a person asks for, and a plan written before plans kept their rules.
        for without in [None, Some(&json!({ "llmProviderId": "" }))] {
            assert_eq!(StartedByRules::kept_in(without), StartedByRules::default());
        }
    }
}

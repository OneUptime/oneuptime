//! What OneUptime AI sees of Data Security (Node's `DataSecurityAiSettings`, Settings > OneUptime
//! AI, #10365, at `9d77202ce4e`): whether the project's AI is on, the model each feature runs on -
//! named only to who may read the project's LLM providers - and, when asked, the exact input one
//! issue would send: the system message and the data Explain sends, and what Fix with AI would ask
//! the coding agent. Every part is read with the caller's own props: an issue they may not read is
//! not shown, and of a fact that rests on a record they may not read only the kind of record is
//! said, as in the issue's analysis ([`super::reader`]).

use super::analysis::project_language;
use super::dossier::read_dossier_with_code_tasks;
use super::engine::read_data_types;
use super::facts::Fact;
use super::fix_request::data_security_fix_request;
use super::input::{analysis_facts, Marks, StoreRecord};
use super::prompt::issue_analysis_prompt;
use super::reader::readable_fact_ids;
use chrono::{DateTime, Utc};
use ou_ai::ai_context::AiContextActivity;
use ou_ai::code_task::CodeTaskApiState;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// `SELF_HOSTED_TYPES`: models run where their owner runs them.
const SELF_HOSTED_TYPES: [&str; 2] = ["Ollama", "OpenAICompatible"];

/// `MODEL_SELECT`.
const MODEL_COLUMNS: [&str; 5] = ["_id", "name", "llmType", "modelName", "projectId"];

/// An LLM provider's row: its id, name, type and model.
type ProviderRow = (Uuid, Option<String>, Option<String>, Option<String>);

/// Why no example is shown (`DataSecurityAiExampleUnavailableReason`).
pub mod unavailable {
    /// The project has no open issue to show one for.
    pub const NO_ISSUE: &str = "NoIssue";
    /// The reader may not read the project's issues.
    pub const NO_PERMISSION: &str = "NoPermission";
}

/// `isRefusal`: the reader may not read it, or the project may not use it.
fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::PaymentRequired(_)
    )
}

/// `toModelSummary` (`DataSecurityAiModelSummary`). `isGlobalLlm` is not read with a model
/// (`MODEL_SELECT`), so a provider of a project is the project's own.
fn model_summary(row: Option<&Map<String, Value>>) -> Value {
    let Some(row) = row else {
        return Value::Null;
    };
    let text = |column: &str| row.get(column).and_then(Value::as_str).unwrap_or_default();
    let llm_type = text("llmType");
    json!({
        "name": text("name"),
        "llmType": llm_type,
        "modelName": text("modelName"),
        "isProjectProvider": !text("projectId").is_empty(),
        "isSelfHosted": SELF_HOSTED_TYPES.contains(&llm_type),
    })
}

/// What an example's data says in place of a fact its reader may not read.
fn hidden_fact(fact: &Fact) -> Value {
    let source = fact.source().hidden_title();
    json!({
        "id": fact.id,
        "fact": format!("not shown, because it rests on what you may not read: {source}"),
    })
}

/// What the Data Security AI settings read with.
#[derive(Debug, Clone, Copy)]
pub struct AiInput<'a> {
    /// The records' service, for the reader's own reads.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// Code tasks state for reading declared code in the example dossier.
    pub code_tasks: Option<&'a CodeTaskApiState>,
}

impl AiInput<'_> {
    /// One LLM provider of `query`, as `props` may read it, in `sort`'s order (Node's `findOneBy`,
    /// newest first when no order is given).
    async fn one_provider(
        &self,
        query: Map<String, Value>,
        sort: Option<&Map<String, Value>>,
        props: &InteractionProps,
    ) -> Result<Option<Map<String, Value>>, DbError> {
        let table = find_table("LlmProvider")
            .ok_or_else(|| DbError::Database("LlmProvider is not in the schema.".to_string()))?;
        let select: Map<String, Value> = MODEL_COLUMNS
            .iter()
            .map(|column| ((*column).to_string(), json!(true)))
            .collect();
        let found = self
            .service
            .find_by(table, query, Some(&select), sort, 0, 1, props, false)
            .await?;
        Ok(found.rows.into_iter().next())
    }

    /// `readModels`: the model Explain and the field suggestions run on when no AI rule picks one
    /// (the project's default provider, else the server's), and the one Fix with AI's coding agent
    /// runs on (the project's default, else its first, else the server's) - named only to who may
    /// read the project's providers.
    async fn models(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Map<String, Value>, DbError> {
        let refused = || {
            Map::from_iter([
                ("canReadModels".to_string(), json!(false)),
                ("projectModel".to_string(), Value::Null),
                ("codeAgentModel".to_string(), Value::Null),
            ])
        };
        let project = json!(project_id.to_string());
        let default = match self
            .one_provider(
                Map::from_iter([
                    ("projectId".to_string(), project.clone()),
                    ("isDefault".to_string(), json!(true)),
                ]),
                None,
                props,
            )
            .await
        {
            Ok(found) => found,
            Err(error) if is_refusal(&error) => return Ok(refused()),
            Err(error) => return Err(error),
        };
        let own = match &default {
            Some(default) => Some(default.clone()),
            None => match self
                .one_provider(
                    Map::from_iter([("projectId".to_string(), project)]),
                    Some(&Map::from_iter([("createdAt".to_string(), json!("ASC"))])),
                    props,
                )
                .await
            {
                Ok(found) => found,
                Err(error) if is_refusal(&error) => return Ok(refused()),
                Err(error) => return Err(error),
            },
        };
        // The server's model, which every project shares: read as OneUptime.
        let global = if default.is_some() && own.is_some() {
            None
        } else {
            self.global_provider().await?
        };
        Ok(Map::from_iter([
            ("canReadModels".to_string(), json!(true)),
            (
                "projectModel".to_string(),
                model_summary(default.as_ref().or(global.as_ref())),
            ),
            (
                "codeAgentModel".to_string(),
                model_summary(own.as_ref().or(global.as_ref())),
            ),
        ]))
    }

    /// The server's own LLM provider (`projectId` none, `isGlobalLlm`), newest first.
    async fn global_provider(&self) -> Result<Option<Map<String, Value>>, DbError> {
        let row: Option<ProviderRow> = sqlx::query_as(
            r#"SELECT "_id", "name", "llmType", "modelName" FROM "LlmProvider"
               WHERE "projectId" IS NULL AND "isGlobalLlm" = true AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_optional(self.pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(row.map(|(id, name, llm_type, model_name)| {
            Map::from_iter([
                ("_id".to_string(), json!(id.to_string())),
                ("name".to_string(), json!(name)),
                ("llmType".to_string(), json!(llm_type)),
                ("modelName".to_string(), json!(model_name)),
                ("projectId".to_string(), Value::Null),
            ])
        }))
    }

    /// `readExample`: the issue the example is of - the one asked for, or the project's riskiest
    /// open issue - as the reader may read it, and the input it would send.
    async fn example(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        issue_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Map<String, Value>, DbError> {
        let unavailable = |reason: &str| {
            Map::from_iter([
                ("example".to_string(), Value::Null),
                ("exampleUnavailableReason".to_string(), json!(reason)),
            ])
        };
        let table = find_table("DataSecurityIssue").ok_or_else(|| {
            DbError::Database("DataSecurityIssue is not in the schema.".to_string())
        })?;
        let mut query = Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]);
        match issue_id {
            Some(id) => {
                query.insert("_id".to_string(), json!(id.to_string()));
            }
            None => {
                query.insert("status".to_string(), json!("Open"));
            }
        }
        let select = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("title".to_string(), json!(true)),
        ]);
        let sort = Map::from_iter([("riskScore".to_string(), json!("DESC"))]);
        let found = match self
            .service
            .find_by(table, query, Some(&select), Some(&sort), 0, 1, props, false)
            .await
        {
            Ok(found) => found,
            Err(error) if is_refusal(&error) => return Ok(unavailable(unavailable::NO_PERMISSION)),
            Err(error) => return Err(error),
        };
        let Some(issue_id) = found
            .rows
            .first()
            .and_then(|row| row.get("_id"))
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Ok(unavailable(unavailable::NO_ISSUE));
        };
        let example = self.build_example(project_id, issue_id, props, now).await?;
        Ok(Map::from_iter([("example".to_string(), example)]))
    }

    /// `buildExample` (`DataSecurityAiInputExample`): what Explain sends for the issue - its
    /// system message without the AI context, and its data - what Fix with AI would ask the coding
    /// agent, and how long the project's AI context is. What rests on a record that `props` may
    /// not read is left out of both.
    pub async fn build_example(
        &self,
        project_id: Uuid,
        issue_id: Uuid,
        props: &InteractionProps,
        now: DateTime<Utc>,
    ) -> Result<Value, DbError> {
        let mut dossier = read_dossier_with_code_tasks(
            self.service,
            self.pool,
            self.code_tasks,
            project_id,
            issue_id,
            now,
        )
        .await
        .map_err(DbError::BadData)?;
        let (namer, _) = read_data_types(self.pool, project_id)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        let ai_context = AiContextActivity::read(self.pool, project_id, &[]).await;
        let language = project_language(self.pool, project_id).await;
        let facts = analysis_facts(&dossier, &namer, &mut Marks::default()).facts;
        let store_id = Uuid::parse_str(&dossier.issue.data_store_id).ok();
        let readable = readable_fact_ids(self.service, project_id, store_id, &facts, props).await;
        let hidden: Vec<&Fact> = facts
            .iter()
            .filter(|fact| !readable.contains(&fact.id))
            .collect();
        let hidden_records: HashSet<&str> = hidden
            .iter()
            .flat_map(|fact| fact.record_ids.iter().map(String::as_str))
            .collect();
        if hidden_records.contains(dossier.store.id.as_str()) {
            dossier.store = StoreRecord {
                id: dossier.store.id,
                ..StoreRecord::default()
            };
        }
        let prompt = issue_analysis_prompt(&dossier, &language, &namer, None);
        let mut data = prompt.data.to_value();
        if let Some(sent) = data.get_mut("facts").and_then(Value::as_array_mut) {
            for entry in sent {
                let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
                if let Some(fact) = hidden.iter().find(|fact| fact.id == id) {
                    *entry = hidden_fact(fact);
                }
            }
        }
        dossier
            .places
            .retain(|place| !hidden_records.contains(place.id.as_str()));
        let request =
            data_security_fix_request(&dossier.issue, &dossier.store, &dossier.places, &namer);
        let title = dossier
            .issue
            .title
            .clone()
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| dossier.issue.check_id.clone());
        Ok(json!({
            "dataSecurityIssueId": issue_id.to_string(),
            "issueTitle": title,
            "system": prompt.instructions,
            "data": data,
            "fixRequest": request.text,
            "aiContextCharacterCount": ai_context.map_or(0, |context| {
                context.parts.iter().map(|part| part.text.chars().count()).sum::<usize>()
            }),
        }))
    }

    /// `DataSecurityAiSettings.read` (`DataSecurityAiInputResponse`).
    pub async fn read(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        with_example: bool,
        issue_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Value, DbError> {
        let enabled: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        let mut answer = Map::from_iter([(
            "isAiEnabled".to_string(),
            json!(enabled.flatten() != Some(false)),
        )]);
        answer.extend(self.models(project_id, props).await?);
        if with_example {
            answer.extend(self.example(project_id, props, issue_id, now).await?);
        } else {
            answer.insert("example".to_string(), Value::Null);
        }
        Ok(Value::Object(answer))
    }
}

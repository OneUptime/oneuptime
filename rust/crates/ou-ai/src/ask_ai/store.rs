//! Ask AI's rows on PostgreSQL, read and written as Node's services write them: the
//! conversation (`AIConversation`), its messages (`AIConversationMessage`), the run of each
//! turn (`AIRun`, `runType` Chat) and its activity (`AIRunEvent`).
//!
//! Every read made for a person keeps to their project and, unless they are OneUptime or a
//! server admin, to their own rows (the privacy pins: a conversation on `createdByUserId`, a
//! message on `userId`), so another person's conversation is not found. A write the server
//! makes as OneUptime moves `updatedAt` and `version` on, and is no one's change: who last
//! changed the row stays as it is.

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, PostgresErrorTranslator, MONOTONIC_UPDATED_AT_SQL};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::history::{author_name, StoredMessage};

/// The SQL a root update adds to what it sets (`DatabaseService.updateBy` as root). The
/// statements built with it are made of this module's constants only, every value bound, so
/// each is passed to `sqlx` as audited (`AssertSqlSafe`).
fn touched() -> String {
    format!(
        "\"updatedAt\" = {MONOTONIC_UPDATED_AT_SQL}, \"version\" = COALESCE(\"version\", 1) + 1"
    )
}

/// A database failure, as the table it was in says it.
fn failed(table: &'static str) -> impl Fn(sqlx::Error) -> DbError {
    move |error| PostgresErrorTranslator::translate_sqlx(&error, Some(table))
}

/// A count as PostgreSQL's `integer` columns hold it.
fn as_int(count: u64) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

/// A JSON array column, as a list (none is empty).
fn list_of(value: Option<Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

/// A conversation, as a turn and the routes read it.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversationRow {
    /// Its id.
    pub id: Uuid,
    /// The provider it was last set to.
    pub llm_provider_id: Option<Uuid>,
    /// The permission mode it was last set to.
    pub permission_mode: Option<String>,
}

/// The incident or alert a shared thread is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadSubject {
    /// An incident's thread.
    Incident(Uuid),
    /// An alert's thread.
    Alert(Uuid),
}

impl ThreadSubject {
    /// The conversation's column that names the record, and the record.
    const fn column(self) -> (&'static str, Uuid) {
        match self {
            Self::Incident(id) => ("incidentId", id),
            Self::Alert(id) => ("alertId", id),
        }
    }
}

/// A message, as the routes read it.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageRow {
    /// Its id.
    pub id: Uuid,
    /// Its conversation.
    pub conversation_id: Uuid,
    /// `User` or `Assistant`.
    pub role: String,
    /// Where it stands.
    pub status: String,
    /// The run that writes it, for an answer.
    pub ai_run_id: Option<Uuid>,
    /// The actions it proposed.
    pub tool_actions: Vec<Value>,
    /// The cards it showed.
    pub widgets: Vec<Value>,
}

/// What a turn reads of its project (its limits per run are the runner's to read).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectAiSettings {
    /// What the project's team wrote for OneUptime AI (`Project.aiContext`).
    pub ai_context: Option<String>,
}

/// What a run has done so far, as its row counts it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunCounts {
    /// Model calls made.
    pub llm_call_count: u64,
    /// Tool calls made.
    pub tool_call_count: u64,
    /// Tokens counted.
    pub total_tokens: u64,
    /// What the calls cost, in US cents.
    pub total_cost_in_usd_cents: i64,
}

/// What a finished answer says.
#[derive(Debug, Clone, PartialEq)]
pub struct FinishedAnswer {
    /// Its text.
    pub content: String,
    /// What it cites.
    pub citations: Value,
    /// The actions it took.
    pub tool_actions: Value,
    /// The cards they left.
    pub widgets: Value,
}

/// One test page's run, as the route that records it on an answer reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestPageRun {
    /// When it was sent.
    pub created_at: DateTime<Utc>,
    /// Who sent it.
    pub created_by_user_id: Option<Uuid>,
    /// The policy it tested, if it tested one.
    pub on_call_duty_policy_id: Option<Uuid>,
    /// `Test Page` for a test page.
    pub user_notification_event_type: String,
}

/// One activity row of a run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunEvent {
    /// Its type (`AIRunEventType`).
    pub event_type: &'static str,
    /// The tool it is about.
    pub tool_name: Option<String>,
    /// The tool's arguments.
    pub tool_arguments: Option<Value>,
    /// What it says.
    pub result_summary: Option<Value>,
    /// The citation a tool call minted.
    pub citation_id: Option<String>,
}

/// Ask AI's rows in one database.
#[derive(Debug, Clone)]
pub struct AskAiStore {
    pool: PgPool,
}

impl AskAiStore {
    /// The rows in `pool`'s database.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // --- The project -----------------------------------------------------------------------

    /// The project's Enable AI switch, `None` when there is no such project.
    pub async fn project_enable_ai(
        &self,
        project_id: Uuid,
    ) -> Result<Option<Option<bool>>, DbError> {
        let row = sqlx::query(
            r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("Project"))?;
        Ok(row.map(|row| row.try_get::<Option<bool>, _>("enableAi").ok().flatten()))
    }

    /// The project's AI context.
    pub async fn project_ai_settings(
        &self,
        project_id: Uuid,
    ) -> Result<ProjectAiSettings, DbError> {
        let row = sqlx::query(
            r#"SELECT "aiContext" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("Project"))?;
        Ok(
            row.map_or_else(ProjectAiSettings::default, |row| ProjectAiSettings {
                ai_context: row.try_get("aiContext").ok().flatten(),
            }),
        )
    }

    /// The project a provider belongs to and whether it is the server's (global), `None` when
    /// there is no such provider.
    pub async fn llm_provider_owner(
        &self,
        provider_id: Uuid,
    ) -> Result<Option<(Option<Uuid>, bool)>, DbError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "isGlobalLlm" FROM "LlmProvider"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("LlmProvider"))?;
        Ok(row.map(|row| {
            (
                row.try_get::<Option<Uuid>, _>("projectId").ok().flatten(),
                row.try_get::<bool, _>("isGlobalLlm").unwrap_or(false),
            )
        }))
    }

    // --- Conversations ---------------------------------------------------------------------

    /// The conversation `id` of `project_id`, and of `pinned_to` unless that is `None`.
    pub async fn find_conversation(
        &self,
        project_id: Uuid,
        id: Uuid,
        pinned_to: Option<Uuid>,
    ) -> Result<Option<ConversationRow>, DbError> {
        let row = sqlx::query(
            r#"SELECT "_id", "llmProviderId", "permissionMode" FROM "AIConversation"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND ($3::uuid IS NULL OR "createdByUserId" = $3)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(pinned_to)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;
        Ok(row.map(|row| ConversationRow {
            id: row.try_get("_id").unwrap_or(id),
            llm_provider_id: row.try_get("llmProviderId").ok().flatten(),
            permission_mode: row.try_get("permissionMode").ok().flatten(),
        }))
    }

    /// The shared thread of an incident's or alert's investigation
    /// (`InvestigationThread.findThread`): the oldest, should two ever have been made.
    pub async fn find_thread(
        &self,
        project_id: Uuid,
        subject: ThreadSubject,
    ) -> Result<Option<ConversationRow>, DbError> {
        Self::thread_in(&self.pool, project_id, subject).await
    }

    async fn thread_in(
        executor: impl sqlx::PgExecutor<'_>,
        project_id: Uuid,
        subject: ThreadSubject,
    ) -> Result<Option<ConversationRow>, DbError> {
        // The column is one of this module's own names; every value is bound.
        let (column, id) = subject.column();
        let sql = format!(
            r#"SELECT "_id", "llmProviderId", "permissionMode" FROM "AIConversation"
               WHERE "projectId" = $1 AND "{column}" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(id)
            .fetch_optional(executor)
            .await
            .map_err(failed("AIConversation"))?;
        row.map(|row| {
            Ok(ConversationRow {
                id: row.try_get("_id")?,
                llm_provider_id: row.try_get("llmProviderId")?,
                permission_mode: row.try_get("permissionMode")?,
            })
        })
        .transpose()
        .map_err(failed("AIConversation"))
    }

    /// The shared thread of an incident's or alert's investigation, made on its first question
    /// (`InvestigationThread.findOrCreateThread`): a conversation of no one person, named
    /// `title`. Two responders asking at once share one, under the record's lock.
    pub async fn find_or_create_thread(
        &self,
        project_id: Uuid,
        subject: ThreadSubject,
        title: &str,
    ) -> Result<ConversationRow, DbError> {
        let on_conversation = || failed("AIConversation");
        let (column, subject_id) = subject.column();
        let mut transaction = self.pool.begin().await.map_err(on_conversation())?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(format!("ai-investigation-thread:{column}:{subject_id}"))
            .execute(&mut *transaction)
            .await
            .map_err(on_conversation())?;
        if let Some(thread) = Self::thread_in(&mut *transaction, project_id, subject).await? {
            return Ok(thread);
        }
        let id = Uuid::new_v4();
        let sql = format!(
            r#"INSERT INTO "AIConversation" (
                   "_id", "version", "projectId", "title", "{column}", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, 'System')"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .bind(title)
            .bind(subject_id)
            .execute(&mut *transaction)
            .await
            .map_err(on_conversation())?;
        transaction.commit().await.map_err(on_conversation())?;
        Ok(ConversationRow {
            id,
            llm_provider_id: None,
            permission_mode: None,
        })
    }

    /// The page context a conversation keeps, read as OneUptime.
    pub async fn conversation_page_context(&self, id: Uuid) -> Result<Option<Value>, DbError> {
        let row = sqlx::query(
            r#"SELECT "pageContext" FROM "AIConversation" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;
        Ok(row.and_then(|row| {
            row.try_get::<Option<Value>, _>("pageContext")
                .ok()
                .flatten()
        }))
    }

    /// The incident and the alert under whose investigation a conversation is asked: none for a
    /// conversation of one person's.
    pub(crate) async fn thread_subject(
        &self,
        id: Uuid,
    ) -> Result<(Option<Uuid>, Option<Uuid>), DbError> {
        sqlx::query_as(r#"SELECT "incidentId", "alertId" FROM "AIConversation" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIConversation"))
    }

    /// What the newest `limit` messages of a conversation cite, and the lists and cards they
    /// show.
    pub(crate) async fn citations_and_widgets(
        &self,
        conversation_id: Uuid,
        limit: i64,
    ) -> Result<(Vec<Value>, Vec<Value>), DbError> {
        let messages: Vec<(Option<Value>, Option<Value>)> = sqlx::query_as(
            r#"SELECT "citations", "widgets" FROM "AIConversationMessage"
               WHERE "conversationId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" DESC
               LIMIT $2"#,
        )
        .bind(conversation_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        let (citations, widgets): (Vec<_>, Vec<_>) = messages
            .into_iter()
            .map(|(citations, widgets)| (list_of(citations), list_of(widgets)))
            .unzip();
        Ok((citations.concat(), widgets.concat()))
    }

    /// A new conversation of `user_id`'s, made by `creator`, titled and set as its first message
    /// asks.
    pub async fn create_conversation(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        creator: &InteractionProps,
        title: &str,
        permission_mode: &str,
        llm_provider_id: Option<Uuid>,
    ) -> Result<Uuid, DbError> {
        let id = Uuid::new_v4();
        let creator = creator.record_actor();
        sqlx::query(
            r#"INSERT INTO "AIConversation" (
                   "_id", "version", "projectId", "title", "permissionMode", "llmProviderId",
                   "createdByUserId", "createdByActorType", "createdByActorId"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(title)
        .bind(permission_mode)
        .bind(llm_provider_id)
        .bind(user_id)
        .bind(creator.as_ref().map(|creator| creator.kind.as_str()))
        .bind(creator.and_then(|creator| Uuid::parse_str(&creator.actor_id?).ok()))
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;
        Ok(id)
    }

    /// Sets one of a conversation's columns, as OneUptime.
    async fn set_conversation(
        &self,
        id: Uuid,
        column: &'static str,
        value: Value,
    ) -> Result<(), DbError> {
        // The column is one of this module's own names, never a caller's; every value is bound.
        let sql = format!(
            r#"UPDATE "AIConversation" SET "{column}" = $2, {} WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            touched()
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id);
        let query = match (column, value) {
            ("pageContext", value) => query.bind(Some(value).filter(|value| !value.is_null())),
            ("llmProviderId", value) => {
                query.bind(value.as_str().and_then(|text| Uuid::parse_str(text).ok()))
            }
            (_, value) => query.bind(value.as_str().map(str::to_string)),
        };
        query
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversation"))?;
        Ok(())
    }

    /// The provider a conversation uses from now on.
    pub async fn set_conversation_provider(&self, id: Uuid, provider: Uuid) -> Result<(), DbError> {
        self.set_conversation(id, "llmProviderId", Value::String(provider.to_string()))
            .await
    }

    /// The permission mode a conversation uses from now on.
    pub async fn set_conversation_permission_mode(
        &self,
        id: Uuid,
        mode: &str,
    ) -> Result<(), DbError> {
        self.set_conversation(id, "permissionMode", Value::String(mode.to_string()))
            .await
    }

    /// A conversation's title, as a person gives it.
    pub async fn set_conversation_title(&self, id: Uuid, title: &str) -> Result<(), DbError> {
        self.set_conversation(id, "title", Value::String(title.to_string()))
            .await
    }

    /// A conversation's title, as OneUptime AI gives it: only while it is still called
    /// `first_title`, so a name a person gave it stays.
    pub async fn name_conversation(
        &self,
        id: Uuid,
        first_title: &str,
        title: &str,
    ) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIConversation" SET "title" = $3, {}
                WHERE "_id" = $1 AND "title" = $2 AND "deletedAt" IS NULL"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(first_title)
            .bind(title)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversation"))?;
        Ok(())
    }

    /// The page a conversation is about, or none.
    pub async fn set_conversation_page_context(
        &self,
        id: Uuid,
        context: Option<Value>,
    ) -> Result<(), DbError> {
        self.set_conversation(id, "pageContext", context.unwrap_or(Value::Null))
            .await
    }

    /// Notes that a conversation just had a message.
    pub async fn touch_conversation(&self, id: Uuid) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIConversation" SET "lastMessageAt" = now(), {} WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversation"))?;
        Ok(())
    }

    // --- Runs ------------------------------------------------------------------------------

    /// How many chat turns of the project are being answered.
    pub async fn running_chat_runs(&self, project_id: Uuid) -> Result<i64, DbError> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AIRun"
               WHERE "projectId" = $1 AND "runType" = 'Chat' AND "status" = 'Running'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIRun"))
    }

    /// How many runs of a conversation are being answered or wait for an approval.
    pub async fn busy_runs(&self, conversation_id: Uuid) -> Result<i64, DbError> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AIRun"
               WHERE "conversationId" = $1 AND "status" IN ('Running', 'WaitingForApproval')
                 AND "deletedAt" IS NULL"#,
        )
        .bind(conversation_id)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIRun"))
    }

    /// Where the run of a conversation in flight stands: `Running`, `WaitingForApproval`, or
    /// `None` when none is.
    pub async fn busy_run_status(&self, conversation_id: Uuid) -> Result<Option<String>, DbError> {
        sqlx::query_scalar(
            r#"SELECT "status" FROM "AIRun"
               WHERE "conversationId" = $1 AND "status" IN ('Running', 'WaitingForApproval')
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT 1"#,
        )
        .bind(conversation_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))
    }

    /// A new chat turn's run, being answered.
    pub async fn create_chat_run(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        conversation_id: Uuid,
    ) -> Result<Uuid, DbError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status", "userId", "conversationId",
                   "startedAt", "lastHeartbeatAt", "createdByActorType"
               )
               VALUES ($1, 1, $2, 'Chat', 'Running', $3, $4, now(), now(), 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(user_id)
        .bind(conversation_id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(id)
    }

    /// The two oldest runs of a conversation being answered, oldest first.
    pub async fn oldest_running_runs(&self, conversation_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "AIRun"
               WHERE "conversationId" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT 2"#,
        )
        .bind(conversation_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIRun"))
    }

    /// Ends a run that lost the race to answer its conversation.
    pub async fn cancel_raced_run(&self, run_id: Uuid, error_message: &str) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIRun" SET "status" = 'Cancelled', "completedAt" = now(), "errorMessage" = $2, {}
               WHERE "_id" = $1"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(run_id)
            .bind(error_message)
            .execute(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        Ok(())
    }

    /// A run's status.
    pub async fn run_status(&self, run_id: Uuid) -> Result<Option<String>, DbError> {
        sqlx::query_scalar(
            r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))
    }

    /// The run of a conversation being answered or waiting for an approval.
    pub async fn active_run(
        &self,
        project_id: Uuid,
        conversation_id: Uuid,
    ) -> Result<Option<Uuid>, DbError> {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "AIRun"
               WHERE "conversationId" = $1 AND "projectId" = $2
                 AND "status" IN ('Running', 'WaitingForApproval') AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT 1"#,
        )
        .bind(conversation_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))
    }

    /// Stops a run still in flight; how many runs it stopped.
    pub async fn stop_run(&self, run_id: Uuid, error_message: &str) -> Result<u64, DbError> {
        let sql = format!(
            r#"UPDATE "AIRun" SET "status" = 'Cancelled', "completedAt" = now(), "errorMessage" = $2,
                   "pausedState" = NULL, {}
               WHERE "_id" = $1 AND "status" IN ('Running', 'WaitingForApproval')
                 AND "deletedAt" IS NULL"#,
            touched()
        );
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(run_id)
            .bind(error_message)
            .execute(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        Ok(done.rows_affected())
    }

    /// Ends the answers a stopped run was writing with `content`.
    pub async fn stop_messages_of_run(&self, run_id: Uuid, content: &str) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIConversationMessage" SET "status" = 'Cancelled', "contentInMarkdown" = $2, {}
               WHERE "aiRunId" = $1 AND "status" IN ('InProgress', 'WaitingForApproval')
                 AND "deletedAt" IS NULL"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(run_id)
            .bind(content)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversationMessage"))?;
        Ok(())
    }

    /// Notes that a run is alive, with what it has done; only while it is being answered when
    /// `only_running`. How many runs it touched.
    pub async fn heartbeat(
        &self,
        run_id: Uuid,
        counts: RunCounts,
        only_running: bool,
    ) -> Result<u64, DbError> {
        let sql = format!(
            r#"UPDATE "AIRun" SET "lastHeartbeatAt" = now(), "llmCallCount" = $2, "toolCallCount" = $3,
                   "totalTokens" = $4, "totalCostInUSDCents" = $5, {}
               WHERE "_id" = $1 AND ($6 = FALSE OR "status" = 'Running')"#,
            touched()
        );
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(run_id)
            .bind(as_int(counts.llm_call_count))
            .bind(as_int(counts.tool_call_count))
            .bind(as_int(counts.total_tokens))
            .bind(i32::try_from(counts.total_cost_in_usd_cents).unwrap_or(i32::MAX))
            .bind(only_running)
            .execute(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        Ok(done.rows_affected())
    }

    /// Completes an answer still being written and its run, both at once: whoever reads that the
    /// answer is finished can ask the next question. How many runs it completed: none once
    /// Stop, or the stale-run sweeper, finished the run first.
    pub async fn complete_answer(
        &self,
        message_id: Uuid,
        answer: &FinishedAnswer,
        run_id: Uuid,
        counts: RunCounts,
        manifest: Option<Value>,
    ) -> Result<u64, DbError> {
        let run_sql = format!(
            r#"UPDATE "AIRun" SET "status" = 'Completed', "completedAt" = now(), "lastHeartbeatAt" = now(),
                   "llmCallCount" = $2, "toolCallCount" = $3, "totalTokens" = $4,
                   "totalCostInUSDCents" = $5, "egressManifest" = $6, "pausedState" = NULL, {}
               WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
            touched()
        );
        let message_sql = format!(
            r#"UPDATE "AIConversationMessage" SET "contentInMarkdown" = $2, "citations" = $3,
                   "widgets" = $5, "toolActions" = $4, "status" = 'Completed', {}
               WHERE "_id" = $1 AND "status" = 'InProgress' AND "deletedAt" IS NULL"#,
            touched()
        );
        let mut transaction = self.pool.begin().await.map_err(failed("AIRun"))?;
        let completed = sqlx::query(sqlx::AssertSqlSafe(run_sql))
            .bind(run_id)
            .bind(as_int(counts.llm_call_count))
            .bind(as_int(counts.tool_call_count))
            .bind(as_int(counts.total_tokens))
            .bind(i32::try_from(counts.total_cost_in_usd_cents).unwrap_or(i32::MAX))
            .bind(manifest)
            .execute(&mut *transaction)
            .await
            .map_err(failed("AIRun"))?;
        sqlx::query(sqlx::AssertSqlSafe(message_sql))
            .bind(message_id)
            .bind(&answer.content)
            .bind(&answer.citations)
            .bind(&answer.tool_actions)
            .bind(&answer.widgets)
            .execute(&mut *transaction)
            .await
            .map_err(failed("AIConversationMessage"))?;
        transaction.commit().await.map_err(failed("AIRun"))?;
        Ok(completed.rows_affected())
    }

    /// Pauses a run being answered until a person decides the actions it proposed
    /// (`pauseForApproval`): where it stands, kept as `pausedState`, and what it has done. How
    /// many runs it paused: none once another path finished it.
    pub async fn pause_run(
        &self,
        run_id: Uuid,
        paused_state: Value,
        counts: RunCounts,
    ) -> Result<u64, DbError> {
        let sql = format!(
            r#"UPDATE "AIRun" SET "status" = 'WaitingForApproval', "pausedState" = $2,
                   "lastHeartbeatAt" = now(), "llmCallCount" = $3, "toolCallCount" = $4,
                   "totalTokens" = $5, "totalCostInUSDCents" = $6, {}
               WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
            touched()
        );
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(run_id)
            .bind(paused_state)
            .bind(as_int(counts.llm_call_count))
            .bind(as_int(counts.tool_call_count))
            .bind(as_int(counts.total_tokens))
            .bind(i32::try_from(counts.total_cost_in_usd_cents).unwrap_or(i32::MAX))
            .execute(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        Ok(done.rows_affected())
    }

    /// A run's status and the state it paused with, as OneUptime reads it.
    pub async fn paused_run(
        &self,
        run_id: Uuid,
    ) -> Result<Option<(String, Option<Value>)>, DbError> {
        let row = sqlx::query(
            r#"SELECT "status", "pausedState" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(row.map(|row| {
            (
                row.try_get("status").unwrap_or_default(),
                row.try_get::<Option<Value>, _>("pausedState")
                    .ok()
                    .flatten(),
            )
        }))
    }

    /// Takes a paused run to resume it (`executeResume`): back to being answered, its paused
    /// state cleared - only while it still waits, so two decisions made at once never both run
    /// its actions. How many runs it took.
    pub async fn claim_paused_run(&self, run_id: Uuid) -> Result<u64, DbError> {
        let sql = format!(
            r#"UPDATE "AIRun" SET "status" = 'Running', "pausedState" = NULL,
                   "lastHeartbeatAt" = now(), {}
               WHERE "_id" = $1 AND "status" = 'WaitingForApproval' AND "deletedAt" IS NULL"#,
            touched()
        );
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(run_id)
            .execute(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        Ok(done.rows_affected())
    }

    /// Fails a run still in flight; how many runs it failed.
    pub async fn fail_run(&self, run_id: Uuid, error_message: &str) -> Result<u64, DbError> {
        let sql = format!(
            r#"UPDATE "AIRun" SET "status" = 'Error', "completedAt" = now(), "errorMessage" = $2,
                   "pausedState" = NULL, {}
               WHERE "_id" = $1 AND "status" IN ('Running', 'WaitingForApproval')
                 AND "deletedAt" IS NULL"#,
            touched()
        );
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(run_id)
            .bind(error_message)
            .execute(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        Ok(done.rows_affected())
    }

    /// One activity row of a run, at `sequence`.
    pub async fn append_event(
        &self,
        project_id: Uuid,
        run_id: Uuid,
        user_id: Uuid,
        sequence: i32,
        event: RunEvent,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" (
                   "_id", "version", "projectId", "aiRunId", "userId", "sequence", "eventType",
                   "toolName", "toolArguments", "resultSummary", "citationId",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(run_id)
        .bind(user_id)
        .bind(sequence)
        .bind(event.event_type)
        .bind(event.tool_name)
        .bind(event.tool_arguments)
        .bind(event.result_summary)
        .bind(event.citation_id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRunEvent"))?;
        Ok(())
    }

    // --- Messages --------------------------------------------------------------------------

    /// A new message of a conversation, `user_id`'s to read.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_message(
        &self,
        project_id: Uuid,
        conversation_id: Uuid,
        user_id: Uuid,
        role: &str,
        status: &str,
        content: Option<&str>,
        ai_run_id: Option<Uuid>,
    ) -> Result<Uuid, DbError> {
        let id = Uuid::new_v4();
        // clock_timestamp(): a question and its answer are created in this order, always.
        sqlx::query(
            r#"INSERT INTO "AIConversationMessage" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "conversationId",
                   "userId", "role", "status", "contentInMarkdown", "aiRunId",
                   "createdByActorType"
               )
               VALUES ($1, clock_timestamp(), clock_timestamp(), 1, $2, $3, $4, $5, $6, $7, $8,
                       'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(conversation_id)
        .bind(user_id)
        .bind(role)
        .bind(status)
        .bind(content)
        .bind(ai_run_id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        Ok(id)
    }

    /// The message `id` of `project_id`, and of `pinned_to` unless that is `None`.
    pub async fn find_message(
        &self,
        project_id: Uuid,
        id: Uuid,
        pinned_to: Option<Uuid>,
    ) -> Result<Option<MessageRow>, DbError> {
        let row = sqlx::query(
            r#"SELECT "_id", "conversationId", "role", "status", "aiRunId", "toolActions", "widgets"
               FROM "AIConversationMessage"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND ($3::uuid IS NULL OR "userId" = $3)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(pinned_to)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        Ok(row.and_then(|row| {
            Some(MessageRow {
                id: row.try_get("_id").ok()?,
                conversation_id: row.try_get("conversationId").ok()?,
                role: row.try_get("role").unwrap_or_default(),
                status: row.try_get("status").unwrap_or_default(),
                ai_run_id: row.try_get("aiRunId").ok().flatten(),
                tool_actions: list_of(row.try_get("toolActions").ok().flatten()),
                widgets: list_of(row.try_get("widgets").ok().flatten()),
            })
        }))
    }

    /// Sets an answer's feedback ("Up", "Down", or none).
    pub async fn set_message_feedback(
        &self,
        id: Uuid,
        feedback: Option<&str>,
    ) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIConversationMessage" SET "userFeedback" = $2, {} WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(feedback)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversationMessage"))?;
        Ok(())
    }

    /// Sets an answer's cards.
    pub async fn set_message_widgets(&self, id: Uuid, widgets: Value) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIConversationMessage" SET "widgets" = $2, {} WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(widgets)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversationMessage"))?;
        Ok(())
    }

    /// Shows the citations and actions of an answer still in flight, and where it stands -
    /// `InProgress`, or `WaitingForApproval` once actions wait for a person
    /// (`persistMessageProgress`): only while it is in flight, so an answer another path
    /// finished (Stop, an error) stays as that path left it.
    pub async fn save_progress(
        &self,
        id: Uuid,
        citations: Value,
        tool_actions: Value,
        widgets: Value,
        status: &str,
    ) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIConversationMessage" SET "citations" = $2, "toolActions" = $3, "status" = $4,
                   "widgets" = $5, {}
               WHERE "_id" = $1 AND "status" IN ('InProgress', 'WaitingForApproval')
                 AND "deletedAt" IS NULL"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(citations)
            .bind(tool_actions)
            .bind(status)
            .bind(widgets)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversationMessage"))?;
        Ok(())
    }

    /// Moves an answer whose actions a person decided back to being written
    /// (`executeResume`): only while it still waits.
    pub async fn resume_message(&self, id: Uuid) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIConversationMessage" SET "status" = 'InProgress', {}
               WHERE "_id" = $1 AND "status" = 'WaitingForApproval' AND "deletedAt" IS NULL"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversationMessage"))?;
        Ok(())
    }

    /// Fails an answer still in flight.
    pub async fn fail_message(&self, id: Uuid, error_message: &str) -> Result<(), DbError> {
        let sql = format!(
            r#"UPDATE "AIConversationMessage" SET "status" = 'Error', "errorMessage" = $2, {}
               WHERE "_id" = $1 AND "status" IN ('InProgress', 'WaitingForApproval')
                 AND "deletedAt" IS NULL"#,
            touched()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(error_message)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversationMessage"))?;
        Ok(())
    }

    /// The newest `limit` messages of a conversation, newest first, and how many there are in
    /// all: `reader`'s own, or everyone's with who each is of for `None` (a thread several
    /// people ask in).
    pub async fn history(
        &self,
        project_id: Uuid,
        conversation_id: Uuid,
        reader: Option<Uuid>,
        limit: i64,
    ) -> Result<(Vec<StoredMessage>, i64), DbError> {
        let rows = sqlx::query(
            r#"SELECT m."role", m."contentInMarkdown", m."status", m."citations", m."widgets",
                      m."toolActions", u."name" AS "userName", u."email" AS "userEmail"
                 FROM "AIConversationMessage" m
                 LEFT JOIN "User" u ON $3::uuid IS NULL AND u."_id" = m."userId"
                WHERE m."conversationId" = $1 AND m."projectId" = $2
                  AND ($3::uuid IS NULL OR m."userId" = $3)
                  AND m."deletedAt" IS NULL
                ORDER BY m."createdAt" DESC, m."_id" DESC
                LIMIT $4"#,
        )
        .bind(conversation_id)
        .bind(project_id)
        .bind(reader)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        let total: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AIConversationMessage"
               WHERE "conversationId" = $1 AND "projectId" = $2
                 AND ($3::uuid IS NULL OR "userId" = $3)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(conversation_id)
        .bind(project_id)
        .bind(reader)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        let messages = rows
            .iter()
            .map(|row| {
                let text = |column: &str| -> Option<String> { row.try_get(column).ok().flatten() };
                StoredMessage {
                    role: row.try_get("role").unwrap_or_default(),
                    content: text("contentInMarkdown"),
                    status: row.try_get("status").unwrap_or_default(),
                    citations: list_of(row.try_get("citations").ok().flatten()),
                    widgets: list_of(row.try_get("widgets").ok().flatten()),
                    tool_actions: list_of(row.try_get("toolActions").ok().flatten()),
                    author: reader.is_none().then(|| {
                        author_name(text("userName").as_deref(), text("userEmail").as_deref())
                    }),
                    test_page_note: None,
                }
            })
            .collect();
        Ok((messages, total))
    }

    /// How many messages of a conversation are complete.
    pub async fn completed_messages(&self, conversation_id: Uuid) -> Result<i64, DbError> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AIConversationMessage"
               WHERE "conversationId" = $1 AND "status" = 'Completed' AND "deletedAt" IS NULL"#,
        )
        .bind(conversation_id)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))
    }

    /// What the first question of a conversation said.
    pub async fn first_question(&self, conversation_id: Uuid) -> Result<Option<String>, DbError> {
        let content: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "contentInMarkdown" FROM "AIConversationMessage"
               WHERE "conversationId" = $1 AND "role" = 'User' AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT 1"#,
        )
        .bind(conversation_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        Ok(content.flatten())
    }

    // --- Test pages ------------------------------------------------------------------------

    /// A run of the project's on-call engine, as a test page's is read.
    pub async fn test_page_run(
        &self,
        project_id: Uuid,
        id: Uuid,
    ) -> Result<Option<TestPageRun>, DbError> {
        let row = sqlx::query(
            r#"SELECT "createdAt", "createdByUserId", "onCallDutyPolicyId", "userNotificationEventType"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("OnCallDutyPolicyExecutionLog"))?;
        Ok(row.map(|row| TestPageRun {
            created_at: row.try_get("createdAt").unwrap_or_else(|_| Utc::now()),
            created_by_user_id: row.try_get("createdByUserId").ok().flatten(),
            on_call_duty_policy_id: row.try_get("onCallDutyPolicyId").ok().flatten(),
            user_notification_event_type: row
                .try_get("userNotificationEventType")
                .unwrap_or_default(),
        }))
    }

    /// Whom each line of a run paged, oldest first.
    pub async fn test_page_recipients(
        &self,
        execution_log_id: Uuid,
    ) -> Result<Vec<Option<Uuid>>, DbError> {
        sqlx::query_scalar(
            r#"SELECT "alertSentToUserId" FROM "OnCallDutyPolicyExecutionLogTimeline"
               WHERE "onCallDutyPolicyExecutionLogId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(execution_log_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("OnCallDutyPolicyExecutionLogTimeline"))
    }
}

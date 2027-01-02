//! The hooks of `AIRun`, `AIRunEvent` and `AIAgentTaskPullRequest` (Node's `AIRunService`,
//! `AIRunEventService` and `AIAgentTaskPullRequestService`), over the rule
//! `ou_db_pg::ai_run_privacy` holds every read of OneUptime AI's runs to.
//!
//! - `AIRun`: a read, and a count, is held to the runs the reader may read
//!   (`applyAIRunPrivacyFilter`): the project's code fixes and their own runs, none about a
//!   private incident or alert they do not see, nor a Data Security fix task they may not read,
//!   nor for an AI insight, an exception or a service they may not read.
//!   Someone signed in as no person (an API key) reads none: AI runs are personal. A create -
//!   every run Node created went through its service, whoever asked; here the API's - is refused
//!   while a product the run works on is switched off on the server (`assertProductsAreOn`),
//!   carries the incidents and alerts its request names, adding them to its task's
//!   (`carryWhatTheTurnCarries`), and a code fix's first turn takes the project's next task number.
//!   A fix's run is written only while no other fix of the same problem is on its way
//!   (`getCreateLimit`, [`crate::code_fix::on_its_way`]).
//! - `AIRunEvent`: the steps of a run are read by the person who asked for it, where they may
//!   read the run. Their updates and deletes are no one's but OneUptime's (the table permits
//!   none).
//! - `AIAgentTaskPullRequest`: a read, a count, an update and a delete reach only the pull requests
//!   of runs the reader may read, and carrying no incident or alert they do not see
//!   (`applyPrivacyFilters`); a person records a pull request only for a run they may read
//!   (`checkCreateBeforeReferences`), and only in a repository they may edit, under its own names
//!   at its Git host.

use async_trait::async_trait;
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader, CARRIED_KEYS};
use ou_db_pg::server_products::{product_off_message, ProductKey, ServerProductsSource};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnFind, OnUpdate, PgRow, ScopePredicate, UpdateBy,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::code_fix::on_its_way::{problems_of, FixesOnTheirWay};
use crate::code_task::access::Access;
use crate::code_task::context::carried_records;

/// What someone signed in as no person is told who reads AI runs (`getAIRunPrivacyRaw`).
pub const AI_RUNS_ARE_PERSONAL_MESSAGE: &str =
    "AI runs are personal and can only be accessed by the user who created them.";

/// What a person is told who records a pull request for a run they may not read, or none
/// (`PULL_REQUEST_AI_RUN_NOT_FOUND_MESSAGE`).
pub const PULL_REQUEST_AI_RUN_NOT_FOUND_MESSAGE: &str =
    "AI run not found (or you do not have access to it).";

/// What somebody is told who records a pull request in a repository they may not edit.
pub const PULL_REQUEST_REPOSITORY_REFUSED_MESSAGE: &str = "OneUptime AI works on the pull requests recorded for it, so recording one takes permission to edit its repository - ask a Project Admin for it.";

/// A request made by no one (`DatabaseCommonInteractionPropsUtil.assertCredentialsPresent`).
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// The key a pull request names the run that opened it by (`PULL_REQUEST_AI_RUN_KEY`).
pub const PULL_REQUEST_AI_RUN_KEY: &str = "aiRunId";

/// The key a pull request names its repository by.
const PULL_REQUEST_REPOSITORY_KEY: &str = "codeRepositoryId";

/// The key a step names its run by.
const EVENT_AI_RUN_KEY: &str = "aiRunId";

/// The products an AI run works on (`getProductsOfAIRun`): what its kind works on, and the
/// product of each record it names. `is_set` says whether the run names something in a column.
pub fn products_of_ai_run(run_type: &str, is_set: impl Fn(&str) -> bool) -> Vec<ProductKey> {
    let mut products: Vec<ProductKey> = match run_type {
        // A conversation with OneUptime AI: Ask AI's, or the investigation box's.
        "Chat" => vec![ProductKey::AIChat],
        // A pull request in one of Code's repositories.
        "CodeFix" => vec![ProductKey::Code],
        // The runbook that fits, picked from Runbooks'.
        "RemediationPlan" => vec![ProductKey::Runbooks],
        _ => Vec::new(),
    };
    let mut add = |product: ProductKey, when: bool| {
        if when && !products.contains(&product) {
            products.push(product);
        }
    };
    add(ProductKey::Incidents, is_set("triggeredByIncidentId"));
    add(
        ProductKey::Alerts,
        is_set("triggeredByAlertId") || is_set("followUpForAlertId"),
    );
    add(
        ProductKey::Exceptions,
        is_set("triggeredByTelemetryExceptionId"),
    );
    add(ProductKey::AIInsights, is_set("triggeredByAiInsightId"));
    add(
        ProductKey::SecurityEvents,
        is_set("triggeredBySecurityCaseId"),
    );
    add(
        ProductKey::DataSecurity,
        is_set("triggeredByDataSecurityIssueId"),
    );
    add(
        ProductKey::Code,
        is_set("codeTaskId") || is_set("codeRepositoryId"),
    );
    products
}

/// What a read, or a count, of AI runs by `props` is held to (`applyAIRunPrivacyFilter`):
/// nothing for OneUptime and a server admin; the runs they may read for a person; refused for
/// anyone else.
pub fn ai_run_narrowing(props: &InteractionProps) -> Result<Vec<ScopePredicate>, DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(Vec::new());
    }
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    if props.user_id.is_none() {
        return Err(DbError::NotAuthorized(
            AI_RUNS_ARE_PERSONAL_MESSAGE.to_string(),
        ));
    }
    Ok(vec![ScopePredicate::AiRun(AiRunCondition::Run(
        AiRunReader::of(props),
    ))])
}

/// What a read, count, update or delete of pull requests by `props` is held to
/// (`AIAgentTaskPullRequestService.applyPrivacyFilters`): those naming no run, or one they may
/// read, and carrying no record they do not see.
pub fn pull_request_narrowing(props: &InteractionProps) -> Vec<ScopePredicate> {
    let reader = AiRunReader::of(props);
    let mut narrowing = Vec::from_iter(naming_a_readable_run(PULL_REQUEST_AI_RUN_KEY, &reader));
    if !reader.sees_every_private_record {
        narrowing.push(ScopePredicate::AiRun(AiRunCondition::CarriesSeenRecords(
            reader,
        )));
    }
    narrowing
}

/// The rows whose `column` names no run, or one `reader` may read: nothing to hold for one who
/// reads every run.
fn naming_a_readable_run(column: &str, reader: &AiRunReader) -> Option<ScopePredicate> {
    (!reader.reads_every_run).then(|| {
        ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
            column: column.to_string(),
            reader: reader.clone(),
        })
    })
}

/// `AIRunEvent`'s.
#[derive(Debug, Clone, Copy, Default)]
pub struct AiRunEventHooks;

#[async_trait]
impl ModelHooks for AiRunEventHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        super::pin_to_requesting_user(&mut find_by.query, &find_by.props, "userId")?;
        let reader = AiRunReader::of(&find_by.props);
        find_by
            .narrowed_by
            .extend(naming_a_readable_run(EVENT_AI_RUN_KEY, &reader));
        Ok(OnFind::new(find_by))
    }
}

/// The id a row holds in `column`.
fn id_in(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(ou_db_pg::relation_id::read)
}

/// Whether the run names something in `column` (Node's `isSet`): neither nothing nor "".
fn is_set(row: &PgRow, column: &str) -> bool {
    match row.get(column) {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// The ids a row's list holds in `column`, as the lists keep them: UUIDs in lower case, each
/// once (`CarriedRecords.ofRow`).
fn carried_list(row: &PgRow, column: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let values = match row.get(column) {
        Some(Value::Array(values)) => values.as_slice(),
        _ => &[],
    };
    for value in values {
        let Some(id) = value
            .as_str()
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| id.len() == 36 && Uuid::parse_str(id).is_ok())
        else {
            continue;
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The hooks of `AIRun` (`AIRunService`).
#[derive(Debug, Clone, Default)]
pub struct AiRunHooks {
    /// What switches products off on the server beside what an admin saved.
    server_products: ServerProductsSource,
}

impl AiRunHooks {
    /// The hooks, reading what is switched off with `server_products`.
    pub fn new(server_products: ServerProductsSource) -> Self {
        Self { server_products }
    }

    /// `carryWhatTheTurnCarries`: the incidents and alerts the run carries - those it lists, and
    /// those its request's context names - written on it, each once; and, for a reply, added to
    /// its task's in one statement, those the task does not carry yet.
    async fn carry_what_the_turn_carries(
        &self,
        ctx: &HookContext<'_>,
        run: &mut PgRow,
    ) -> Result<(), DbError> {
        let context: Vec<Value> = run
            .get("taskContext")
            .and_then(|context| context.get("request"))
            .and_then(|request| request.get("context"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let (named_incidents, named_alerts) = carried_records(&context);
        let mut carried: Vec<Vec<String>> = Vec::new();
        for ((column, _), named) in CARRIED_KEYS.iter().zip([named_incidents, named_alerts]) {
            let mut ids = carried_list(run, column);
            for id in named {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            if ids.is_empty() {
                run.remove(*column);
            } else {
                run.insert((*column).to_string(), json!(ids));
            }
            carried.push(ids);
        }
        let Some(task_id) = id_in(run, "codeTaskId") else {
            return Ok(());
        };
        if carried.iter().all(Vec::is_empty) {
            return Ok(());
        }
        let Ok(task_id) = Uuid::parse_str(&task_id) else {
            return Ok(());
        };
        add_carried_records(ctx, task_id, &carried).await
    }
}

/// `AIRunService.addCarriedRecords`: `carried` (by `CARRIED_KEYS`) added to the lists of the run
/// `task_id`, each once, in one statement, so a reply written beside this one loses nothing. A
/// task there is not carries nothing.
async fn add_carried_records(
    ctx: &HookContext<'_>,
    task_id: Uuid,
    carried: &[Vec<String>],
) -> Result<(), DbError> {
    let Some(pool) = ctx.service.primary_pool() else {
        return Err(DbError::Database(
            "A reply's incidents and alerts are added to its task on PostgreSQL alone.".to_string(),
        ));
    };
    let incidents = carried.first().cloned().unwrap_or_default();
    let alerts = carried.get(1).cloned().unwrap_or_default();
    // Each list gains only the ids it does not hold yet, read in the statement that writes it.
    sqlx::query(
        r#"UPDATE "AIRun" SET
               "carriedIncidentIds" = CASE WHEN jsonb_array_length($2::jsonb) = 0 THEN "carriedIncidentIds"
                   ELSE COALESCE("carriedIncidentIds", CAST('[]' AS jsonb)) || COALESCE((
                       SELECT jsonb_agg(entry) FROM jsonb_array_elements($2::jsonb) AS entry
                        WHERE NOT (COALESCE("carriedIncidentIds", CAST('[]' AS jsonb)) @> jsonb_build_array(entry))
                   ), CAST('[]' AS jsonb)) END,
               "carriedAlertIds" = CASE WHEN jsonb_array_length($3::jsonb) = 0 THEN "carriedAlertIds"
                   ELSE COALESCE("carriedAlertIds", CAST('[]' AS jsonb)) || COALESCE((
                       SELECT jsonb_agg(entry) FROM jsonb_array_elements($3::jsonb) AS entry
                        WHERE NOT (COALESCE("carriedAlertIds", CAST('[]' AS jsonb)) @> jsonb_build_array(entry))
                   ), CAST('[]' AS jsonb)) END
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(task_id)
    .bind(sqlx::types::Json(json!(incidents)))
    .bind(sqlx::types::Json(json!(alerts)))
    .execute(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(())
}

/// `ProjectService.incrementAndGetAIRunCounter`: the project's next task number, in one
/// statement. Best-effort, as Node's: a code fix that cannot be numbered is created unnumbered.
async fn next_task_number(ctx: &HookContext<'_>, project_id: Uuid) -> Option<i64> {
    let pool = ctx.service.primary_pool()?;
    let counted: Result<Option<i32>, sqlx::Error> = sqlx::query_scalar(
        r#"UPDATE "Project" SET "aiRunCounter" = COALESCE("aiRunCounter", 0) + 1
           WHERE "_id" = $1 RETURNING "aiRunCounter""#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await;
    match counted {
        Ok(number) => number.map(i64::from),
        Err(error) => {
            tracing::error!(
                project_id = %project_id,
                error = %error,
                "could not allocate a task number for a code-fix run; creating it unnumbered"
            );
            None
        }
    }
}

#[async_trait]
impl ModelHooks for AiRunHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let narrowing = ai_run_narrowing(&find_by.props)?;
        find_by.narrowed_by.extend(narrowing);
        Ok(OnFind::new(find_by))
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // Not on a product switched off on the server: its data does not change, not even by
        // OneUptime AI.
        let run_type = create_by
            .data
            .get("runType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let products = products_of_ai_run(&run_type, |column| is_set(&create_by.data, column));
        if let Some(off) = self
            .server_products
            .first_off_through(ctx.service, &products)
            .await
        {
            return Err(DbError::Forbidden(product_off_message(off)));
        }
        self.carry_what_the_turn_carries(&ctx, &mut create_by.data)
            .await?;
        let project_id = id_in(&create_by.data, "projectId")
            .or_else(|| create_by.props.normalized_tenant_id())
            .and_then(|id| Uuid::parse_str(&id).ok());
        let is_first_turn_of_a_fix =
            run_type == "CodeFix" && !is_set(&create_by.data, "codeTaskId");
        if let (true, Some(project_id)) = (is_first_turn_of_a_fix, project_id) {
            if let Some(number) = next_task_number(&ctx, project_id).await {
                create_by
                    .data
                    .insert("taskNumber".to_string(), json!(number));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// One fix at a time of the same problem: asked of the run as it will be written, with the
    /// project's other fixes kept waiting until it is.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let run = &on_create.create_by.data;
        let project = id_in(run, "projectId").and_then(|id| Uuid::parse_str(id.trim()).ok());
        let (problems, Some(project), Some(pool)) =
            (problems_of(run), project, ctx.service.primary_pool())
        else {
            return Ok(());
        };
        if problems.is_empty() {
            return Ok(());
        }
        let fixes = FixesOnTheirWay::hold(pool, project).await?;
        for problem in &problems {
            fixes
                .refuse_second_of(problem, is_set(run, "codeTaskId"))
                .await?;
        }
        on_create.carry_forward = CarryForward::new(fixes);
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        // The run is written: the next fix asked sees it.
        drop(on_create.carry_forward.take::<FixesOnTheirWay>());
        Ok(created)
    }
}

/// The hooks of `AIAgentTaskPullRequest` (`AIAgentTaskPullRequestService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct AiAgentTaskPullRequestHooks;

#[async_trait]
impl ModelHooks for AiAgentTaskPullRequestHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let narrowing = pull_request_narrowing(&find_by.props);
        find_by.narrowed_by.extend(narrowing);
        Ok(OnFind::new(find_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let narrowing = pull_request_narrowing(&update_by.props);
        update_by.narrowed_by.extend(narrowing);
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let narrowing = pull_request_narrowing(&delete_by.props);
        delete_by.narrowed_by.extend(narrowing);
        Ok(OnDelete::new(delete_by))
    }

    async fn check_create_before_references(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        let props = &create_by.props;
        let Some(run_id) = id_in(&create_by.data, PULL_REQUEST_AI_RUN_KEY) else {
            return Ok(());
        };
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let runs = ou_db_pg::find_table("AIRun")
            .ok_or_else(|| DbError::Database("No table is named AIRun.".to_string()))?;
        let mut query = Map::from_iter([("_id".to_string(), Value::String(run_id))]);
        if let Some(tenant) = props.normalized_tenant_id() {
            query.insert("projectId".to_string(), Value::String(tenant));
        }
        let mut read = FindBy::new(query, InteractionProps::root());
        read.select = Some(Map::from_iter([("_id".to_string(), Value::Bool(true))]));
        read.limit = 1;
        read.narrowed_by
            .push(ScopePredicate::AiRun(AiRunCondition::NamesReadableRun {
                column: "_id".to_string(),
                reader: AiRunReader::of(props),
            }));
        if ctx.service.find_with(runs, read).await?.rows.is_empty() {
            return Err(DbError::BadData(
                PULL_REQUEST_AI_RUN_NOT_FOUND_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }

    /// A recorded pull request is one OneUptime AI works on: it is kept up with, and its failing
    /// checks are repaired. So recording one takes what asking AI to work in its repository takes,
    /// whether or not it names a run, and it is looked for under the names its repository has at
    /// its Git host, not under others that were sent. One that names no repository starts nothing.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (row, props) = (&create_by.data, &create_by.props);
        if props.is_root {
            return Ok(OnCreate::new(create_by));
        }
        let Some(repository_id) = id_in(row, PULL_REQUEST_REPOSITORY_KEY) else {
            return Ok(OnCreate::new(create_by));
        };
        let refused =
            || DbError::NotAuthorized(PULL_REQUEST_REPOSITORY_REFUSED_MESSAGE.to_string());
        let project_id = id_in(row, "projectId").or_else(|| props.normalized_tenant_id());
        let project_id = project_id.and_then(|id| Uuid::parse_str(&id).ok());
        let (Some(project_id), Ok(repository_id)) = (project_id, Uuid::parse_str(&repository_id))
        else {
            return Err(refused());
        };
        let root = InteractionProps::root();
        let access_of = |props| Access {
            db: ctx.service,
            props,
            project_id,
        };
        if !access_of(props).can_ask(repository_id).await? {
            return Err(refused());
        }
        let repository = access_of(&root)
            .find_readable_repository(repository_id)
            .await?
            .unwrap_or_default();
        for (column, name) in [
            ("repoOrganizationName", repository.organization_name),
            ("repoName", repository.repository_name),
        ] {
            create_by.data.insert(column.to_string(), json!(name));
        }
        Ok(OnCreate::new(create_by))
    }
}

#[cfg(test)]
#[path = "ai_run_tests.rs"]
mod coverage_tests;

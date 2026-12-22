//! The Code product's routes (Node's `CodeTaskAPI`, `CodeFixRunAPI` and the outcome
//! figures of `AIAgentTaskPullRequestAPI`), answered on PostgreSQL as Node answers them:
//!
//! - `POST /code-task/repositories`, `/repositories-by-id`, `/repository/:repositoryId`: the
//!   repositories a member reads, with what their tasks are doing.
//! - `POST /code-task/list`, `/summaries`, `/get/:taskId`, `/turns/:taskId`,
//!   `/progress/:taskId`: tasks and their conversations, held to the runs the reader may read.
//! - `POST /code-task/branches/:repositoryId` and `/source-links`: a repository's branches,
//!   for the person picking where a task starts, and where a stack frame's file lives in the
//!   project's code, read from its Git server ([`host`], [`source_links`]).
//! - `POST /code-task/create`, `/reply/:taskId`, `/retry/:taskId`, `/retry-many` and
//!   `/stop/:taskId`: a person asks AI in a repository, replies to a task, asks a failed or
//!   stopped request again, or stops the turn at work ([`writes`]) - refused while the server
//!   has Code switched off, and while AI cannot work in the repository ([`gate`]: the plan,
//!   permission, the AI switch, the connection, the LLM provider, the daily limits and a
//!   Runner online).
//! - `POST /code-task/review-pull-request/:repositoryId` and `/review-again/:taskId`: a pull
//!   request reviewed against production now, by its number or again
//!   ([`crate::production_review::ask`]).
//! - `POST /code-fix-run/get/:runId` and `/logs/:runId`: a run, its events and LLM calls.
//! - `GET /ai-agent-task-pull-request/outcome-stats`: how AI's pull requests fared; and
//!   `POST /ai-agent-task-pull-request/revert-pull-request` and `/retry-regressed-fix`: a merged
//!   fix production showed made things worse, reverted ([`revert`]) or fixed again in a second
//!   round ([`round_two`]).
//! - `POST /ai-readiness/code-fix` ([`readiness::build_ai_readiness_router`], a router of its
//!   own): whether OneUptime AI can fix code in the project at all.
//! - `POST /auto-remediation/declared-code-owner`, `/declared-code-change` and
//!   `/declared-code-changes` ([`declared_code_changes`], Node's `DeclaredCodeChanges` behind
//!   `AutoRemediationAPI`): a step of OneUptime AI's fix that a GitOps controller would put back,
//!   or that sets a value of a cloud resource declared as code, asked for as a Code task in the
//!   repository that declares it - the repositories that may, the task asked as asking in Code
//!   is, and each step's task as it stands.
//! - `POST /telemetry-ai/readiness`, `/logs`, `/fix-suggestion` and `/fix` ([`telemetry_ai`]):
//!   the AI section of a telemetry product's menu - whether OneUptime AI can open pull requests
//!   for the product's problems, and what it did with them.
//!
//! Every route is a member's: the caller is resolved as Node's `UserMiddleware` resolves it,
//! then must be a person in the project (`CommonAPI.assertAuthenticatedProjectMember`) - or, on
//! the declared code routes, a person asking in a project, whose own permissions then read the
//! fix (`getLoggedInProps`, `CommonAPI.assertTenantScoped`); a refusal is answered as Node's
//! error handler answers it (`error`) - but for the Try again limit in front of `/retry` and
//! `/retry-many`, which answers as Node's middleware does (`message`, with `Retry-After`).

pub(crate) mod access;
pub(crate) mod brief;
pub(crate) mod context;
mod declared_code_changes;
mod declared_code_owner;
pub(crate) mod external_watch;
mod filter;
mod fix_retry;
mod fix_runs;
pub(crate) mod gate;
pub mod group_fix;
mod host;
pub(crate) mod present;
pub(crate) mod pull_requests;
pub mod readiness;
pub(crate) mod reads;
pub(crate) mod revert;
pub use revert::{
    build_revert_branch_name, build_revert_pull_request_body, build_revert_pull_request_title,
    evaluate_direct_revert_eligibility, RevertBody, RevertedFile,
};
mod round_two;
pub use external_watch::{
    EXTERNAL_PR_NOT_FOUND_MESSAGE, EXTERNAL_REPO_NOT_FOUND_MESSAGE,
    EXTERNAL_REPO_WRITE_REFUSED_MESSAGE,
};
pub use round_two::{
    build_post_deploy_telemetry_summary, AutomaticRoundTwo, PostDeployException,
    PostDeployTelemetry,
};
mod routes;
pub(crate) mod runner;
mod runners;
pub mod source_links;
pub mod stack_repository;
pub mod task_list;
pub mod telemetry;
pub mod telemetry_ai;
mod writes;

pub(crate) use present::{is_valid_branch_name, utf16_len, utf16_prefix};
pub(crate) use source_links::{match_frames, Frame};
pub(crate) use writes::{
    assert_can_start, read_message, start_task, StartedTask, TurnLinks, MAX_MESSAGE_LENGTH,
    MAX_TITLE_LENGTH,
};

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_base_api::router::{middleware_error_answer, route_error_answer};
use ou_base_api::{resolve_caller, AuthRefusal, AuthRequestInput, AuthResolver, RefusedBy};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::AtomicCacheBackend;
use ou_code_host::github::app::GitHubApp;
use ou_code_host::linked_pull_requests::LinkedPullRequestStates;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::workspace_messaging::{NotPortedWorkspaceMessaging, WorkspaceMessaging};
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_wire::{is_valid_request_id, WireErrorResponse, HEADER_REQUEST_ID};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::billing::AiBilling;
use crate::code_fix::exception_fix::ExceptionFixes;
use crate::code_fix::live::CodeTaskLive;
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_webhooks::ProductNameSource;
use crate::production_review::ask::ProductionReviewAsk;
use crate::store::{LlmProviderStore, ProjectAiStore};
use crate::usage::AiUsage;
pub use host::{CodeFile, RepositoryReaders, Tree};
pub use readiness::ResolvableRepository;
pub use source_links::{match_frame_to_repository_path, normalize_path};
use telemetry::TelemetryReads;

pub use access::{
    CODE_TASK_ASK_REFUSED_MESSAGE, CODE_TASK_NOT_FOUND_MESSAGE,
    CODE_TASK_REPOSITORY_CONNECTION_GONE_MESSAGE, CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE,
    CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE,
};
pub use context::context_not_served_message;
pub use declared_code_changes::{
    DECLARED_CODE_NOT_DECLARED_MESSAGE, DECLARED_CODE_NOT_LASTING_MESSAGE,
    DECLARED_CODE_REPOSITORY_REQUIRED_MESSAGE, DECLARED_CODE_ROLLED_BACK_MESSAGE,
    DECLARED_CODE_SEQUENCE_MESSAGE, DECLARED_CODE_STEP_NOT_FOUND_MESSAGE,
    OPEN_FIX_PULL_REQUEST_ACTION,
};
pub use fix_retry::{
    CODE_TASK_TRY_AGAIN_EXCEPTION_ARCHIVED_MESSAGE, CODE_TASK_TRY_AGAIN_EXCEPTION_GONE_MESSAGE,
    CODE_TASK_TRY_AGAIN_EXCEPTION_RESOLVED_MESSAGE, CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE,
    CODE_TASK_TRY_AGAIN_INVESTIGATION_MOVED_MESSAGE, CODE_TASK_TRY_AGAIN_MAY_HAVE_WRITTEN_MESSAGE,
};
pub use gate::{
    CODE_FIX_AI_CREDITS_USED_UP_DETAIL, CODE_FIX_NO_LLM_PROVIDER_DETAIL,
    CODE_TASK_PLAN_REQUIRED_MESSAGE, CODE_TASK_REPOSITORY_NEEDS_OWN_RUNNER_MESSAGE,
    CODE_TASK_SUBSCRIPTION_UNPAID_MESSAGE,
};
pub use routes::{
    CODE_TASK_BRANCHES_NOT_READ_MESSAGE, CODE_TASK_BRANCHES_UNREADABLE_MESSAGE,
    CODE_TASK_BRANCH_NOT_FOUND_MESSAGE,
};
pub use writes::{
    read_task_branch, read_task_message, AgentTaskStarted, PreparedTask,
    CODE_TASK_BRANCH_NAME_REFUSED_MESSAGE, CODE_TASK_BUSY_MESSAGE,
    CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE, CODE_TASK_NOT_LINKED_MESSAGE,
    CODE_TASK_PRODUCTION_REVIEW_REPLY_MESSAGE, CODE_TASK_REVIEW_AGAIN_REFUSED_MESSAGE,
    CODE_TASK_REVIEW_PULL_REQUEST_REFUSED_MESSAGE, CODE_TASK_STOP_REFUSED_MESSAGE,
    CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE, CODE_TASK_TRY_AGAIN_ONLY_FAILED_MESSAGE,
    CODE_TASK_TRY_AGAIN_TOO_MANY_MESSAGE,
};

/// A request made by no one, to a route that needs someone
/// (`DatabaseCommonInteractionPropsUtil.AUTHENTICATION_REQUIRED_MESSAGE`).
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// A request for a project's records without a project (`CommonAPI`).
const PROJECT_ID_REQUIRED_MESSAGE: &str = "Project ID is required";

/// A caller outside the project (`CommonAPI.assertAuthenticatedProjectMember`).
const NOT_AUTHORIZED_FOR_PROJECT_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// What the Code routes read.
#[derive(Clone)]
pub struct CodeTaskApiState {
    resolver: Arc<dyn AuthResolver>,
    db: Arc<PgService>,
    pool: PgPool,
    projects: Arc<dyn ProjectAiStore>,
    providers: Arc<dyn LlmProviderStore>,
    usage: AiUsage,
    billing: AiBilling,
    /// Which products the server has switched off: the writes are refused while Code is.
    server_products: ServerProducts,
    /// Where Try again presses are counted (Valkey, or the process's own cache); none lets
    /// every press through, as Node does without Valkey.
    counters: Option<Arc<dyn AtomicCacheBackend>>,
    /// What reads an outside pull request's state on its host when it is registered to be
    /// followed (`LinkedPullRequestReader`); without it, it is registered as asked.
    pub(crate) linked_pull_requests: Option<Arc<dyn LinkedPullRequestStates>>,
    /// The Dashboard's address (`DashboardClientUrl`), which a task's links start with: a
    /// revert's pull request and the feed of a pull request asked for from a fix link to their
    /// task. None when it is not known.
    dashboard_url: Option<String>,
    /// The locks a task's next turn is made under (`Semaphore`, as Node takes them).
    locks: Semaphore,
    /// Whether global Runners stay out of repositories reached with their connection's own
    /// token (OneUptime Cloud, `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY`).
    keeps_connection_tokens_off_global_runners: bool,
    /// What the repositories' branches and files are read with.
    readers: RepositoryReaders,
    /// What tells a run's open pages that it changed.
    live: Option<CodeTaskLive>,
    /// What reads the traces, logs and profiles a person adds to a request, as they may read
    /// them.
    telemetry: Option<Arc<dyn TelemetryReads>>,
    /// What starts an exception's own AI task, as its page starts it: Fix with AI on an
    /// exception finding starts one too.
    exception_fixes: Option<ExceptionFixes>,
    /// Where an exception's occurrences are read: a regressed fix's second round is told those
    /// since its deploy.
    clickhouse: Option<ClickHouseClient>,
    /// Where a person asks for a pull request's production review, by its number or again.
    production_reviews: Option<ProductionReviewAsk>,
    /// What posts to an incident's or alert's Slack, Microsoft Teams and Mattermost channels: a
    /// pull request asked for from a fix of one is said there, as on its feed.
    messaging: Arc<dyn WorkspaceMessaging>,
    /// Where the name the installation goes by is read, when it has one of its own.
    product_name: Option<Arc<dyn ProductNameSource>>,
}

impl CodeTaskApiState {
    /// The routes' state: `resolver` tells callers apart, as for every route; `db` reads
    /// with the caller's permissions, `pool` runs the statements Node writes by hand.
    pub fn new(
        resolver: Arc<dyn AuthResolver>,
        db: Arc<PgService>,
        pool: PgPool,
        projects: Arc<dyn ProjectAiStore>,
        providers: Arc<dyn LlmProviderStore>,
        usage: AiUsage,
        billing: AiBilling,
    ) -> Self {
        let server_products = ServerProducts::new(Arc::clone(&db), "", false);
        Self {
            readers: RepositoryReaders::new(Arc::clone(&db)),
            resolver,
            db,
            pool,
            projects,
            providers,
            usage,
            billing,
            server_products,
            counters: None,
            dashboard_url: None,
            linked_pull_requests: None,
            locks: Semaphore::in_process(),
            keeps_connection_tokens_off_global_runners: false,
            live: None,
            telemetry: None,
            exception_fixes: None,
            clickhouse: None,
            production_reviews: None,
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            product_name: None,
        }
    }

    /// Announces a turn someone stops to the pages open on it, with `live`.
    pub fn with_live(mut self, live: CodeTaskLive) -> Self {
        self.live = Some(live);
        self
    }

    /// Reads the traces, logs and profiles a person adds to a request with `telemetry`; without
    /// it, each is refused, saying so.
    pub fn with_telemetry(mut self, telemetry: Arc<dyn TelemetryReads>) -> Self {
        self.telemetry = Some(telemetry);
        self
    }

    /// Starts an exception's own AI task, from an exception finding's Fix with AI, with
    /// `fixes`; without them, such a fix is refused.
    pub fn with_exception_fixes(mut self, fixes: ExceptionFixes) -> Self {
        self.exception_fixes = Some(fixes);
        self
    }

    /// Reads an outside pull request's state on its host with `reader` when it is registered
    /// to be followed: a closed one is refused, a merged one waits for its deploy at once.
    pub fn with_linked_pull_requests(mut self, reader: Arc<dyn LinkedPullRequestStates>) -> Self {
        self.linked_pull_requests = Some(reader);
        self
    }

    /// Reads an exception's occurrences from `clickhouse`: a regressed fix's second round is
    /// told those since its deploy; without it, it is told none.
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Posts to the incidents' and alerts' channels with `messaging`: without it, what a feed
    /// says of a pull request asked for from a fix is said on the feed alone.
    pub fn with_workspace_messaging(mut self, messaging: Arc<dyn WorkspaceMessaging>) -> Self {
        self.messaging = messaging;
        self
    }

    /// Names the installation as `product_name` says; "OneUptime" without it.
    pub fn with_product_name(mut self, product_name: Arc<dyn ProductNameSource>) -> Self {
        self.product_name = Some(product_name);
        self
    }

    /// "OneUptime", or the name the installation goes by (`ProductBrandingText.getProductName`).
    pub(crate) async fn product_name(&self) -> String {
        match self.product_name.as_ref() {
            Some(source) => source.product_name().await,
            None => None,
        }
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| crate::auto_remediation::DEFAULT_PRODUCT_NAME.to_string())
    }

    /// Asks for pull requests' production reviews with `reviews`: one by its number, or one
    /// reviewed again. Without it, both are refused, saying this server does not review pull
    /// requests.
    pub fn with_production_reviews(mut self, reviews: ProductionReviewAsk) -> Self {
        self.production_reviews = Some(reviews);
        self
    }

    /// Reads GitHub's repositories - their branches and files - through the GitHub App `app`.
    pub fn with_github_app(mut self, app: Arc<GitHubApp>) -> Self {
        self.readers = self.readers.with_github_app(app);
        self
    }

    /// Reads the repositories of GitLab, Forgejo, Gitea and Git servers through their
    /// connections, with `code_hosts`.
    pub fn with_code_hosts(mut self, code_hosts: CodeHosts) -> Self {
        self.readers = self.readers.with_code_hosts(code_hosts);
        self
    }

    /// Reads which products are switched off from `server_products` (the server's own,
    /// with `SERVER_PRODUCTS`), instead of the saved settings alone.
    pub fn with_server_products(mut self, server_products: ServerProducts) -> Self {
        self.server_products = server_products;
        self
    }

    /// Counts Try again presses in `counters` (Valkey in HA mode, the process's cache in
    /// single-node mode).
    pub fn with_try_again_counters(mut self, counters: Arc<dyn AtomicCacheBackend>) -> Self {
        self.counters = Some(counters);
        self
    }

    /// Takes a task's lock with `locks` (on Valkey, so every replica - and a Node server
    /// sharing it - waits for the same one).
    pub fn with_task_locks(mut self, locks: Semaphore) -> Self {
        self.locks = locks;
        self
    }

    /// Keeps global Runners out of repositories reached with their connection's own token, as
    /// the claim does: the gate then says so before a task is asked.
    pub fn with_connection_tokens_kept_off_global_runners(mut self, keeps_off: bool) -> Self {
        self.keeps_connection_tokens_off_global_runners = keeps_off;
        self
    }

    /// The records Code reads and writes, through the model service.
    pub(crate) fn db(&self) -> &PgService {
        &self.db
    }

    /// Cloned handle to the model service for helpers that take ownership.
    pub(crate) fn db_arc(&self) -> Arc<PgService> {
        Arc::clone(&self.db)
    }

    /// Atomic cache backend (Valkey or in-process) for dedupe fences and counters.
    pub(crate) fn counters(&self) -> Option<&Arc<dyn AtomicCacheBackend>> {
        self.counters.as_ref()
    }

    /// Whether the project has an available LLM provider (and AI credits if metered).
    pub(crate) async fn has_usable_llm_provider(&self, project_id: Uuid) -> bool {
        let project = self
            .projects
            .project_ai_row(project_id)
            .await
            .ok()
            .flatten();
        let Some(project) = project else {
            return false;
        };
        self.gate()
            .llm_provider_blocker(project_id, &project, self.billing.is_billing_enabled())
            .await
            .is_none()
    }

    /// The statements Node writes by hand run on it.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// What reads the traces, logs and profiles a person may read.
    pub(crate) fn telemetry(&self) -> Option<&Arc<dyn TelemetryReads>> {
        self.telemetry.as_ref()
    }

    /// What starts an exception's own AI task, when this server starts them.
    pub(crate) fn exception_fixes(&self) -> Option<&ExceptionFixes> {
        self.exception_fixes.as_ref()
    }

    /// Where exceptions' occurrences are read, when this server reads them here.
    pub(crate) fn clickhouse(&self) -> Option<&ClickHouseClient> {
        self.clickhouse.as_ref()
    }

    /// Where pull requests' production reviews are asked for, when this server reviews them.
    pub(crate) fn production_reviews(&self) -> Option<&ProductionReviewAsk> {
        self.production_reviews.as_ref()
    }

    /// The Dashboard's address a task's links start with, when it is known.
    /// The Dashboard base URL, when configured (`DASHBOARD_URL`).
    pub fn dashboard_url(&self) -> Option<&str> {
        self.dashboard_url.as_deref()
    }

    /// A task's links start with the Dashboard at `dashboard_url`
    /// (`https://oneuptime.example.com/dashboard`).
    #[must_use]
    pub fn with_dashboard_url(mut self, dashboard_url: impl Into<String>) -> Self {
        self.dashboard_url = Some(dashboard_url.into());
        self
    }

    /// What the repositories' branches, files and pull requests are read with.
    pub(crate) fn readers(&self) -> &RepositoryReaders {
        &self.readers
    }

    /// The checks of a fix on Code's own state (`CodeFixReadiness`): the repository a fix's
    /// stack trace, code locations or service resolve to, read with Code's own readers.
    pub(crate) fn fix_readiness(&self) -> readiness::CodeFixReadiness {
        readiness::CodeFixReadiness::new(
            Arc::clone(&self.db),
            self.pool.clone(),
            Arc::clone(&self.projects),
            Arc::clone(&self.providers),
            self.billing.clone(),
            self.keeps_connection_tokens_off_global_runners,
        )
        .with_readers(self.readers.clone())
    }

    /// Which services a repository serves, worked out as OneUptime itself, reading the
    /// repositories' files with Code's readers.
    pub(crate) fn telemetry_scope(&self) -> crate::code_fix::telemetry_scope::TelemetryScope {
        crate::code_fix::telemetry_scope::TelemetryScope::new(
            Arc::clone(&self.db),
            self.pool.clone(),
        )
        .with_readers(self.readers.clone())
    }

    pub(crate) fn gate(&self) -> gate::Gate<'_> {
        gate::Gate {
            db: &self.db,
            pool: &self.pool,
            keeps_connection_tokens_off_global_runners: self
                .keeps_connection_tokens_off_global_runners,
            projects: self.projects.as_ref(),
            providers: self.providers.as_ref(),
            usage: &self.usage,
            billing: &self.billing,
        }
    }

    pub(crate) fn runs(&self, project_id: Uuid) -> reads::Runs<'_> {
        reads::Runs {
            pool: &self.pool,
            project_id,
        }
    }

    /// What Code reads of the project's repositories, with `props`' permissions.
    pub(crate) fn access<'a>(
        &'a self,
        props: &'a InteractionProps,
        project_id: Uuid,
    ) -> access::Access<'a> {
        access::Access {
            db: &self.db,
            props,
            project_id,
        }
    }

    /// The project's repositories AI can work in, ranked by what points to each as the code
    /// that declares `resource`, the likeliest first (`DeclaredCodeOwner.findCandidates`).
    pub async fn declared_code_candidates(
        &self,
        project_id: Uuid,
        declared: &ou_code_host::declared_code::DeclaredCode,
        resource: ou_code_host::declared_code::DeclaredResource<'_>,
    ) -> Result<Vec<ou_code_host::declared_code::DeclaredCodeOwnerCandidate>, DbError> {
        declared_code_owner::find_candidates(self, project_id, declared, resource).await
    }

    /// The second round OneUptime starts on its own for the fix `pull_request_id`, newly
    /// regressed in production, when the project opted in for its lane
    /// (`FixRegressionFollowUp.triggerAutomaticRound2Fix`): what it did, and why not when it
    /// did not. Never failing.
    pub async fn start_automatic_round_two(
        &self,
        project_llm: &dyn crate::ProjectLlm,
        project_id: Uuid,
        pull_request_id: Uuid,
        now: chrono::DateTime<chrono::Utc>,
    ) -> round_two::AutomaticRoundTwo {
        round_two::trigger_automatic_round_two_fix(
            self,
            project_llm,
            project_id,
            pull_request_id,
            now,
        )
        .await
    }

    /// Starts a task in Code for `props` in the repository `repository_id`, asking `message`,
    /// held to what asking in Code is held to (`CodeTaskRuns.start` after
    /// `CodeTaskGate.assertCanStart`): the task's id, and the repository's full name.
    pub async fn start_task(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        message: &str,
    ) -> Result<(Uuid, String), DbError> {
        writes::start_for(self, props, project_id, repository_id, message).await
    }

    /// The task an agent asks for in the repository `repository_id` (MCP's `start_code_task`),
    /// about the incidents and alerts `records` names: refused as asking in Code is refused,
    /// and ready to start once the agent's own checks pass ([`Self::start_prepared_task`]).
    pub async fn prepare_agent_task(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        records: &[(&'static str, Uuid)],
    ) -> Result<PreparedTask, DbError> {
        writes::prepare_for_agent(self, props, project_id, repository_id, records).await
    }

    /// Starts the task [`Self::prepare_agent_task`] prepared, asking `message`, from
    /// `picked_branch` unless it is the main branch, on behalf of the insight `insight`.
    pub async fn start_prepared_task(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        prepared: PreparedTask,
        message: &str,
        picked_branch: Option<String>,
        insight: Option<Uuid>,
    ) -> Result<AgentTaskStarted, DbError> {
        writes::start_prepared(
            self,
            props,
            project_id,
            prepared,
            message,
            picked_branch,
            insight,
        )
        .await
    }

    /// Why AI cannot work in `repository_id` (or in the project when `None`) for `props` now
    /// (`CodeTaskGate.getBlocker`), or `None` when it can.
    pub async fn gate_blocker(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Option<Uuid>,
        can_ask: bool,
    ) -> Option<CodeTaskBlocker> {
        let repository = match repository_id {
            Some(id) => self
                .access(props, project_id)
                .find_readable_repository(id)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        self.gate()
            .blocker(props, project_id, repository.as_ref(), can_ask)
            .await
            .map(|blocker| CodeTaskBlocker {
                kind: blocker.kind,
                message: blocker.message,
                runner_name: blocker.runner_name,
            })
    }

    /// Every repository of `project_id` that `props` may read, sorted by name
    /// (`CodeTaskAccess.listReadableRepositories`).
    pub async fn list_readable_repositories(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
    ) -> Result<Vec<CodeTaskRepository>, DbError> {
        let repos = self
            .access(props, project_id)
            .list_readable_repositories()
            .await?;
        Ok(repos
            .into_iter()
            .map(CodeTaskRepository::from_inner)
            .collect())
    }

    /// The subset of `ids` that `props` may ask AI to work in (`CodeTaskAccess.listAskableRepositoryIds`).
    pub async fn askable_repository_ids(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, DbError> {
        self.access(props, project_id)
            .askable_repository_ids(ids)
            .await
    }

    /// One repository of `project_id` as `props` may read it (`CodeTaskAccess.findReadableRepository`).
    pub async fn find_readable_repository(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<Option<CodeTaskRepository>, DbError> {
        let repo = self
            .access(props, project_id)
            .find_readable_repository(repository_id)
            .await?;
        Ok(repo.map(CodeTaskRepository::from_inner))
    }

    /// Whether `props` may ask AI to work in `repository_id` (`CodeTaskAccess.canAskInRepository`).
    pub async fn can_ask_in_repository(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<bool, DbError> {
        self.access(props, project_id).can_ask(repository_id).await
    }

    /// Checks whether the server currently has Code switched on (`refuseWhileOff(ProductKey.Code)`).
    pub async fn assert_code_product_is_on(&self) -> Result<(), DbError> {
        self.server_products
            .assert_product_is_on(ou_db_pg::server_products::ProductKey::Code)
            .await
    }

    /// Every repository of `project_id` AI can work in (`CodeRepositoryService.getResolvableRepositories`).
    pub async fn resolvable_repositories(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        readiness::resolvable_repositories(&self.db, &self.pool, project_id).await
    }

    /// Reads the file paths on `repository_id`'s main branch as OneUptime (`getRepositoryTreePaths`),
    /// returning `Ok(None)` when the repository is not found or not readable, or `Err` on host error.
    pub async fn read_repository_tree_as_root(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<Option<Vec<String>>, String> {
        let root = InteractionProps::root();
        let Some(repository) = self
            .access(&root, project_id)
            .find_readable_repository(repository_id)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        let branch = repository
            .main_branch_name
            .clone()
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "main".to_string());
        let mut reader = self
            .readers
            .reader(project_id, &repository)
            .await
            .map_err(|error| error.0)?;
        let tree = reader.tree(&branch).await.map_err(|error| error.0)?;
        Ok(Some(tree.as_ref().clone()))
    }

    /// Reads and parses the CODEOWNERS file of `repository_id` on its main branch as OneUptime
    /// (`DataStoreOwnerEvidenceReader.readCodeOwnersFile`): GitLab searches
    /// `CODEOWNERS`, `docs/CODEOWNERS`, `.gitlab/CODEOWNERS`; GitHub/others search
    /// `.github/CODEOWNERS`, `CODEOWNERS`, `docs/CODEOWNERS`.
    pub async fn read_code_owners_of_repository(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Option<(String, ou_code_host::code_owners::CodeOwnersFile)> {
        let root = InteractionProps::root();
        let repository = self
            .access(&root, project_id)
            .find_readable_repository(repository_id)
            .await
            .ok()
            .flatten()?;
        let branch = repository
            .main_branch_name
            .clone()
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "main".to_string());
        let mut reader = match self.readers.reader(project_id, &repository).await {
            Ok(reader) => reader,
            Err(error) => {
                tracing::debug!(
                    %repository_id,
                    %error,
                    "DataSecurity owners: the code owners of repository could not be read"
                );
                return None;
            }
        };
        let paths: &[&str] =
            if repository.provider() == ou_code_host::kind::CodeRepositoryType::GitLab {
                &["CODEOWNERS", "docs/CODEOWNERS", ".gitlab/CODEOWNERS"]
            } else {
                &[".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"]
            };
        for path in paths {
            match reader.file_text(&branch, path).await {
                Ok(Some(text)) => {
                    return Some((
                        (*path).to_string(),
                        ou_code_host::code_owners::parse_code_owners(&text),
                    ));
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!(
                        %repository_id,
                        path,
                        %error,
                        "DataSecurity owners: could not read CODEOWNERS candidate path"
                    );
                }
            }
        }
        None
    }

    /// Returns the folder of `service_id` inside `repository_id` from `ProductionReviewScope`,
    /// or `None` when not known (`TelemetryLeakFix.getServiceFolder`).
    pub async fn service_folder_in_repository(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
        service_id: Uuid,
    ) -> Option<String> {
        let scope = crate::production_review::scope::ProductionReviewScope::new(Arc::new(
            self.telemetry_scope(),
        ));
        let repo_services = scope.get(project_id, repository_id).await.ok()?;
        repo_services
            .services
            .into_iter()
            .find(|svc| svc.id == service_id)
            .and_then(|svc| svc.path_in_repository)
            .filter(|p| !p.trim().is_empty())
    }

    /// Those of `ids` that `props` may read (`CodeTaskAccess.listReadableRepositoriesByIds`).
    pub async fn list_readable_repositories_by_ids(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        ids: &[Uuid],
    ) -> Result<Vec<CodeTaskRepository>, DbError> {
        let repos = self
            .access(props, project_id)
            .readable_repositories_by_ids(ids)
            .await?;
        Ok(repos
            .into_iter()
            .map(CodeTaskRepository::from_inner)
            .collect())
    }

    /// Starts a Code task for a Data Security issue, recording `triggeredByDataSecurityIssueId`
    /// (`DataSecurityCodeTask.requestFix` -> `CodeTaskRuns.start`).
    pub async fn start_data_security_issue_fix(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        issue_id: Uuid,
        message: &str,
    ) -> Result<(Uuid, String), DbError> {
        writes::start_for_data_security_issue(
            self,
            props,
            project_id,
            repository_id,
            issue_id,
            message,
            None,
        )
        .await
    }

    /// Starts a Code task for a Data Security issue as OneUptime (root), optionally linked to a
    /// security case (`CodeTaskRuns.startForDataSecurityIssue`).
    pub async fn start_data_security_issue_fix_with_case(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        issue_id: Uuid,
        message: &str,
        triggered_by_security_case_id: Option<Uuid>,
    ) -> Result<(Uuid, String), DbError> {
        writes::start_for_data_security_issue(
            self,
            props,
            project_id,
            repository_id,
            issue_id,
            message,
            triggered_by_security_case_id,
        )
        .await
    }

    /// Starts a `FixSensitiveDataInTelemetry` Code task for a telemetry leak issue
    /// (`TelemetryLeakFix.start` -> `SubjectCodeFixRun.enqueueSubjectCodeFixRun`).
    pub async fn enqueue_telemetry_leak_fix(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        task_context: Map<String, Value>,
    ) -> Result<(Uuid, String), DbError> {
        self.enqueue_telemetry_leak_fix_with_options(
            props,
            project_id,
            repository_id,
            task_context,
            None,
            None,
        )
        .await
    }

    /// Same as [`Self::enqueue_telemetry_leak_fix`], passing an optional rule-selected LLM provider.
    pub async fn enqueue_telemetry_leak_fix_with_provider(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        task_context: Map<String, Value>,
        llm_provider_id: Option<Uuid>,
    ) -> Result<(Uuid, String), DbError> {
        writes::enqueue_data_security_subject_fix(
            self,
            props,
            project_id,
            repository_id,
            ou_code_host::task_type::CodeFixTaskType::FixSensitiveDataInTelemetry,
            task_context,
            llm_provider_id,
            None,
        )
        .await
    }

    /// Starts a `FixSensitiveDataInTelemetry` Code task with optional LLM provider & security case
    /// (`DataSecurityCodeTask.requestTelemetryLeakFix`).
    pub async fn enqueue_telemetry_leak_fix_with_options(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        task_context: Map<String, Value>,
        llm_provider_id: Option<Uuid>,
        triggered_by_security_case_id: Option<Uuid>,
    ) -> Result<(Uuid, String), DbError> {
        writes::enqueue_data_security_subject_fix(
            self,
            props,
            project_id,
            repository_id,
            ou_code_host::task_type::CodeFixTaskType::FixSensitiveDataInTelemetry,
            task_context,
            llm_provider_id,
            triggered_by_security_case_id,
        )
        .await
    }

    /// Main-branch file paths of each given repository (`getRepositoryTreePaths`).
    pub async fn read_main_branch_trees(
        &self,
        project_id: Uuid,
        repositories: &[readiness::ResolvableRepository],
    ) -> HashMap<Uuid, Vec<String>> {
        match readiness::read_main_branch_trees(&self.db, &self.readers, project_id, repositories)
            .await
        {
            Ok(Some(main_trees)) => main_trees
                .trees
                .into_iter()
                .map(|(id, tree)| (id, (*tree).clone()))
                .collect(),
            _ => HashMap::new(),
        }
    }

    /// Starts a `FixInfrastructureCode` Code task for a group of issues
    /// (`DataSecurityCodeTask.requestGroupFix` -> `SubjectCodeFixRun.enqueueSubjectCodeFixRun`).
    pub async fn enqueue_infrastructure_fix(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        task_context: Map<String, Value>,
        triggered_by_security_case_id: Option<Uuid>,
    ) -> Result<(Uuid, String), DbError> {
        writes::enqueue_data_security_subject_fix(
            self,
            props,
            project_id,
            repository_id,
            ou_code_host::task_type::CodeFixTaskType::FixInfrastructureCode,
            task_context,
            None,
            triggered_by_security_case_id,
        )
        .await
    }

    /// Reads the state of a Data Security issue or group's Code task for `props`.
    pub async fn read_data_security_fix_state(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        task_id: Uuid,
    ) -> Option<Value> {
        group_fix::group_fix_state(&self.db, &self.pool, project_id, task_id, props).await
    }

    /// Reads a Data Security issue's Code task and pull request state for `props`
    /// (`DataSecurityIssueCodeFix.readTask`).
    pub async fn read_data_security_code_fix_task(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        task_id: Uuid,
        issue_count: Option<usize>,
        service_name: Option<&str>,
    ) -> Option<Value> {
        group_fix::read_issue_code_fix_task(
            &self.db,
            &self.pool,
            project_id,
            task_id,
            props,
            issue_count,
            service_name,
        )
        .await
    }
}

/// Public summary of why AI cannot start a Code task (`CodeTaskBlocker`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeTaskBlocker {
    /// Blocker kind (`NoPermission`, `PlanRequired`, `SubscriptionUnpaid`, `AiDisabled`, ...).
    pub kind: &'static str,
    /// Human-readable refusal sentence.
    pub message: String,
    /// Project Runner name when the blocker is about a project Runner.
    pub runner_name: Option<String>,
}

impl CodeTaskBlocker {
    /// Converts this blocker into the exact `DbError` (`CodeTaskGate.toException`).
    pub fn to_error(&self) -> DbError {
        match self.kind {
            "NoPermission" => DbError::NotAuthorized(self.message.clone()),
            "PlanRequired" | "SubscriptionUnpaid" => DbError::PaymentRequired(self.message.clone()),
            _ => DbError::BadData(self.message.clone()),
        }
    }
}

/// Public summary of a readable Code repository (`CodeTaskAccess`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeTaskRepository {
    /// Repository ID.
    pub id: Uuid,
    /// Display name in OneUptime.
    pub name: Option<String>,
    /// Git host organization / owner name.
    pub organization_name: Option<String>,
    /// Git host repository slug.
    pub repository_name: Option<String>,
    /// Formatted full name (`getRepositoryFullName`).
    pub full_name: String,
}

impl CodeTaskRepository {
    fn from_inner(repo: access::Repository) -> Self {
        let full_name = ou_code_host::declared_code::repository_full_name(
            repo.name.as_deref().unwrap_or_default(),
            repo.organization_name.as_deref().unwrap_or_default(),
            repo.repository_name.as_deref().unwrap_or_default(),
        );
        Self {
            id: repo.id,
            name: repo.name,
            organization_name: repo.organization_name,
            repository_name: repo.repository_name,
            full_name,
        }
    }
}

/// The resolver holds the secrets sessions are signed with: nothing of it is printed.
impl fmt::Debug for CodeTaskApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeTaskApiState")
            .field("usage", &self.usage)
            .field("billing", &self.billing)
            .finish_non_exhaustive()
    }
}

/// The Code routes on `state`, to nest under `/api`.
pub fn build_code_task_router(state: Arc<CodeTaskApiState>) -> Router {
    Router::new()
        .route("/code-task/repositories", post(routes::repositories))
        .route(
            "/code-task/repositories-by-id",
            post(routes::repositories_by_id),
        )
        .route(
            "/code-task/repository/{repositoryId}",
            post(routes::repository),
        )
        .route("/code-task/list", post(routes::list))
        .route("/code-task/summaries", post(routes::summaries))
        .route("/code-task/branches/{repositoryId}", post(routes::branches))
        .route("/code-task/get/{taskId}", post(routes::get_task))
        .route("/code-task/turns/{taskId}", post(routes::turns))
        .route("/code-task/progress/{taskId}", post(routes::progress))
        .route("/code-task/source-links", post(routes::source_links))
        .route("/code-task/create", post(writes::create))
        .route("/code-task/reply/{taskId}", post(writes::reply))
        .route("/code-task/retry/{taskId}", post(writes::retry))
        .route("/code-task/retry-many", post(writes::retry_many))
        .route("/code-task/stop/{taskId}", post(writes::stop))
        .route(
            "/code-task/review-again/{taskId}",
            post(writes::review_again),
        )
        .route(
            "/code-task/review-pull-request/{repositoryId}",
            post(writes::review_pull_request),
        )
        .route("/code-fix-run/get/{runId}", post(fix_runs::get_run))
        .route("/code-fix-run/logs/{runId}", post(fix_runs::get_logs))
        .route(
            "/ai-agent-task-pull-request/outcome-stats",
            get(pull_requests::outcome_stats),
        )
        .route(
            "/ai-agent-task-pull-request/revert-pull-request",
            post(pull_requests::revert_pull_request),
        )
        .route(
            "/ai-agent-task-pull-request/retry-regressed-fix",
            post(pull_requests::retry_regressed_fix),
        )
        .route(
            "/ai-agent-task-pull-request/watch-pull-request",
            post(pull_requests::external_pull_request_watch),
        )
        .route(
            "/ai-agent-task-pull-request/get-production-verdict",
            post(pull_requests::production_verdict),
        )
        .route("/telemetry-ai/readiness", post(telemetry_ai::readiness))
        .route("/telemetry-ai/logs", post(telemetry_ai::logs))
        .route(
            "/telemetry-ai/fix-suggestion",
            post(telemetry_ai::fix_suggestion),
        )
        .route("/telemetry-ai/fix", post(telemetry_ai::fix))
        .route(
            "/auto-remediation/declared-code-owner",
            post(declared_code_changes::owner),
        )
        .route(
            "/auto-remediation/declared-code-change",
            post(declared_code_changes::start),
        )
        .route(
            "/auto-remediation/declared-code-changes",
            post(declared_code_changes::list),
        )
        .with_state(state)
}

/// An answer Node's error shapes give; `Retry-After` in whole seconds, when it says one.
fn wire(answer: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let retry_after = answer.retry_after.as_deref().map(HeaderValue::from_str);
    let mut response = (status, Json(Value::Object(answer.body))).into_response();
    let headers = retry_after.into_iter().flatten();
    response
        .headers_mut()
        .extend(headers.map(|value| (axum::http::header::RETRY_AFTER, value)));
    response
}

/// The express error handler's answer (`next(err)`): the reason in `error`.
pub(crate) fn next_err(error: &DbError, props: &InteractionProps) -> Response {
    if let DbError::Database(detail) = error {
        tracing::error!(error = %detail, "a Code route failed");
    }
    wire(route_error_answer(error, props.request_id.as_deref()))
}

/// The request's id, as the error answers quote it.
fn request_id_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
        .filter(|id| is_valid_request_id(id))
        .map(str::to_string)
}

/// The JSON object a request carries, or an empty one (`req.body || {}`).
fn body_of(raw: &Bytes) -> Map<String, Value> {
    match serde_json::from_slice(raw) {
        Ok(Value::Object(body)) => body,
        _ => Map::new(),
    }
}

/// The request's caller (`UserMiddleware.getUserMiddleware` and
/// `CommonAPI.getDatabaseCommonInteractionProps`), or the answer to its refusal.
async fn caller(
    state: &CodeTaskApiState,
    headers: HeaderMap,
    path_params: HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<InteractionProps, Response> {
    resolve(state.resolver.as_ref(), headers, path_params, body).await
}

/// [`caller`], told apart by `resolver`: for the routes of this module with a state of their
/// own.
pub(crate) async fn resolve(
    resolver: &dyn AuthResolver,
    headers: HeaderMap,
    path_params: HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<InteractionProps, Response> {
    let request_id = request_id_of(&headers);
    let input = AuthRequestInput {
        path_params,
        query_params: HashMap::new(),
        headers,
        body: Some(body.clone()),
    };
    let mut props =
        resolve_caller(resolver, &input)
            .await
            .map_err(|AuthRefusal { error, refused_by }| {
                wire(match refused_by {
                    RefusedBy::Middleware => middleware_error_answer(&error, request_id.as_deref()),
                    RefusedBy::ErrorHandler => route_error_answer(&error, request_id.as_deref()),
                })
            })?;
    if props.request_id.is_none() {
        props.request_id = request_id;
    }
    Ok(props)
}

/// `CommonAPI.assertAuthenticatedProjectMember`: a person in the project.
pub(crate) fn assert_authenticated_project_member(
    props: &InteractionProps,
) -> Result<Uuid, DbError> {
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let project_id = props
        .normalized_tenant_id()
        .and_then(|tenant| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DbError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()))?;
    if props.user_id.is_none() || props.tenant_access(&project_id.to_string()).is_none() {
        return Err(DbError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(project_id)
}

/// A route's answer: its JSON, or the error handler's answer to what it threw.
fn answer(result: Result<Value, DbError>, props: &InteractionProps) -> Response {
    match result {
        Ok(json) => (StatusCode::OK, Json(json)).into_response(),
        Err(error) => next_err(&error, props),
    }
}

/// `CodeTaskAPI.readId`: a UUID, or the answer that one is needed.
fn read_id(raw: Option<&Value>, what: &str) -> Result<Uuid, DbError> {
    raw.and_then(Value::as_str)
        .filter(|text| is_uuid(text))
        .and_then(|text| Uuid::parse_str(text).ok())
        .ok_or_else(|| DbError::BadData(format!("A valid {what} ID is required.")))
}

/// `CodeTaskAPI.readOptionalId`.
fn read_optional_id(raw: Option<&Value>, what: &str) -> Result<Option<Uuid>, DbError> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(value) => read_id(Some(value), what).map(Some),
    }
}

/// `ObjectID.isValidUUID`.
fn is_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::parse_str(text).is_ok()
}

/// `CodeTaskAPI.readNumber`: a finite number, floored, held between `min` and `max`.
fn read_number(raw: Option<&Value>, default: i64, min: i64, max: i64) -> i64 {
    let value = raw
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .map(|number| {
            let floored = number.floor();
            if floored >= i64::MAX as f64 {
                i64::MAX
            } else if floored <= i64::MIN as f64 {
                i64::MIN
            } else {
                floored as i64
            }
        })
        .unwrap_or(default);
    value.max(min).min(max)
}

/// Whether `task_context` holds a request as Code reads one.
#[cfg(test)]
pub(crate) fn reads_as_request(task_context: &Value) -> bool {
    present::read_request(Some(task_context)).is_some()
}

#[cfg(test)]
#[path = "mod_coverage_tests.rs"]
mod coverage_tests;

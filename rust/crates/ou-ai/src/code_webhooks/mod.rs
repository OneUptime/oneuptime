//! What Code does with a code host's webhook (Node's `GitHubWebhookHandler`): everything
//! between a delivery whose signature verified and a queued agent run, an answer in the
//! thread, or a pull request's row brought up to date.
//!
//! - [`github`]: GitHub's events - a comment that mentions the App, an issue handed to it, a
//!   pull request that merged, closed or got new commits, and its CI.
//! - [`github_runs`]: the runs those start, and cancel (`GitHubAgentTaskTrigger`).
//! - [`code_host`]: GitLab's, Forgejo's and Gitea's events (`CodeHostWebhookHandler`).
//! - [`code_host_runs`]: the runs those start, and cancel.
//!
//! Kept out of the route on purpose. The route's job is the signature and the answer; this is
//! the decision tree, and one that can only be exercised through an HTTP request does not get
//! tested properly. Two rules hold throughout:
//!
//! - An unexpected failure is answered as an error, and the route tells the host that the
//!   delivery failed. No host sends one again by itself: it shows the delivery as failed, and
//!   the same one is read again, not swallowed as a duplicate, when a person sends it again.
//! - A command that was understood always gets a visible response - a reaction, a comment, or
//!   both. The one exception is a command from someone who cannot write to the repository,
//!   which gets a reaction and no comment: a reply would make the App a comment-poster any
//!   GitHub account can drive.

pub mod code_host;
pub mod code_host_runs;
pub mod github;
pub mod github_runs;

use std::sync::Arc;

use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_code_host::github::app::GitHubApp;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::PgService;
use sqlx::PgPool;
use uuid::Uuid;

use crate::code_fix::ci_repair::CiRepairs;
use crate::code_fix::fix_pull_request_read::FixPullRequestReads;
use crate::code_fix::github_deliveries::GitHubDeliveries;
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::production_review::queue::ProductionReviewQueue;

/// Where the name the installation goes by is read, when it has one of its own
/// (`EnterpriseEdition.getProductBranding().productName`).
#[async_trait]
pub trait ProductNameSource: Send + Sync + std::fmt::Debug {
    /// The name, as the installation set it; `None` for OneUptime's own.
    async fn product_name(&self) -> Option<String>;
}

/// What became of a delivery (`GitHubWebhookHandlingResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookOutcome {
    /// Whether it started a run, wrote something to the host, or recorded what became of one
    /// of OneUptime AI's pull requests.
    pub handled: bool,
    /// A short machine-readable reason, for logs and tests.
    pub outcome: String,
    /// The run it started.
    pub ai_run_id: Option<Uuid>,
}

impl WebhookOutcome {
    /// Nothing was done, for `outcome`.
    pub fn not_handled(outcome: impl Into<String>) -> Self {
        Self {
            handled: false,
            outcome: outcome.into(),
            ai_run_id: None,
        }
    }

    /// Something was done: `outcome`.
    pub fn handled(outcome: impl Into<String>) -> Self {
        Self {
            handled: true,
            outcome: outcome.into(),
            ai_run_id: None,
        }
    }
}

/// What Code handles webhooks with: the database, the OneUptime GitHub App when one is
/// configured, the connections GitLab, Forgejo and Gitea are reached through, the cache every
/// replica shares, and where the Dashboard is.
#[derive(Clone)]
pub struct CodeWebhooks {
    pool: PgPool,
    reads: FixPullRequestReads,
    cache: Arc<dyn CacheBackend>,
    deliveries: GitHubDeliveries,
    github_app: Option<Arc<GitHubApp>>,
    code_hosts: Option<CodeHosts>,
    /// The App's display name (`GITHUB_APP_NAME`), its slug's fallback.
    github_app_name: Option<String>,
    /// Where the Dashboard is (`https://host/dashboard`).
    dashboard_url: String,
    /// The name the installation goes by, when it has one of its own.
    product_name: Option<Arc<dyn ProductNameSource>>,
    /// The products this server keeps on: none means every one.
    server_products: Option<ServerProducts>,
    /// What repairs a failing check on one of OneUptime AI's pull requests.
    ci_repairs: Option<CiRepairs>,
    /// Where a production review of a pull request is asked for.
    production_reviews: Option<ProductionReviewQueue>,
}

impl std::fmt::Debug for CodeWebhooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeWebhooks")
            .field("github_app", &self.github_app)
            .field("github_app_name", &self.github_app_name)
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

impl CodeWebhooks {
    /// Webhooks handled over `pool`, whose records' service is `db`, with `cache` and the
    /// Dashboard at `dashboard_url`.
    pub fn new(
        pool: PgPool,
        db: Arc<PgService>,
        cache: Arc<dyn CacheBackend>,
        dashboard_url: impl Into<String>,
    ) -> Self {
        Self {
            reads: FixPullRequestReads::new(pool.clone(), db),
            deliveries: GitHubDeliveries::new(Arc::clone(&cache)),
            pool,
            cache,
            github_app: None,
            code_hosts: None,
            github_app_name: None,
            dashboard_url: dashboard_url.into().trim_end_matches('/').to_string(),
            product_name: None,
            server_products: None,
            ci_repairs: None,
            production_reviews: None,
        }
    }

    /// Asks `queue` for a production review of a pull request that changed, or that someone who
    /// can write asked one for. Without it, a pull request is never reviewed against production,
    /// and a command for one says this server does not do it.
    #[must_use]
    pub fn with_production_reviews(mut self, queue: ProductionReviewQueue) -> Self {
        self.production_reviews = Some(queue);
        self
    }

    /// Keeps what a merged or closed pull request teaches its repository, with `capture`.
    #[must_use]
    pub fn with_lessons(
        mut self,
        capture: crate::code_fix::lessons::capture::LessonCapture,
    ) -> Self {
        self.reads = self.reads.with_lessons(capture);
        self
    }

    /// Answers GitHub as `github_app`, whose display name is `name`. Without an App, a
    /// mention on GitHub cannot be answered, and its events do nothing.
    #[must_use]
    pub fn with_github_app(mut self, github_app: Arc<GitHubApp>, name: Option<String>) -> Self {
        self.github_app = Some(github_app);
        self.github_app_name = name.filter(|name| !name.trim().is_empty());
        self
    }

    /// Reaches GitLab, Forgejo and Gitea through `code_hosts`: each repository's connection.
    /// Without them, a comment there cannot be answered, and asks nothing.
    #[must_use]
    pub fn with_code_hosts(mut self, code_hosts: CodeHosts) -> Self {
        self.code_hosts = Some(code_hosts);
        self
    }

    /// Refuses a run while Code is switched off on this server, saying so in the thread.
    #[must_use]
    pub fn with_server_products(mut self, server_products: ServerProducts) -> Self {
        self.server_products = Some(server_products);
        self
    }

    /// Repairs a failing check GitHub says of on one of OneUptime AI's pull requests with
    /// `ci_repairs`; without it, such a check starts nothing.
    #[must_use]
    pub fn with_ci_repairs(mut self, ci_repairs: CiRepairs) -> Self {
        self.ci_repairs = Some(ci_repairs);
        self
    }

    /// Names the installation as `product_name` says in its answers; "OneUptime" without it.
    #[must_use]
    pub fn with_product_name(mut self, product_name: Arc<dyn ProductNameSource>) -> Self {
        self.product_name = Some(product_name);
        self
    }

    /// "OneUptime", or the name the installation goes by (`ProductBrandingText
    /// .getProductName`).
    async fn product_name(&self) -> String {
        match self.product_name.as_ref() {
            Some(source) => source.product_name().await,
            None => None,
        }
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "OneUptime".to_string())
    }

    /// Code's page of a project, where its repositories and tasks are (`buildProjectRunsUrl`).
    fn project_code_url(&self, project_id: Uuid) -> String {
        format!("{}/{project_id}/code", self.dashboard_url)
    }

    /// A repository's Settings page in Code, at its GitHub Commands switch
    /// (`buildRepositorySettingsUrl`).
    fn github_commands_switch_url(&self, project_id: Uuid, repository_id: Uuid) -> String {
        format!(
            "{}/{project_id}/code/repositories/{repository_id}/settings#github-commands",
            self.dashboard_url
        )
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod coverage_tests;

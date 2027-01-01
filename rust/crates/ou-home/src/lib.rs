//! OneUptime marketing site, blog engine, AI discovery, books reader, and reseller API (`#13770`).

pub mod accept;
pub mod assets;
pub mod blog;
pub mod blog_markdown;
pub mod book_html;
pub mod book_markup;
pub mod books;
pub mod catalog;
pub mod github_stats;
pub mod jobs;
pub mod js;
pub mod redirects;
pub mod reseller;
pub mod routing;
pub mod seo_feeds;
pub mod server;
pub mod templates;

#[cfg(test)]
mod pages_tests;

pub use jobs::{spawn_home_background_jobs, HomeJobsConfig};
pub use server::{
    build_home_router, HomeServerConfig, HomeServerConfigOverrides, HomeState,
    DEFAULT_HSTS_MAX_AGE_SECONDS, DEFAULT_TRUSTED_PROXY_HOPS,
};

/// Helpers shared by the test suites.
#[cfg(test)]
pub(crate) mod test_support {
    /// How long a test waits for a task it spawned to end.
    const TASK_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

    /// Waits for `task` (a fake server, a background job) to end, failing the test after
    /// [`TASK_LIMIT`] instead of hanging it when the task never does.
    pub(crate) async fn joined<T>(
        task: tokio::task::JoinHandle<T>,
    ) -> Result<T, Box<dyn std::error::Error>> {
        Ok(tokio::time::timeout(TASK_LIMIT, task).await??)
    }

    /// A `git` that reads nobody's settings: those of whoever runs the tests may sign each
    /// commit, or run hooks.
    pub(crate) fn git_command() -> std::process::Command {
        let mut git = std::process::Command::new("git");
        git.env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        git
    }
}

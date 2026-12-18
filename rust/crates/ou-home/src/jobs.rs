//! Background jobs for `ou-home` (`UpdateBlog`, `FetchGitHubStars`, `FetchGitHubStats`, `#13773`).

use crate::assets::IndexNowSender;
use crate::server::HomeState;
use ou_runtime::app_metrics::cron::{record_run, Outcome, Runner};
use ou_runtime::ShutdownSignal;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The jobs' names, as Node's BasicCron ran them and the Monitor OneUptime page counts them
/// (`oneuptime.cron.run.count`, `cron.runner` `node_cron`).
pub const UPDATE_BLOG_JOB: &str = "Home:UpdateBlog";
/// See [`UPDATE_BLOG_JOB`].
pub const FETCH_GITHUB_STARS_JOB: &str = "Home:FetchGitHubStars";
/// See [`UPDATE_BLOG_JOB`].
pub const FETCH_GITHUB_STATS_JOB: &str = "Home:FetchGitHubStats";

/// Default production interval for `Home:UpdateBlog` (`EVERY_THREE_HOURS`).
pub const PROD_BLOG_SYNC_INTERVAL: Duration = Duration::from_secs(3 * 60 * 60);
/// Default production interval for `Home:FetchGitHubStars` & `Home:FetchGitHubStats` (`EVERY_HOUR`).
pub const PROD_GITHUB_REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Default development interval (`EVERY_FIVE_MINUTE`).
pub const DEV_JOB_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Default GitHub REST API base URL.
pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";

/// Configuration for the periodic background jobs spawned by `oneuptime-home`.
#[derive(Debug, Clone)]
pub struct HomeJobsConfig {
    /// Whether periodic background jobs should be spawned (`false` for offline/unit tests).
    pub enabled: bool,
    /// Interval between `UpdateBlog` git pulls + contributor warmups.
    pub blog_sync_interval: Duration,
    /// Interval between GitHub stars / commits / contributors refreshes.
    pub github_refresh_interval: Duration,
    /// GitHub API base URL (overridable for tests).
    pub github_api_base: String,
}

impl HomeJobsConfig {
    /// Builds production or development defaults matching `packages/Home/Jobs/*.ts`.
    pub fn for_environment(is_development: bool, enabled: bool) -> Self {
        Self {
            enabled,
            blog_sync_interval: if is_development {
                DEV_JOB_INTERVAL
            } else {
                PROD_BLOG_SYNC_INTERVAL
            },
            github_refresh_interval: if is_development {
                DEV_JOB_INTERVAL
            } else {
                PROD_GITHUB_REFRESH_INTERVAL
            },
            github_api_base: DEFAULT_GITHUB_API_BASE.to_string(),
        }
    }
}

impl Default for HomeJobsConfig {
    fn default() -> Self {
        Self::for_environment(false, true)
    }
}

/// Executes one `UpdateBlog` cycle (`git pull`, cache clear, feed cache invalidation, IndexNow
/// notice), counted as a run of [`UPDATE_BLOG_JOB`]: an error when the pull failed, as Node's
/// job failed then.
pub async fn run_blog_sync_once(
    state: &HomeState,
    indexnow_sender: Option<&IndexNowSender>,
) -> Result<usize, String> {
    let started = Instant::now();
    let result = sync_blog(state, indexnow_sender).await;
    let outcome = if result.is_ok() {
        Outcome::Success
    } else {
        Outcome::Error
    };
    record_run(UPDATE_BLOG_JOB, Runner::Timer, outcome, started.elapsed());
    result
}

async fn sync_blog(
    state: &HomeState,
    indexnow_sender: Option<&IndexNowSender>,
) -> Result<usize, String> {
    if !state.config.blog_root.join(".git").exists() {
        return Ok(0);
    }
    let accepted = state
        .blog
        .sync_from_git(&state.config.host, indexnow_sender)
        .await?;
    state.feeds.clear();
    let _ = state.blog.post_list(None);
    Ok(accepted)
}

/// Executes one `FetchGitHubStars` + `FetchGitHubStats` refresh cycle; a failed refresh is
/// logged and never stops the other. Each is counted as a run of its job, a success either
/// way, as Node's logged its failure and carried on.
pub async fn run_github_stats_once(state: &HomeState, api_base: &str) {
    let started = Instant::now();
    let stars = state.github_stats.refresh_stars(api_base).await.map(drop);
    record_run(
        FETCH_GITHUB_STARS_JOB,
        Runner::Timer,
        Outcome::Success,
        started.elapsed(),
    );
    let started = Instant::now();
    let stats = state.github_stats.refresh_stats(api_base).await;
    record_run(
        FETCH_GITHUB_STATS_JOB,
        Runner::Timer,
        Outcome::Success,
        started.elapsed(),
    );
    for (job, result) in [("FetchGitHubStars", stars), ("FetchGitHubStats", stats)] {
        if let Err(err) = result {
            tracing::debug!("{job}: {err}");
        }
    }
}

/// Spawns `UpdateBlog` and `FetchGitHubStars`/`FetchGitHubStats` background loops
/// that run immediately on startup and stop cleanly when `shutdown` triggers.
pub fn spawn_home_background_jobs(
    state: Arc<HomeState>,
    config: HomeJobsConfig,
    shutdown_blog: ShutdownSignal,
    shutdown_github: ShutdownSignal,
) -> Vec<tokio::task::JoinHandle<()>> {
    if !config.enabled {
        return Vec::new();
    }

    let blog_state = state.clone();
    let blog_interval = config.blog_sync_interval;
    let blog_task = tokio::spawn(async move {
        let stop = shutdown_blog.wait();
        tokio::pin!(stop);
        let mut ticker = tokio::time::interval(blog_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = &mut stop => break,
                _ = ticker.tick() => {
                    match run_blog_sync_once(&blog_state, None).await {
                        Ok(accepted) => {
                            tracing::debug!(accepted, "UpdateBlog: sync complete");
                        }
                        Err(err) => {
                            tracing::debug!("UpdateBlog: sync skipped/failed: {err}");
                        }
                    }
                }
            }
        }
    });

    let gh_state = state;
    let gh_interval = config.github_refresh_interval;
    let gh_base = config.github_api_base;
    let gh_task = tokio::spawn(async move {
        let stop = shutdown_github.wait();
        tokio::pin!(stop);
        let mut ticker = tokio::time::interval(gh_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = &mut stop => break,
                _ = ticker.tick() => {
                    run_github_stats_once(&gh_state, &gh_base).await;
                }
            }
        }
    });

    vec![blog_task, gh_task]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::HomeServerConfig;
    use crate::test_support::joined;
    use axum::{http::HeaderValue, routing::get, Json, Router};
    use ou_runtime::app_metrics::cron;
    use ou_runtime::{ShutdownController, StartupGate};
    use serde_json::json;
    use std::process::Command;
    use tokio::net::TcpListener;

    /// Runs `git args` in `cwd` as a fixed author and returns its trimmed stdout.
    fn git(cwd: &std::path::Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Ada")
            .env("GIT_AUTHOR_EMAIL", "ada@example.com")
            .env("GIT_COMMITTER_NAME", "Ada")
            .env("GIT_COMMITTER_EMAIL", "ada@example.com")
            .output()?;
        assert!(out.status.success(), "git {args:?}: {out:?}");
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    #[tokio::test]
    async fn blog_job_keeps_running_when_a_pull_cannot_fast_forward(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A checkout with a commit of its own while the remote moved on: `pull --ff-only`
        // fetches the remote commit, then refuses to merge.
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        git(root, &["init", "-q", "--bare", "-b", "main", "remote.git"])?;
        git(root, &["clone", "-q", "remote.git", "seed"])?;
        let seed = root.join("seed");
        std::fs::write(seed.join("Blogs.json"), "[]")?;
        git(&seed, &["add", "-A"])?;
        git(&seed, &["commit", "-q", "--no-verify", "-m", "init"])?;
        git(&seed, &["push", "-q", "origin", "HEAD:main"])?;
        git(root, &["clone", "-q", "remote.git", "blog"])?;
        let work = root.join("blog");
        std::fs::write(work.join("Tags.md"), "- Local\n")?;
        git(&work, &["add", "-A"])?;
        git(&work, &["commit", "-q", "--no-verify", "-m", "local"])?;
        let local_head = git(&work, &["rev-parse", "HEAD"])?;
        std::fs::write(seed.join("Authors.json"), "{}")?;
        git(&seed, &["add", "-A"])?;
        git(&seed, &["commit", "-q", "--no-verify", "-m", "remote"])?;
        git(&seed, &["push", "-q", "origin", "HEAD:main"])?;
        let remote_head = git(&seed, &["rev-parse", "HEAD"])?;

        let state = HomeState::new(HomeServerConfig {
            host: "localhost".to_string(),
            home_url: "http://localhost:1444".to_string(),
            blog_root: work.clone(),
            ..HomeServerConfig::default()
        })?;
        let ctrl = ShutdownController::new();
        let handles = spawn_home_background_jobs(
            state.clone(),
            HomeJobsConfig {
                enabled: true,
                blog_sync_interval: Duration::from_secs(3600),
                github_refresh_interval: Duration::from_secs(3600),
                github_api_base: "http://127.0.0.1:1".to_string(),
            },
            ctrl.subscribe(),
            ctrl.subscribe(),
        );
        let runs = |job: &str, outcome: &str| {
            cron::RUN_COUNT.sum_of(&[
                ("cron.job", job),
                ("cron.runner", "node_cron"),
                ("outcome", outcome),
            ])
        };
        // The job's first pull runs at once; its fetch is what moves `origin/main`. The GitHub
        // refreshes run at once too, and a shutdown before their first run would leave nothing
        // of theirs to count: both are waited for.
        for _ in 0..200 {
            let refreshed = [FETCH_GITHUB_STARS_JOB, FETCH_GITHUB_STATS_JOB]
                .iter()
                .all(|job| runs(job, "success") + runs(job, "error") >= 1.0);
            if refreshed && git(&work, &["rev-parse", "origin/main"])? == remote_head {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(git(&work, &["rev-parse", "origin/main"])?, remote_head);

        ctrl.trigger(&StartupGate::new("OneUptime", "home"));
        for handle in handles {
            joined(handle).await?;
        }
        assert_eq!(git(&work, &["rev-parse", "HEAD"])?, local_head);
        // Counted as Node counted them: the pull that failed an error, the GitHub refreshes
        // that could not reach GitHub, which carry on, successes.
        let failed_pulls = runs(UPDATE_BLOG_JOB, "error");
        assert!(failed_pulls >= 1.0);
        for job in [FETCH_GITHUB_STARS_JOB, FETCH_GITHUB_STATS_JOB] {
            assert!(runs(job, "success") >= 1.0, "{job}");
            assert_eq!(runs(job, "error"), 0.0, "{job}");
        }
        let err = run_blog_sync_once(&state, None)
            .await
            .err()
            .ok_or("a diverged pull succeeded")?;
        assert!(err.starts_with("git pull exited"), "{err}");
        assert_eq!(runs(UPDATE_BLOG_JOB, "error"), failed_pulls + 1.0);
        Ok(())
    }

    #[tokio::test]
    async fn home_jobs_config_and_background_loops_run_and_shut_down_cleanly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let prod = HomeJobsConfig::default();
        assert!(prod.enabled);
        assert_eq!(prod.blog_sync_interval, PROD_BLOG_SYNC_INTERVAL);
        assert_eq!(prod.github_refresh_interval, PROD_GITHUB_REFRESH_INTERVAL);

        let dev = HomeJobsConfig::for_environment(true, true);
        assert_eq!(dev.blog_sync_interval, DEV_JOB_INTERVAL);
        assert_eq!(dev.github_refresh_interval, DEV_JOB_INTERVAL);

        // Disabled jobs spawn zero tasks
        let state_off = HomeState::new(HomeServerConfig::default())?;
        let ctrl_off = ShutdownController::new();
        let handles_off = spawn_home_background_jobs(
            state_off.clone(),
            HomeJobsConfig::for_environment(false, false),
            ctrl_off.subscribe(),
            ctrl_off.subscribe(),
        );
        assert!(handles_off.is_empty());

        // Non-git blog dir returns Ok(0) immediately
        assert_eq!(run_blog_sync_once(&state_off, None).await?, 0);

        // Local mock GitHub API + bare git remote + local checkout
        let app = Router::new()
            .route(
                "/repos/oneuptime/oneuptime",
                get(|| async { Json(json!({ "stargazers_count": 18500 })) }),
            )
            .route(
                "/repos/oneuptime/oneuptime/contributors",
                get(|| async {
                    Json(json!([{
                        "login": "ada",
                        "avatar_url": "https://example.com/ada.png",
                        "html_url": "https://github.com/ada",
                        "contributions": 42
                    }]))
                }),
            )
            .route(
                "/repos/oneuptime/oneuptime/commits",
                get(|| async {
                    let mut resp = axum::response::Response::new(axum::body::Body::from("[]"));
                    resp.headers_mut().insert(
                        "link",
                        HeaderValue::from_static(
                            "<https://api.github.com/repos/oneuptime/oneuptime/commits?page=61234>; rel=\"last\"",
                        ),
                    );
                    resp
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let mock_srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });

        let tmp = tempfile::tempdir()?;
        let remote = tmp.path().join("remote.git");
        let work = tmp.path().join("blog");
        std::fs::create_dir_all(&remote)?;
        git(&remote, &["init", "--bare", "-q"])?;
        git(
            tmp.path(),
            &["clone", "-q", &remote.to_string_lossy(), "blog"],
        )?;
        std::fs::write(work.join("Blogs.json"), "[]")?;
        std::fs::write(work.join("Authors.json"), "{}")?;
        git(&work, &["add", "-A"])?;
        git(&work, &["commit", "-q", "--no-verify", "-m", "init"])?;
        git(&work, &["push", "-q", "origin", "HEAD"])?;

        let cfg = HomeServerConfig {
            host: "localhost".to_string(),
            home_url: "http://localhost:1444".to_string(),
            blog_root: work.clone(),
            ..HomeServerConfig::default()
        };
        let state = HomeState::new(cfg)?;
        let jobs_cfg = HomeJobsConfig {
            enabled: true,
            blog_sync_interval: Duration::from_secs(3600),
            github_refresh_interval: Duration::from_secs(3600),
            github_api_base: format!("http://{addr}"),
        };
        let ctrl = ShutdownController::new();
        let gate = StartupGate::new("OneUptime", "home");
        let handles =
            spawn_home_background_jobs(state.clone(), jobs_cfg, ctrl.subscribe(), ctrl.subscribe());
        assert_eq!(handles.len(), 2);

        // Wait for initial startup tick to populate all three GitHub stats endpoints
        for _ in 0..160 {
            if state.github_stats.stars_count() == Some(18500)
                && state.github_stats.commits_count() == 61234
                && !state.github_stats.contributors().is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(state.github_stats.stars_count(), Some(18500));
        assert_eq!(state.github_stats.commits_count(), 61234);
        assert_eq!(state.github_stats.contributors().len(), 1);

        // Shutdown stops both loops promptly
        ctrl.trigger(&gate);
        for handle in handles {
            joined(handle).await?;
        }
        let _ = tx.send(());
        joined(mock_srv).await?;

        // Exercise error logging paths on unreachable GitHub endpoint
        run_github_stats_once(&state, "http://127.0.0.1:1").await;
        Ok(())
    }
}

//! The blocklist's work on the worker queue, as Node's
//! `Server/Utils/SecurityBlocklist/SecurityBlocklistJobs.ts` queues it: a project's blocklist
//! reconciled as soon as something about it changes, one reconcile waiting at most, and the
//! request for a whole pass kept in the cache for the project's next pass, whichever job runs it.
//! Every kind of destination is one OneUptime enforces a blocklist at, so there is always a
//! source to reconcile (`SecurityBlockDestinations.hasSources`).

use super::common::{enqueue, worker_job};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use serde_json::json;
use sqlx::PgPool;
use std::time::Duration;

/// The job that reconciles a project's blocklist (`SECURITY_BLOCKLIST_RECONCILE_JOB`).
pub const SECURITY_BLOCKLIST_RECONCILE_JOB: &str = "SecurityBlocklist:ReconcileProject";

/// Where a request for a whole pass waits for the project's next pass
/// (`SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE`), keyed `<namespace>-<projectId>` as Node's
/// `GlobalCache` keys it.
pub const SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE: &str = "SecurityBlocklistWholePass";

/// How long a request for a whole pass waits
/// (`SECURITY_BLOCKLIST_WHOLE_PASS_REQUEST_TTL_IN_SECONDS`).
pub const SECURITY_BLOCKLIST_WHOLE_PASS_REQUEST_TTL: Duration = Duration::from_secs(60 * 60);

/// How a reconcile is queued (`SecurityBlocklistQueueOptions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReconcileOptions {
    /// Only the destinations with something due are read back; a whole pass otherwise.
    pub only_due: bool,
    /// Run no sooner than this: a destination another pass holds is tried again later.
    pub delay: Option<Duration>,
}

/// The key a project's request for a whole pass waits under.
fn whole_pass_key(project_id: &str) -> String {
    format!("{SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE}-{project_id}")
}

/// Queues a whole pass of the project's blocklist on the worker queue in `postgres`, the
/// request for it kept in `cache`; never failing (`SecurityBlocklistJobs.queueReconcile`).
pub async fn queue_reconcile(
    postgres: Option<&PgPool>,
    cache: Option<&dyn CacheBackend>,
    project_id: &str,
) {
    queue_reconciles(postgres, cache, &[project_id], ReconcileOptions::default()).await;
}

/// Queues a reconcile of each project's blocklist, one waiting at most for each - a whole pass
/// unless only what is due is asked for, its request kept for the project's next pass,
/// whichever job runs it; never failing: a block stands whether or not its reconcile could be
/// queued, and the every-minute pass reaches the project within minutes. How many were
/// queued (`SecurityBlocklistJobs.queueReconciles`).
pub async fn queue_reconciles(
    postgres: Option<&PgPool>,
    cache: Option<&dyn CacheBackend>,
    project_ids: &[&str],
    options: ReconcileOptions,
) -> usize {
    if project_ids.is_empty() {
        return 0;
    }
    if !options.only_due {
        request_whole_passes(cache, project_ids).await;
    }
    let delay = options.delay.unwrap_or(Duration::ZERO);
    let what = format!(
        "SecurityBlocklistJobs: could not queue a reconcile of {} project(s)' blocklists; the every-minute pass will reach them:",
        project_ids.len()
    );
    for project_id in project_ids {
        let mut data = json!({ "projectId": project_id });
        if options.only_due {
            data["onlyDue"] = json!(true);
        }
        let deduplication = format!("security-blocklist-reconcile-{project_id}");
        let job = worker_job(
            SECURITY_BLOCKLIST_RECONCILE_JOB,
            data,
            delay,
            Some(deduplication),
        );
        if !enqueue(postgres, &job, &what).await {
            return 0;
        }
    }
    project_ids.len()
}

/// Whether the project's pass is to be a whole one: one was asked for since its last pass,
/// the request taken as it is read. When it cannot be read, the pass is a whole one
/// (`SecurityBlocklistJobs.takeWholePassRequest`).
pub async fn take_whole_pass_request(
    cache: Option<&dyn AtomicCacheBackend>,
    project_id: &str,
) -> bool {
    let taken = match cache {
        Some(cache) => cache
            .take(&whole_pass_key(project_id))
            .await
            .map_err(|error| error.to_string()),
        None => Err("Cache is not connected.".to_string()),
    };
    match taken {
        Ok(request) => request.is_some_and(|request| !request.is_empty()),
        Err(error) => {
            let message = format!("SecurityBlocklistJobs: could not read whether project {project_id} asked for a whole pass, so it gets one: {error}");
            tracing::warn!("{message}");
            true
        }
    }
}

/// The requests for a whole pass, kept for the projects' next passes, whichever job runs them;
/// never failing (`SecurityBlocklistJobs.requestWholePasses`).
async fn request_whole_passes(cache: Option<&dyn CacheBackend>, project_ids: &[&str]) {
    let kept = match cache {
        Some(cache) => {
            let mut kept = Ok(());
            for project_id in project_ids {
                let ttl = SECURITY_BLOCKLIST_WHOLE_PASS_REQUEST_TTL;
                kept = cache
                    .set(&whole_pass_key(project_id), "1".to_string(), ttl)
                    .await;
                if kept.is_err() {
                    break;
                }
            }
            kept.map_err(|error| error.to_string())
        }
        None => Err("Cache is not connected.".to_string()),
    };
    if let Err(error) = kept {
        let count = project_ids.len();
        let message = format!("SecurityBlocklistJobs: could not keep the request for a whole pass of {count} project(s); their jobs still ask for one: {error}");
        tracing::warn!("{message}");
    }
}

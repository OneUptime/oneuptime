//! Required cloud tags (Node's `Server/Utils/CloudConnection/CloudTag*` and
//! `API/CloudRequiredTagAPI`): the tag keys a project's cloud resources must carry, the new
//! resources that lack one caught the day they appear, and how much of the clouds' spend and
//! resources carry them.
//!
//! - [`rules`]: what a required tag allows, what a resource lacks of it, the value OneUptime
//!   suggests and the command that applies it (`Types/Cloud/CloudRequiredTags`).
//! - [`conditions`]: "carries the tag", as ClickHouse's and PostgreSQL's SQL.
//! - [`catalog`]: what a resource type is called.
//! - [`hosts`]: which host a cloud VM is, for the environment it reports.
//! - [`suggestions`]: what each resource lacks, with what to put there.
//! - [`creators`]: who created a resource, from its account's change log.
//! - [`notifier`]: the people told, their emails, and the alerts, by a job of their own.
//! - [`coverage`]: `POST /cloud-required-tag/coverage`'s read, and the daily count.
//! - [`watcher`]: `Cloud:WatchCloudTags`, every 15 minutes.
//! - [`routes`]: the coverage route.
//!
//! Who created a resource is read from the change events the cloud connections record of
//! their accounts' activity logs; where none are recorded, a finding is told without its
//! creator after it waited for one, as Node's watcher tells it.

pub mod catalog;
pub mod conditions;
pub mod coverage;
pub mod creators;
pub mod hosts;
pub mod notifier;
pub mod routes;
pub mod rules;
pub mod suggestions;
pub mod watcher;

use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::owed_notices::register_notice;
use ou_workers::ExecutorDeps;

/// The issue the cloud tags' port is tracked by.
pub const ISSUE: &str = "#14468";

/// Puts the cloud tags' jobs on the worker's executors, reading and writing through `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    watcher::register_executors(registry, deps);
    register_notice::<notifier::NewResources>(registry, deps);
}
